//! Per-service supervisor: spawns the child hidden, captures its output,
//! restarts it according to policy, and records exit diagnostics.

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vinenode_core::{RestartPolicy, ServiceConfig, ServiceKind};

use crate::owned::{self, Owned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RING_CAP: usize = 2000;

pub type Shared = Arc<Mutex<ServiceShared>>;
pub type Reply = oneshot::Sender<Result<(), String>>;

pub enum Ctrl {
    Start(Reply),
    Stop { force: bool, reply: Reply },
    Restart(Reply),
    Send { line: String, reply: Reply },
    SetAuto { enabled: bool, reply: Reply },
    /// Graceful shutdown: stop the process (via stop command if configured, else kill) and reply once it has exited.
    Shutdown(Reply),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExitInfo {
    pub at: String,
    pub code: Option<i32>,
    pub uptime_secs: u64,
    /// requested | normal | oom | crash | spawn-failed
    pub kind: String,
    pub diag_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogLine {
    pub seq: u64,
    pub text: String,
}

pub struct ServiceShared {
    pub cfg: ServiceConfig,
    pub status: String,
    pub pid: Option<u32>,
    pub started_at: Option<DateTime<Local>>,
    pub failures: u32,
    pub auto_restart: bool,
    pub last_exit: Option<ExitInfo>,
    pub ring: VecDeque<LogLine>,
    pub seq: u64,
    pub log_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub pid: Option<u32>,
    pub started_at: Option<String>,
    pub uptime_secs: Option<u64>,
    pub failures: u32,
    pub auto_restart: bool,
    pub last_exit: Option<ExitInfo>,
    pub log_file: String,
    pub port: Option<u16>,
    /// 工作集字节数，取不到就是 None（服务未起或无权查询）
    pub mem_bytes: Option<u64>,
}

#[derive(Clone)]
pub struct ServiceHandle {
    pub tx: mpsc::Sender<Ctrl>,
    pub shared: Shared,
}

impl ServiceHandle {
    pub fn snapshot(&self) -> ServiceStatus {
        let s = self.shared.lock().unwrap();
        let uptime = s
            .started_at
            .map(|t| (Local::now() - t).num_seconds().max(0) as u64);
        let mem_bytes = s
            .pid
            .filter(|_| s.status != "stopped")
            .and_then(crate::metrics::rss_bytes);
        ServiceStatus {
            id: s.cfg.id.clone(),
            name: s.cfg.name.clone(),
            kind: s.cfg.kind.as_str().to_string(),
            status: s.status.clone(),
            pid: s.pid,
            started_at: s.started_at.map(|t| t.to_rfc3339()),
            uptime_secs: uptime,
            failures: s.failures,
            auto_restart: s.auto_restart,
            last_exit: s.last_exit.clone(),
            log_file: s.log_path.display().to_string(),
            port: s.cfg.health.port,
            mem_bytes,
        }
    }

    pub fn tail(&self, n: usize) -> Vec<LogLine> {
        let s = self.shared.lock().unwrap();
        let len = s.ring.len();
        s.ring.iter().skip(len.saturating_sub(n)).cloned().collect()
    }

    /// Lines with `seq > after`.
    pub fn after(&self, after: u64) -> Vec<LogLine> {
        let s = self.shared.lock().unwrap();
        s.ring.iter().filter(|l| l.seq > after).cloned().collect()
    }

    pub fn last_seq(&self) -> u64 {
        self.shared.lock().unwrap().seq
    }

    pub fn is_running(&self) -> bool {
        let s = self.shared.lock().unwrap();
        s.pid.is_some()
    }
}

pub fn spawn_service(cfg: ServiceConfig, data_dir: &Path) -> ServiceHandle {
    let (tx, rx) = mpsc::channel(64);
    let log_path = data_dir.join("logs").join(format!("{}.log", cfg.id));
    let _ = std::fs::create_dir_all(log_path.parent().unwrap_or(Path::new(".")));
    let shared: Shared = Arc::new(Mutex::new(ServiceShared {
        cfg: cfg.clone(),
        status: "stopped".into(),
        pid: None,
        started_at: None,
        failures: 0,
        auto_restart: true,
        last_exit: None,
        ring: VecDeque::with_capacity(RING_CAP),
        seq: 0,
        log_path,
    }));
    // 上一次守护（异常）退出时留下的根进程还活着？认领为「外部进程」
    let opath = owned::owned_path(data_dir, &cfg.id);
    let adopted_pid = match owned::live_owned(&opath) {
        Some(o) => {
            {
                let mut s = shared.lock().unwrap();
                s.pid = Some(o.pid);
                s.status = "external".into();
                s.started_at = chrono::DateTime::parse_from_rfc3339(&o.started_at)
                    .ok()
                    .map(|t| t.with_timezone(&Local))
                    .or_else(|| Some(Local::now()));
                preload_ring(&mut s);
            }
            log_daemon(data_dir, &format!("{}: adopted pid {} (left running by a previous daemon)", cfg.id, o.pid));
            Some(o.pid)
        }
        None => {
            if opath.exists() {
                owned::remove(&opath);
            }
            None
        }
    };
    let worker = shared.clone();
    let data = data_dir.to_path_buf();
    tokio::spawn(async move { run_service(cfg, rx, worker, data, adopted_pid).await });
    ServiceHandle { tx, shared }
}

/// 认领外部进程时，从日志文件尾部恢复最近输出到环形缓冲（去掉落盘时加的 `[时间] ` 前缀）。
fn preload_ring(s: &mut ServiceShared) {
    let Ok(text) = std::fs::read_to_string(&s.log_path) else { return };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(RING_CAP);
    for raw in &lines[start..] {
        let text = if raw.starts_with('[') {
            raw.find("] ").map(|i| &raw[i + 2..]).unwrap_or(raw)
        } else {
            raw
        };
        s.seq += 1;
        s.ring.push_back(LogLine { seq: s.seq, text: text.to_string() });
    }
}

struct OutLine {
    stream: u8,
    text: String,
}

async fn pump<R: AsyncRead + Unpin>(mut r: R, stream: u8, tx: mpsc::Sender<OutLine>) {
    // Read raw bytes and split on '\n' ourselves: `lines()` gives up on the first non-UTF-8 byte
    // (Arclight / NeoForge print GBK on zh-CN Windows), which used to silently stop the output pump.
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = [0u8; 8192];
    let send = |raw: &[u8]| -> Option<OutLine> {
        let mut end = raw.len();
        while end > 0 && (raw[end - 1] == b'\n' || raw[end - 1] == b'\r') {
            end -= 1;
        }
        let raw = &raw[..end];
        let text = match std::str::from_utf8(raw) {
            Ok(s) => s.trim_start_matches('\u{feff}').to_string(),
            Err(_) => {
                // mixed output: decode the invalid parts as GBK, the rest as UTF-8
                let mut out = String::with_capacity(raw.len());
                let mut rest = raw;
                while !rest.is_empty() {
                    match std::str::from_utf8(rest) {
                        Ok(s) => {
                            out.push_str(s);
                            break;
                        }
                        Err(e) => {
                            let good = e.valid_up_to();
                            if good > 0 {
                                out.push_str(std::str::from_utf8(&rest[..good]).unwrap_or(""));
                            }
                            // take bytes up to the next ASCII byte as one GBK run
                            let mut bad = good;
                            while bad < rest.len() && rest[bad] >= 0x80 {
                                bad += 1;
                            }
                            if bad == good {
                                bad += 1;
                                out.push('\u{fffd}');
                            } else {
                                let (decoded, _, _) = encoding_rs::GBK.decode(&rest[good..bad]);
                                out.push_str(&decoded);
                            }
                            rest = &rest[bad..];
                        }
                    }
                }
                out.trim_start_matches('\u{feff}').to_string()
            }
        };
        Some(OutLine { stream, text: text.to_string() })
    };
    loop {
        match r.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=pos).collect();
                    let Some(out) = send(&line) else { return };
                    if tx.send(out).await.is_err() {
                        return;
                    }
                }
            }
            Err(_) => break,
        }
    }
    if !buf.is_empty() {
        if let Some(out) = send(&buf) {
            let _ = tx.send(out).await;
        }
    }
}

fn push_line(shared: &Shared, stream: u8, text: &str, detect_startup: bool) {
    let mut s = shared.lock().unwrap();
    let line = if stream == 2 { format!("[stderr] {text}") } else { text.to_string() };
    if s.ring.len() >= RING_CAP {
        s.ring.pop_front();
    }
    s.seq += 1;
    let seq = s.seq;
    s.ring.push_back(LogLine { seq, text: line });
    let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&s.log_path) {
        let _ = writeln!(f, "[{stamp}] {text}");
    }
    // startup detection
    if detect_startup && s.status == "starting" {
        if let Some(pat) = s.cfg.health.startup_pattern.clone() {
            if !pat.is_empty() && text.contains(&pat) {
                s.status = "running".into();
            }
        }
    }
}

fn log_daemon(data_dir: &Path, msg: &str) {
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("vined.log")) {
        let _ = writeln!(f, "[{stamp}] {msg}");
    }
}

pub fn audit(data_dir: &Path, service: &str, line: &str) {
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("audit.log")) {
        let _ = writeln!(f, "[{stamp}] {service}: {line}");
    }
}

fn write_diag(
    data_dir: &Path,
    cfg: &ServiceConfig,
    pid: Option<u32>,
    code: Option<i32>,
    uptime_secs: u64,
    kind: &str,
    ring: &VecDeque<LogLine>,
) -> Option<String> {
    #[derive(Serialize)]
    struct Diag<'a> {
        detected_at: String,
        service: &'a str,
        last_pid: Option<u32>,
        exit_code: Option<i32>,
        uptime_secs: u64,
        classification: &'a str,
        hs_err: Option<String>,
        log_tail: Vec<String>,
    }
    let hs = std::fs::read_dir(&cfg.workdir)
        .ok()
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    n.starts_with("hs_err_pid") && n.ends_with(".log")
                })
                .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
                .map(|e| e.path().display().to_string())
        })
        .flatten();
    let len = ring.len();
    let tail: Vec<String> = ring.iter().skip(len.saturating_sub(40)).map(|l| l.text.clone()).collect();
    let diag = Diag {
        detected_at: Local::now().to_rfc3339(),
        service: &cfg.id,
        last_pid: pid,
        exit_code: code,
        uptime_secs,
        classification: kind,
        hs_err: hs,
        log_tail: tail,
    };
    let dir = data_dir.join("services").join(&cfg.id).join("exit");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("exit-{}.json", Local::now().format("%Y%m%d-%H%M%S")));
    let body = serde_json::to_string_pretty(&diag).ok()?;
    std::fs::write(&path, body).ok()?;
    Some(path.display().to_string())
}

async fn launch(
    cfg: &ServiceConfig,
    child: &mut Option<Child>,
    stdin: &mut Option<ChildStdin>,
    line_rx: &mut Option<mpsc::Receiver<OutLine>>,
    shared: &Shared,
    data_dir: &Path,
) -> Result<u32, String> {
    // 端口已经被占着就不再起第二个实例：旧守护脚本、手工启动的进程都很可能正占着这个端口，
    // 盲目拉起只会让两个实例抢同一个端口，把本来能用的服务拖下水。
    if let Some(port) = cfg.health.port {
        if port_open(port).await {
            return Err(format!(
                "端口 {port} 已被占用，已取消启动以免起第二个实例。可能是旧守护脚本或手工启动的同一服务；\
                 查占用进程：netstat -ano | findstr :{port}。确要由 VineNode 接管，请先停掉占用方（或给服务换端口）。"
            ));
        }
    }
    let (prog, args) = match cfg.kind {
        ServiceKind::McJava => cfg.mc_command()?,
        ServiceKind::Process => cfg.program_command()?,
    };
    let prog_path = {
        let p = PathBuf::from(&prog);
        if p.is_absolute() {
            p
        } else {
            let joined = Path::new(&cfg.workdir).join(&p);
            if joined.exists() {
                joined
            } else if p.exists() {
                p
            } else {
                // 不在工作目录里，就按原样交给系统从 PATH 里找（cmd.exe、node 等）
                p
            }
        }
    };
    let mut cmd = Command::new(&prog_path);
    cmd.args(&args)
        .current_dir(&cfg.workdir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    for (k, v) in &cfg.launch.env {
        cmd.env(k, v);
    }
    let mut c = cmd
        .spawn()
        .map_err(|e| format!("spawn {} failed: {e}", prog_path.display()))?;
    let pid = c.id().unwrap_or(0);
    *stdin = c.stdin.take();
    let (tx, rx) = mpsc::channel::<OutLine>(1024);
    if let Some(so) = c.stdout.take() {
        let tx = tx.clone();
        tokio::spawn(async move { pump(so, 1, tx).await });
    }
    if let Some(se) = c.stderr.take() {
        tokio::spawn(async move { pump(se, 2, tx).await });
    }
    *line_rx = Some(rx);
    *child = Some(c);
    {
        let mut s = shared.lock().unwrap();
        s.pid = Some(pid);
        s.started_at = Some(Local::now());
        s.status = "starting".into();
        if s.cfg.health.startup_pattern.as_deref().unwrap_or("").is_empty() && s.cfg.health.port.is_none() {
            s.status = "running".into();
        }
    }
    // 记下根进程（pid + 创建时间）：守护异常退出后重启时凭它认领还活着的子进程
    if let Some(o) = Owned::capture(pid, &cfg.name, &Local::now().to_rfc3339()) {
        o.save(&owned::owned_path(data_dir, &cfg.id));
    }
    Ok(pid)
}

async fn write_stdin(stdin: &mut Option<ChildStdin>, line: &str) -> Result<(), String> {
    match stdin.as_mut() {
        Some(si) => {
            si.write_all(format!("{line}\n").as_bytes()).await.map_err(|e| e.to_string())?;
            si.flush().await.map_err(|e| e.to_string())?;
            Ok(())
        }
        None => Err("service has no open stdin (not running)".into()),
    }
}

async fn port_open(port: u16) -> bool {
    let addr = format!("127.0.0.1:{port}");
    matches!(
        tokio::time::timeout(Duration::from_millis(300), tokio::net::TcpStream::connect(addr)).await,
        Ok(Ok(_))
    )
}

async fn run_service(
    _initial_cfg: ServiceConfig,
    mut rx: mpsc::Receiver<Ctrl>,
    shared: Shared,
    data_dir: PathBuf,
    mut adopted_pid: Option<u32>,
) {
    let mut child: Option<Child> = None;
    let mut stdin: Option<ChildStdin> = None;
    let mut line_rx: Option<mpsc::Receiver<OutLine>> = None;
    let mut stopping = false;
    let mut pending_restart = false;
    let mut stop_deadline: Option<Instant> = None;
    let mut restart_at: Option<Instant> = None;
    let mut start_deadline: Option<Instant> = None;
    let mut spawned_at: Option<Instant> = None;
    let mut running_since: Option<Instant> = None;
    // set while a graceful Shutdown is in progress; answered once the process has actually exited
    let mut shutdown_reply: Option<Reply> = None;

    loop {
        // refresh from shared state so settings changes (Xmx, restart policy, autostart) apply without restarting vined
        let cfg: ServiceConfig = shared.lock().unwrap().cfg.clone();
        let now = Instant::now();
        let mut next = now + Duration::from_secs(1);
        for t in [stop_deadline, restart_at, start_deadline].into_iter().flatten() {
            if t < next {
                next = t;
            }
        }
        let timer = tokio::time::sleep_until(tokio::time::Instant::from_std(next));

        tokio::select! {
            ctrl = rx.recv() => {
                match ctrl {
                    Some(Ctrl::Start(reply)) => {
                        if child.is_some() {
                            let _ = reply.send(Err("already running".into()));
                        } else if let Some(pid) = adopted_pid {
                            let _ = reply.send(Err(format!(
                                "外部进程 pid {pid} 还在运行（上一次守护遗留的），不能重复启动；已不再需要就先「强制结束」，然后再启动"
                            )));
                        } else {
                            restart_at = None;
                            stopping = false;
                            pending_restart = false;
                            stop_deadline = None;
                            { let mut s = shared.lock().unwrap(); s.failures = 0; s.last_exit = None; }
                            match launch(&cfg, &mut child, &mut stdin, &mut line_rx, &shared, &data_dir).await {
                                Ok(pid) => {
                                    spawned_at = Some(Instant::now());
                                    running_since = None;
                                    start_deadline = Some(Instant::now() + Duration::from_secs(cfg.health.startup_timeout_secs));
                                    let _ = reply.send(Ok(()));
                                    log_daemon(&data_dir, &format!("{}: started pid {pid}", cfg.id));
                                }
                                Err(e) => {
                                    let diag = write_diag(&data_dir, &cfg, None, None, 0, "spawn-failed", &shared.lock().unwrap().ring);
                                    let mut s = shared.lock().unwrap();
                                    s.status = "crashed".into();
                                    s.last_exit = Some(ExitInfo { at: Local::now().to_rfc3339(), code: None, uptime_secs: 0, kind: "spawn-failed".into(), diag_file: diag });
                                    log_daemon(&data_dir, &format!("{}: {e}", cfg.id));
                                    let _ = reply.send(Err(e));
                                }
                            }
                        }
                    }
                    Some(Ctrl::Stop { force, reply }) => {
                        if let Some(c) = child.as_mut() {
                            if force {
                                let _ = c.kill().await;
                            } else {
                                stopping = true;
                                stop_deadline = Some(Instant::now() + Duration::from_secs(cfg.control.stop_timeout_secs));
                                if let Some(stop_line) = cfg.stop_line() {
                                    { let mut s = shared.lock().unwrap(); s.status = "stopping".into(); }
                                    let _ = write_stdin(&mut stdin, &stop_line).await;
                                } else {
                                    let _ = c.kill().await;
                                }
                            }
                            let _ = reply.send(Ok(()));
                        } else if let Some(pid) = adopted_pid {
                            if force {
                                let res = crate::metrics::terminate(pid);
                                if let Err(e) = &res {
                                    log_daemon(&data_dir, &format!("{}: {e}", cfg.id));
                                }
                                let _ = reply.send(res);
                            } else {
                                let _ = reply.send(Err(format!(
                                    "pid {pid} 是外部进程（上一次守护遗留），没有输入管道，发不了停止命令；只能「强制结束」"
                                )));
                            }
                        } else {
                            restart_at = None;
                            { let mut s = shared.lock().unwrap(); s.status = "stopped".into(); s.failures = 0; }
                            let _ = reply.send(Ok(()));
                        }
                    }
                    Some(Ctrl::Restart(reply)) => {
                        restart_at = None;
                        if child.is_some() {
                            pending_restart = true;
                            stopping = true;
                            stop_deadline = Some(Instant::now() + Duration::from_secs(cfg.control.stop_timeout_secs));
                            if let Some(stop_line) = cfg.stop_line() {
                                { let mut s = shared.lock().unwrap(); s.status = "stopping".into(); }
                                let _ = write_stdin(&mut stdin, &stop_line).await;
                            } else if let Some(c) = child.as_mut() {
                                let _ = c.kill().await;
                            }
                            let _ = reply.send(Ok(()));
                        } else if let Some(pid) = adopted_pid {
                            let _ = reply.send(Err(format!("外部进程 pid {pid} 无法重启，请先强制结束它再启动")));
                        } else {
                            stopping = false;
                            match launch(&cfg, &mut child, &mut stdin, &mut line_rx, &shared, &data_dir).await {
                                Ok(_) => {
                                    spawned_at = Some(Instant::now());
                                    running_since = None;
                                    start_deadline = Some(Instant::now() + Duration::from_secs(cfg.health.startup_timeout_secs));
                                    let _ = reply.send(Ok(()));
                                }
                                Err(e) => { let _ = reply.send(Err(e)); }
                            }
                        }
                    }
                    Some(Ctrl::Send { line, reply }) => {
                        if stdin.is_none() && adopted_pid.is_some() {
                            let pid = adopted_pid.unwrap_or(0);
                            let _ = reply.send(Err(format!(
                                "pid {pid} 是外部进程，没法向它的 stdin 写命令；要控制请先「强制结束」再正常启动"
                            )));
                        } else {
                            let res = write_stdin(&mut stdin, &line).await;
                            if res.is_ok() {
                                audit(&data_dir, &cfg.id, &line);
                                push_line(&shared, 3, &format!("> {line}"), false);
                            }
                            let _ = reply.send(res);
                        }
                    }
                    Some(Ctrl::SetAuto { enabled, reply }) => {
                        let mut s = shared.lock().unwrap();
                        s.auto_restart = enabled;
                        if enabled && s.status == "crashed" {
                            s.status = "stopped".into();
                            s.failures = 0;
                        }
                        let _ = reply.send(Ok(()));
                    }
                    Some(Ctrl::Shutdown(reply)) => {
                        restart_at = None;
                        pending_restart = false;
                        if let Some(c) = child.as_mut() {
                            shutdown_reply = Some(reply);
                            stopping = true;
                            stop_deadline = Some(Instant::now() + Duration::from_secs(cfg.control.stop_timeout_secs));
                            if let Some(stop_line) = cfg.stop_line() {
                                { let mut s = shared.lock().unwrap(); s.status = "stopping".into(); }
                                let _ = write_stdin(&mut stdin, &stop_line).await;
                            } else {
                                let _ = c.kill().await;
                            }
                        } else if adopted_pid.is_some() {
                            // 外部进程不是本次守护拉起的，关守护时不动它；owned.json 留着，下次启动还能认领
                            let _ = reply.send(Ok(()));
                            break;
                        } else {
                            { let mut s = shared.lock().unwrap(); s.status = "stopped".into(); }
                            let _ = reply.send(Ok(()));
                            break;
                        }
                    }
                    None => {
                        if let Some(c) = child.as_mut() {
                            let _ = c.kill().await;
                        }
                        break;
                    }
                }
            }

            line = async { line_rx.as_mut().unwrap().recv().await }, if line_rx.is_some() => {
                match line {
                    Some(l) => {
                        push_line(&shared, l.stream, &l.text, true);
                        if running_since.is_none() && shared.lock().unwrap().status == "running" {
                            running_since = Some(Instant::now());
                            start_deadline = None;
                        }
                    }
                    None => { line_rx = None; }
                }
            }

            st = async { child.as_mut().unwrap().wait().await }, if child.is_some() => {
                let exit_code = st.ok().and_then(|s| s.code());
                let now_inst = Instant::now();
                let uptime = spawned_at.map(|s| now_inst.duration_since(s).as_secs()).unwrap_or(0);
                let was_stopping = stopping;
                let want_restart = pending_restart;
                stopping = false;
                pending_restart = false;
                stop_deadline = None;
                start_deadline = None;
                child = None;
                stdin = None;
                // drain lines that arrived before exit
                if let Some(mut r) = line_rx.take() {
                    while let Ok(l) = r.try_recv() {
                        push_line(&shared, l.stream, &l.text, true);
                    }
                }
                let last_pid = { shared.lock().unwrap().pid.take() };
                owned::remove(&owned::owned_path(&data_dir, &cfg.id));
                let ring_oom = { shared.lock().unwrap().ring.iter().rev().take(200).any(|l| l.text.contains("OutOfMemoryError")) };
                let kind = if was_stopping { "requested" }
                    else if ring_oom { "oom" }
                    else if exit_code == Some(0) { "normal" }
                    else { "crash" };
                let diag = write_diag(&data_dir, &cfg, last_pid, exit_code, uptime, kind, &shared.lock().unwrap().ring);
                { let mut s = shared.lock().unwrap();
                  s.last_exit = Some(ExitInfo { at: Local::now().to_rfc3339(), code: exit_code, uptime_secs: uptime, kind: kind.into(), diag_file: diag.clone() });
                  s.started_at = None;
                }
                // seq is bumped by push_line; append the marker through it
                push_line(&shared, 3, &format!("--- process exited: code={exit_code:?}, kind={kind}, uptime={uptime}s ---"), false);
                log_daemon(&data_dir, &format!("{}: exited code={exit_code:?} kind={kind} uptime={uptime}s", cfg.id));
                spawned_at = None;
                running_since = None;

                if want_restart {
                    { let mut s = shared.lock().unwrap(); s.failures = 0; }
                    match launch(&cfg, &mut child, &mut stdin, &mut line_rx, &shared, &data_dir).await {
                        Ok(pid) => {
                            spawned_at = Some(Instant::now());
                            start_deadline = Some(Instant::now() + Duration::from_secs(cfg.health.startup_timeout_secs));
                            log_daemon(&data_dir, &format!("{}: restarted pid {pid}", cfg.id));
                        }
                        Err(e) => { let mut s = shared.lock().unwrap(); s.status = "crashed".into(); log_daemon(&data_dir, &format!("{}: {e}", cfg.id)); }
                    }
                } else if was_stopping {
                    let mut s = shared.lock().unwrap();
                    s.status = "stopped".into();
                    s.failures = 0;
                    drop(s);
                    if let Some(reply) = shutdown_reply.take() {
                        let _ = reply.send(Ok(()));
                        break;
                    }
                } else {
                    let (auto, policy, max_failures, backoff, stable) = {
                        let s = shared.lock().unwrap();
                        (s.auto_restart, cfg.restart.policy, cfg.restart.max_failures, cfg.restart.backoff.clone(), cfg.restart.stable_secs)
                    };
                    let should = auto && match policy {
                        RestartPolicy::Never => false,
                        RestartPolicy::Always => true,
                        RestartPolicy::OnFailure => kind != "normal",
                    };
                    let mut s = shared.lock().unwrap();
                    if should {
                        if uptime >= stable { s.failures = 0; }
                        s.failures += 1;
                        if s.failures > max_failures {
                            s.status = "crashed".into();
                            log_daemon(&data_dir, &format!("{}: circuit breaker tripped after {} failures", cfg.id, s.failures));
                        } else {
                            let list = if backoff.is_empty() { vec![5] } else { backoff };
                            let delay = list[((s.failures - 1) as usize).min(list.len() - 1)];
                            s.status = "backoff".into();
                            restart_at = Some(Instant::now() + Duration::from_secs(delay));
                            log_daemon(&data_dir, &format!("{}: restart in {delay}s (failure {})", cfg.id, s.failures));
                        }
                    } else {
                        s.status = "stopped".into();
                    }
                }
            }

            _ = timer => {
                // 认领的外部进程只能轮询它是否还在
                if let Some(pid) = adopted_pid {
                    if !crate::metrics::is_alive(pid) {
                        adopted_pid = None;
                        owned::remove(&owned::owned_path(&data_dir, &cfg.id));
                        let uptime = {
                            let mut s = shared.lock().unwrap();
                            let uptime = s.started_at.map(|t| (Local::now() - t).num_seconds().max(0) as u64).unwrap_or(0);
                            s.pid = None;
                            s.started_at = None;
                            s.status = "stopped".into();
                            s.failures = 0;
                            s.last_exit = Some(ExitInfo { at: Local::now().to_rfc3339(), code: None, uptime_secs: uptime, kind: "external-exit".into(), diag_file: None });
                            uptime
                        };
                        push_line(&shared, 3, &format!("--- external process pid {pid} exited, uptime={uptime}s ---"), false);
                        log_daemon(&data_dir, &format!("{}: adopted pid {pid} exited after {uptime}s", cfg.id));
                    }
                }
                let now_inst = Instant::now();
                if let Some(sd) = stop_deadline {
                    if now_inst >= sd {
                        stop_deadline = None;
                        if let Some(c) = child.as_mut() {
                            let _ = c.kill().await;
                            log_daemon(&data_dir, &format!("{}: graceful stop timed out, killed", cfg.id));
                        }
                    }
                }
                if let Some(rd) = restart_at {
                    if now_inst >= rd {
                        restart_at = None;
                        match launch(&cfg, &mut child, &mut stdin, &mut line_rx, &shared, &data_dir).await {
                            Ok(pid) => {
                                spawned_at = Some(Instant::now());
                                running_since = None;
                                start_deadline = Some(Instant::now() + Duration::from_secs(cfg.health.startup_timeout_secs));
                                log_daemon(&data_dir, &format!("{}: auto-started pid {pid}", cfg.id));
                            }
                            Err(e) => {
                                let diag = write_diag(&data_dir, &cfg, None, None, 0, "spawn-failed", &shared.lock().unwrap().ring);
                                let mut s = shared.lock().unwrap();
                                s.failures += 1;
                                s.last_exit = Some(ExitInfo { at: Local::now().to_rfc3339(), code: None, uptime_secs: 0, kind: "spawn-failed".into(), diag_file: diag });
                                if s.failures > cfg.restart.max_failures { s.status = "crashed".into(); }
                                else { s.status = "backoff".into(); restart_at = Some(Instant::now() + Duration::from_secs(5)); }
                                log_daemon(&data_dir, &format!("{}: {e}", cfg.id));
                            }
                        }
                    }
                }
                // startup readiness: port check, or give up waiting after the timeout
                if let Some(dl) = start_deadline {
                    let (status, port) = { let s = shared.lock().unwrap(); (s.status.clone(), s.cfg.health.port) };
                    if status == "starting" {
                        let mut ready = false;
                        if let Some(p) = port { if port_open(p).await { ready = true; } }
                        if ready {
                            shared.lock().unwrap().status = "running".into();
                            running_since = Some(Instant::now());
                            start_deadline = None;
                        } else if now_inst >= dl {
                            shared.lock().unwrap().status = "running".into();
                            running_since = Some(Instant::now());
                            start_deadline = None;
                            log_daemon(&data_dir, &format!("{}: startup marker not seen within timeout, treating as running", cfg.id));
                        }
                    } else {
                        start_deadline = None;
                    }
                }
            }
        }
    }
}