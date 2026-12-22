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

use crate::config::{self as config_mod, BackupSchedule};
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
    /// Replace the scheduled-backup settings held in shared state.
    SetBackup { schedule: BackupSchedule, reply: Reply },
    /// Replace the daily-task list held in shared state.
    SetTasks { tasks: Vec<crate::tasks::DailyTask>, reply: Reply },
    /// 认领一个正在运行的外部进程（旧守护 / 旧看门狗 / 手动启动留下的）：只接管监视，不接管输入输出。
    Adopt { pid: u32, reply: Reply },
    /// 解除认领（进程继续运行）。
    ReleaseAdopt(Reply),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExitInfo {
    pub at: String,
    pub code: Option<i32>,
    pub uptime_secs: u64,
    /// requested | normal | oom | crash | spawn-failed
    pub kind: String,
    pub diag_file: Option<String>,
    /// 崩溃原因的中文诊断提示（重启后可据此处理）
    #[serde(default)]
    pub hint: Option<String>,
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
    /// 定时自动备份设置（与 data/services/<id>/backup.json 对应）
    pub backup: BackupSchedule,
    /// 每日定时任务（与 data/services/<id>/tasks.json 对应）
    pub tasks: Vec<crate::tasks::DailyTask>,
    /// 最近一次 RCON `tps` 采样：(1 分钟, 5 分钟, 15 分钟)
    pub tps: Option<(f64, f64, f64)>,
    /// 最近 1 小时的资源采样（每 10 秒一个点）
    pub history: Vec<HistoryPoint>,
    /// 最近一次 RCON `list` 拿到的在线玩家数
    pub players_now: Option<u32>,
    /// 最近一次 RCON `mspt` 拿到的平均 tick 耗时（毫秒，Paper 系）
    pub mspt: Option<f64>,
    /// 最近的玩家进出服事件（最多保留 50 条）
    pub player_events: Vec<PlayerEvent>,
    pub event_seq: u64,
}

/// 玩家进出服事件（从服务端日志解析）
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PlayerEvent {
    pub seq: u64,
    /// unix 秒
    pub ts: i64,
    /// join / leave
    pub kind: String,
    pub name: String,
}

/// 趋势曲线的一个采样点
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HistoryPoint {
    /// unix 秒
    pub ts: i64,
    /// 工作集内存字节数
    pub mem_bytes: Option<u64>,
    /// 1 分钟 TPS（仅 MC + RCON）
    pub tps: Option<f64>,
    /// 在线玩家数（仅 MC + RCON，60 秒更新一次）
    #[serde(default)]
    pub players: Option<u32>,
    /// 平均 MSPT（毫秒，仅 MC + RCON 且服务端支持 `mspt` 命令）
    #[serde(default)]
    pub mspt: Option<f64>,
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
    /// 最近一次 RCON 采样的 TPS（[1m, 5m, 15m]），没开 RCON 或没采到就是 None
    #[serde(default)]
    pub tps: Option<[f64; 3]>,
    /// 最近一次 RCON `mspt` 采样的平均 tick 耗时（毫秒）
    #[serde(default)]
    pub mspt: Option<f64>,
    /// 最近的玩家进出服事件（最多 20 条）
    #[serde(default)]
    pub player_events: Vec<PlayerEvent>,
    #[serde(default)]
    pub last_event_seq: u64,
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
            tps: s.tps.map(|(a, b, c)| [a, b, c]),
            mspt: s.mspt,
            player_events: {
                let len = s.player_events.len();
                s.player_events.iter().skip(len.saturating_sub(20)).cloned().collect()
            },
            last_event_seq: s.event_seq,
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
        backup: config_mod::load_schedule(data_dir, &cfg.id),
        tasks: crate::tasks::load(data_dir, &cfg.id),
        tps: None,
        history: Vec::new(),
        players_now: None,
        mspt: None,
        player_events: Vec::new(),
        event_seq: 0,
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

/// Windows FILETIME（1601-01-01 起的 100ns 计数）转本地时间，用来还原被认领进程的启动时刻。
fn filetime_to_local(ft: u64) -> Option<DateTime<Local>> {
    if ft < 116_444_736_000_000_000 {
        return None;
    }
    let unix_secs = (ft / 10_000_000) as i64 - 11_644_473_600;
    DateTime::from_timestamp(unix_secs, 0).map(|t| t.with_timezone(&Local))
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

/// 日志文件超过上限就轮转成 .1 / .2（最多留 LOG_KEEP 份），避免长年累月把磁盘写满。
const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
const LOG_KEEP: usize = 2;

fn append_log_rotating(path: &Path, line: &str) {
    if let Ok(md) = std::fs::metadata(path) {
        if md.len() >= LOG_MAX_BYTES {
            for i in (1..LOG_KEEP).rev() {
                let from = path.with_extension(format!("log.{i}"));
                let to = path.with_extension(format!("log.{}", i + 1));
                if from.exists() {
                    let _ = std::fs::rename(&from, &to);
                }
            }
            let _ = std::fs::rename(path, path.with_extension("log.1"));
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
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
    append_log_rotating(&s.log_path, &format!("[{stamp}] {text}"));
    // startup detection
    if detect_startup && s.status == "starting" {
        if let Some(pat) = s.cfg.health.startup_pattern.clone() {
            if !pat.is_empty() && text.contains(&pat) {
                s.status = "running".into();
            }
        }
    }
}

pub fn log_daemon(data_dir: &Path, msg: &str) {
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
    append_log_rotating(&dir.join("vined.log"), &format!("[{stamp}] {msg}"));
}

pub fn audit(data_dir: &Path, service: &str, line: &str) {
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
    append_log_rotating(&dir.join("audit.log"), &format!("[{stamp}] {service}: {line}"));
}

/// 按日志尾部猜一条最可能的原因和处理建议，给界面直接显示。
/// 规则按可能性从高到低排，命中即返回。
pub fn diagnose(kind: &str, tail: &[String]) -> Option<String> {
    let joined = tail.join("\n");
    let has = |needle: &str| joined.to_lowercase().contains(&needle.to_lowercase());
    let first_hit = |needles: &[&str]| -> Option<String> {
        tail.iter()
            .find(|l| needles.iter().any(|n| l.to_lowercase().contains(&n.to_lowercase())))
            .map(|l| l.trim().to_string())
    };

    if kind == "oom" || has("OutOfMemoryError") || has("GC overhead limit exceeded") {
        return Some("java 内存不足（OutOfMemoryError）。到「配置」里把最大内存 Xmx 调大一些，或减少同时在线人数 / 插件 / 模组数量。".into());
    }
    if has("Address already in use") || has("FAILED TO BIND TO PORT") || has("BindException") {
        return Some("端口被占用，服务器没能绑定端口。很可能另一个服务端实例还在运行；先停掉占用端口的进程再启动。".into());
    }
    if has("UnsupportedClassVersionError") || has("Compiled by a more recent version of the Java Runtime") {
        return Some("Java 版本太旧，当前 Java 跑不了这个服务端。到「配置」-「运行设置」里换一个更新版本的 Java（或重新安装时选择更高版本）。".into());
    }
    if let Some(line) = first_hit(&["Unable to access jarfile", "Could not find or load main class", "NoSuchFileException"]) {
        return Some(format!("启动文件（jar）缺失或路径不对，服务端没找到它。检查安装目录是否被移动/删除，或重新安装。相关日志：{line}"));
    }
    if let Some(line) = first_hit(&["java.lang.OutOfMemoryError"]) {
        return Some(format!("java 内存不足。相关日志：{line}"));
    }
    if let Some(line) = first_hit(&["IllegalArgumentException", "Exception in thread", "java.lang.", "Caused by:"]) {
        return Some(format!("日志里出现异常，通常是插件/模组或配置出错。相关日志：{line}"));
    }
    if kind == "crash" {
        return Some("进程异常退出但没有留下明显错误日志。打开该服务的「日志」查看退出前最后几行；如果反复发生，请确认内存和服务端版本是否匹配。".into());
    }
    None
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
        hint: Option<String>,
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
    let hint = diagnose(kind, &tail);
    let diag = Diag {
        detected_at: Local::now().to_rfc3339(),
        service: &cfg.id,
        last_pid: pid,
        exit_code: code,
        uptime_secs,
        classification: kind,
        hs_err: hs,
        hint,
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

/// 解析 Paper/Spigot `tps` 命令的返回，例如：
/// `TPS from last 1m, 5m, 15m: 20.0, 20.0, 20.0`（可能带 § 颜色符或 * 标记）。
fn parse_tps(text: &str) -> Option<(f64, f64, f64)> {
    let (_, rest) = text.split_once(':')?;
    let clean: String = rest
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.' || *c == ',' || *c == ' ' || *c == '-')
        .collect();
    let nums: Vec<f64> = clean.split(',').filter_map(|p| p.trim().parse::<f64>().ok()).collect();
    if nums.len() >= 3 {
        Some((nums[0], nums[1], nums[2]))
    } else {
        None
    }
}

/// 从 RCON `list` 的返回里解析在线人数，例如 `There are 3 of a max of 20 players online: a, b, c`。
fn parse_list_count(text: &str) -> Option<u32> {
    let idx = text.find("There are ")?;
    let rest = &text[idx + "There are ".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().ok()
}

/// 解析 Paper/Spigot `mspt` 的返回，例如：
/// `Server tick times (avg/min): 3.12/0.85 ms`（部分版本是 `Average MSPT: 3.12`）。
/// 取冒号后的第一个数字作为平均 tick 耗时（毫秒）。
fn parse_mspt(text: &str) -> Option<f64> {
    let idx = text.rfind(':')?;
    let rest = &text[idx + 1..];
    let clean: String = rest
        .chars()
        .map(|c| if c.is_ascii_digit() || c == '.' { c } else { ' ' })
        .collect();
    let first = clean.split_whitespace().next()?;
    let v = first.parse::<f64>().ok()?;
    if v.is_finite() && v >= 0.0 { Some(v) } else { None }
}

/// 从一行服务端日志里识别玩家进服 / 退服：
/// `[13:05:22] [Server thread/INFO]: Steve joined the game`（Paper 还可能在名字后带 `(127.0.0.1)`）
fn parse_player_event(text: &str) -> Option<(&'static str, String)> {
    let (head, kind) = if let Some(i) = text.find(" joined the game") {
        (&text[..i], "join")
    } else if let Some(i) = text.find(" left the game") {
        (&text[..i], "leave")
    } else {
        return None;
    };
    let mut name = head.rsplit("]: ").next()?.trim();
    // 聊天前缀之类的 `[Not Secure] ` 去掉
    while let Some(rest) = name.strip_prefix('[') {
        match rest.find("] ") {
            Some(i) => name = rest[i + 2..].trim(),
            None => return None,
        }
    }
    if name.is_empty() || name.len() > 24 || name.contains(' ') || name.contains('[') || name.contains(']') {
        return None;
    }
    Some((kind, name.to_string()))
}

/// 记录一条玩家进出服事件（写共享状态、vined.log、audit.log，并按需推 Webhook）。
fn record_player_event(shared: &Shared, data_dir: &Path, service_id: &str, line: &str) {
    let Some((kind, name)) = parse_player_event(line) else { return };
    {
        let mut s = shared.lock().unwrap();
        s.event_seq += 1;
        let seq = s.event_seq;
        s.player_events.push(PlayerEvent { seq, ts: Local::now().timestamp(), kind: kind.to_string(), name: name.clone() });
        if s.player_events.len() > 50 {
            let excess = s.player_events.len() - 50;
            s.player_events.drain(0..excess);
        }
    }
    log_daemon(data_dir, &format!("{service_id}: player {kind} {name}"));
    audit(data_dir, service_id, &format!("player {kind}: {name}"));
    let service_name = shared.lock().unwrap().cfg.name.clone();
    crate::notify::player_event(data_dir, &service_name, &name, kind == "join");
}

/// 事件推送到 Webhook（没开通知就什么也不做）。
fn notify_event(data_dir: &Path, title: &str, body: &str) {
    crate::notify::event(data_dir, title, body);
}

/// 云备份上传（WebDAV）：返回写进日志的短句；没开返回空串，失败记 vined.log。
fn cloud_note(data_dir: &Path, id: &str, file: &str) -> String {
    match crate::settings::sync_cloud(data_dir, id, file) {
        Ok(Some(u)) => format!("，云端已上传 {u}"),
        Ok(None) => String::new(),
        Err(e) => {
            log_daemon(data_dir, &format!("{id}: cloud upload failed: {e}"));
            format!("，云端上传失败：{e}")
        }
    }
}

/// 倒计时公告的时间点：开始时一次，然后 5 分钟 / 3 分钟 / 2 分钟 / 1 分钟 / 30 秒 ... 最后每秒。
fn countdown_marks(total: u64) -> Vec<u64> {
    let mut v = vec![total];
    for m in [300u64, 180, 120, 60, 30, 15, 10, 5, 4, 3, 2, 1] {
        if m < total {
            v.push(m);
        }
    }
    v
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
    // 定时备份：记录上次生效的设置签名，变化时重新计算下次备份时间
    let mut sched_sig: Option<(bool, u64, usize)> = None;
    let mut next_backup: Option<Instant> = None;
    // 卡死检测：最近一次端口探测时间、端口开始连不上的时间
    let mut last_probe: Option<Instant> = None;
    let mut dead_since: Option<Instant> = None;
    // 带公告的定时重启：(重启时刻, 还没播报的倒计时秒数)
    let mut planned_restart: Option<(Instant, Vec<u64>)> = None;
    // 趋势采样：上次记录资源点的时间
    let mut last_hist: Option<Instant> = None;
    // TPS 采样（MC + 开启 RCON）：上次采样时间、连续低 TPS 次数
    let mut last_tps_probe: Option<Instant> = None;
    let mut low_tps_streak: u32 = 0;
    let mut high_mspt_streak: u32 = 0;
    // 外部认领的 MC 进程：跟踪工作目录 logs\latest.log 的读取位置
    let mut ext_log: Option<(PathBuf, u64)> = None;

    loop {
        // refresh from shared state so settings changes (Xmx, restart policy, autostart) apply without restarting vined
        let cfg: ServiceConfig = shared.lock().unwrap().cfg.clone();
        let sched = shared.lock().unwrap().backup.clone();
        let now = Instant::now();
        let sig = (sched.enabled, sched.interval_hours, sched.keep);
        if sched_sig != Some(sig) {
            sched_sig = Some(sig);
            next_backup = if sched.enabled {
                let due_secs = sched
                    .last_run_at
                    .as_deref()
                    .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                    .map(|last| {
                        let due = last.with_timezone(&Local) + chrono::Duration::seconds((sched.interval_hours.max(1) * 3600) as i64);
                        (due - Local::now()).num_seconds()
                    });
                // 刚启用或上次备份早就过期：几秒后先备份一次
                Some(match due_secs {
                    Some(s) if s > 0 => Instant::now() + Duration::from_secs(s as u64),
                    _ => Instant::now() + Duration::from_secs(5),
                })
            } else {
                None
            };
        }
        let mut next = now + Duration::from_secs(1);
        for t in [stop_deadline, restart_at, start_deadline, next_backup].into_iter().flatten() {
            if t < next {
                next = t;
            }
        }
        let timer = tokio::time::sleep_until(tokio::time::Instant::from_std(next));

        tokio::select! {
            ctrl = rx.recv() => {
                match ctrl {
                    Some(Ctrl::Start(reply)) => {
                        // 重新读一遍共享配置：刚保存的运行设置（如 Java 路径）可能晚于本轮的 cfg 快照，避免用旧值启动
                        let cfg: ServiceConfig = shared.lock().unwrap().cfg.clone();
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
                            planned_restart = None;
                            dead_since = None;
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
                                    s.last_exit = Some(ExitInfo { at: Local::now().to_rfc3339(), code: None, uptime_secs: 0, kind: "spawn-failed".into(), diag_file: diag, hint: Some(format!("启动失败：{e}")) });
                                    log_daemon(&data_dir, &format!("{}: {e}", cfg.id));
                                    let _ = reply.send(Err(e));
                                }
                            }
                        }
                    }
                    Some(Ctrl::Stop { force, reply }) => {
                        planned_restart = None;
                        dead_since = None;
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
                        let cfg: ServiceConfig = shared.lock().unwrap().cfg.clone();
                        restart_at = None;
                        planned_restart = None;
                        dead_since = None;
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
                    Some(Ctrl::SetBackup { schedule, reply }) => {
                        shared.lock().unwrap().backup = schedule;
                        let _ = reply.send(Ok(()));
                    }
                    Some(Ctrl::SetTasks { tasks, reply }) => {
                        shared.lock().unwrap().tasks = tasks;
                        let _ = reply.send(Ok(()));
                    }
                    Some(Ctrl::Adopt { pid, reply }) => {
                        if child.is_some() {
                            let _ = reply.send(Err("服务正由 VineNode 运行，无需认领".into()));
                        } else if let Some(old) = adopted_pid {
                            let _ = reply.send(Err(format!("已经认领了 pid {old}，先解除认领或结束它")));
                        } else if !crate::metrics::is_alive(pid) {
                            let _ = reply.send(Err(format!("进程 {pid} 不存在或已经退出")));
                        } else {
                            let created = crate::metrics::creation_time(pid);
                            let started = created.and_then(filetime_to_local).unwrap_or_else(Local::now);
                            let started_s = started.to_rfc3339();
                            // 写 owned.json：以后即使守护再退出，重启后也能自动认出这个进程
                            let mut saved = false;
                            if let Some(o) = Owned::capture(pid, &cfg.name, &started_s) {
                                o.save(&owned::owned_path(&data_dir, &cfg.id));
                                saved = true;
                            }
                            adopted_pid = Some(pid);
                            {
                                let mut s = shared.lock().unwrap();
                                s.pid = Some(pid);
                                s.status = "external".into();
                                s.started_at = Some(started);
                                s.failures = 0;
                                s.last_exit = None;
                                preload_ring(&mut s);
                            }
                            push_line(&shared, 3, &format!("--- 已认领外部进程 pid {pid}，开始监视；它没有输入管道，发命令请用 RCON，退出后由 VineNode 接手 ---"), false);
                            log_daemon(&data_dir, &format!("{}: adopted running pid {pid} at runtime (owned={saved})", cfg.id));
                            audit(&data_dir, &cfg.id, &format!("adopt external pid {pid}"));
                            let _ = reply.send(Ok(()));
                        }
                    }
                    Some(Ctrl::ReleaseAdopt(reply)) => {
                        if let Some(pid) = adopted_pid.take() {
                            owned::remove(&owned::owned_path(&data_dir, &cfg.id));
                            {
                                let mut s = shared.lock().unwrap();
                                s.pid = None;
                                s.started_at = None;
                                s.status = "stopped".into();
                            }
                            push_line(&shared, 3, &format!("--- 已解除认领 pid {pid}（进程继续运行，不再由 VineNode 监视）---"), false);
                            log_daemon(&data_dir, &format!("{}: released adopted pid {pid} (left running)", cfg.id));
                            audit(&data_dir, &cfg.id, &format!("release adopted pid {pid}"));
                            let _ = reply.send(Ok(()));
                        } else {
                            let _ = reply.send(Err("当前没有认领中的进程".into()));
                        }
                    }
                    Some(Ctrl::Shutdown(reply)) => {
                        planned_restart = None;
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
                        if cfg.kind == vinenode_core::ServiceKind::McJava {
                            record_player_event(&shared, &data_dir, &cfg.id, &l.text);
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
                let hint = {
                    let s = shared.lock().unwrap();
                    let len = s.ring.len();
                    let tail: Vec<String> = s.ring.iter().skip(len.saturating_sub(40)).map(|l| l.text.clone()).collect();
                    diagnose(kind, &tail)
                };
                { let mut s = shared.lock().unwrap();
                  s.last_exit = Some(ExitInfo { at: Local::now().to_rfc3339(), code: exit_code, uptime_secs: uptime, kind: kind.into(), diag_file: diag.clone(), hint });
                  s.started_at = None;
                  s.tps = None; s.mspt = None; s.history.clear(); s.players_now = None;
                }
                // seq is bumped by push_line; append the marker through it
                push_line(&shared, 3, &format!("--- process exited: code={exit_code:?}, kind={kind}, uptime={uptime}s ---"), false);
                log_daemon(&data_dir, &format!("{}: exited code={exit_code:?} kind={kind} uptime={uptime}s", cfg.id));
                if kind == "oom" || kind == "crash" {
                    let why = if kind == "oom" { "内存不足（OutOfMemoryError）".to_string() } else { format!("异常退出（exit code {exit_code:?}）") };
                    let hint = shared.lock().unwrap().last_exit.as_ref().and_then(|e| e.hint.clone()).unwrap_or_default();
                    notify_event(&data_dir, &format!("{} 已停止", cfg.name), &format!("{why}，退出前已运行 {uptime} 秒。{}", if hint.is_empty() { String::new() } else { format!("\n{hint}") }));
                }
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
                            notify_event(&data_dir, &format!("{} 已熔断", cfg.name), &format!("连续失败 {} 次（上限 {}），已停止自动重启，请打开 VineNode 查看日志。", s.failures, max_failures));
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
                        let (uptime, auto, policy) = {
                            let mut s = shared.lock().unwrap();
                            let uptime = s.started_at.map(|t| (Local::now() - t).num_seconds().max(0) as u64).unwrap_or(0);
                            s.pid = None;
                            s.started_at = None;
                            s.failures = 0;
                            s.tps = None; s.mspt = None; s.history.clear(); s.players_now = None;
                            s.last_exit = Some(ExitInfo { at: Local::now().to_rfc3339(), code: None, uptime_secs: uptime, kind: "external-exit".into(), diag_file: None, hint: None });
                            (uptime, s.auto_restart, cfg.restart.policy)
                        };
                        push_line(&shared, 3, &format!("--- external process pid {pid} exited, uptime={uptime}s ---"), false);
                        log_daemon(&data_dir, &format!("{}: adopted pid {pid} exited after {uptime}s", cfg.id));
                        notify_event(&data_dir, &format!("{} 已退出", cfg.name), &format!("外部进程 pid {pid} 退出，退出前已运行 {uptime} 秒。"));
                        // 被认领的进程退出后不再是「外部进程」：按自动重启策略接手，从下一次启动起就是正常托管的进程
                        if auto && policy != RestartPolicy::Never && restart_at.is_none() {
                            shared.lock().unwrap().status = "backoff".into();
                            restart_at = Some(Instant::now() + Duration::from_secs(3));
                            log_daemon(&data_dir, &format!("{}: adopted process exited, will relaunch in 3s", cfg.id));
                        } else {
                            shared.lock().unwrap().status = "stopped".into();
                        }
                    }
                }
                // 外部认领的 MC 进程：vined 拿不到它的 stdout，改为跟踪工作目录 logs\latest.log 获取实时输出
                if adopted_pid.is_some() && cfg.kind == vinenode_core::ServiceKind::McJava {
                    use std::io::{Read as _, Seek as _, SeekFrom};
                    let log_path = PathBuf::from(&cfg.workdir).join("logs").join("latest.log");
                    match ext_log.as_mut() {
                        Some((path, off)) => {
                            if let Ok(meta) = std::fs::metadata(&*path) {
                                let len = meta.len();
                                if len < *off {
                                    *off = 0;
                                }
                                if len > *off {
                                    if let Ok(mut f) = std::fs::File::open(&*path) {
                                        if f.seek(SeekFrom::Start(*off)).is_ok() {
                                            let mut buf = Vec::new();
                                            if f.take(len - *off).read_to_end(&mut buf).is_ok() {
                                                let text = String::from_utf8_lossy(&buf);
                                                if let Some(last_nl) = text.rfind('\n') {
                                                    let complete = text[..last_nl].to_string();
                                                    *off += (last_nl + 1) as u64;
                                                    for line in complete.lines() {
                                                        let line = line.trim_end_matches('\r');
                                                        if line.trim().is_empty() {
                                                            continue;
                                                        }
                                                        push_line(&shared, 1, line, true);
                                                        record_player_event(&shared, &data_dir, &cfg.id, line);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        None => {
                            if log_path.is_file() {
                                let off = std::fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
                                ext_log = Some((log_path.clone(), off));
                                push_line(&shared, 3, &format!("--- 已认领外部 MC 进程：终端改为只读跟踪 {} ---", log_path.display()), false);
                            }
                        }
                    }
                } else if adopted_pid.is_none() {
                    ext_log = None;
                }
                let now_inst = Instant::now();
                // 每日定时任务：到点执行，同一任务同一天只触发一次
                {
                    let now_local = Local::now();
                    let hm = now_local.format("%H:%M").to_string();
                    let today = now_local.format("%Y-%m-%d").to_string();
                    let weekday = {
                        use chrono::Datelike;
                        now_local.weekday().number_from_monday() as u8
                    };
                    let due: Vec<crate::tasks::DailyTask> = {
                        let s = shared.lock().unwrap();
                        s.tasks
                            .iter()
                            .filter(|t| {
                                t.enabled
                                    && t.time == hm
                                    && t.last_fired.as_deref() != Some(today.as_str())
                                    && (t.weekdays.is_empty() || t.weekdays.contains(&weekday))
                            })
                            .cloned()
                            .collect()
                    };
                    for t in due {
                        {
                            let mut s = shared.lock().unwrap();
                            if let Some(x) = s.tasks.iter_mut().find(|x| x.id == t.id) {
                                x.last_fired = Some(today.clone());
                            }
                            let snap = s.tasks.clone();
                            drop(s);
                            let _ = crate::tasks::save(&data_dir, &cfg.id, &snap);
                        }
                        match t.kind.as_str() {
                            "backup" => {
                                next_backup = Some(Instant::now());
                                push_line(&shared, 3, &format!("--- 定时任务 {}：开始备份世界 ---", t.time), false);
                                audit(&data_dir, &cfg.id, &format!("daily task backup {} fired", t.time));
                            }
                            "command" => {
                                if child.is_some() {
                                    let _ = write_stdin(&mut stdin, &t.command).await;
                                    push_line(&shared, 3, &format!("> {}  （定时任务 {}）", t.command, t.time), false);
                                    audit(&data_dir, &cfg.id, &format!("daily task command {} fired: {}", t.time, t.command));
                                } else {
                                    push_line(&shared, 3, &format!("--- 定时任务 {}：服务未运行，跳过命令 {} ---", t.time, t.command), false);
                                }
                            }
                            "restart" => {
                                if child.is_some() && restart_at.is_none() && planned_restart.is_none() && !stopping {
                                    if t.backup_before_restart {
                                        push_line(&shared, 3, &format!("--- 定时任务 {}：重启前先备份世界 ---", t.time), false);
                                        let d = data_dir.clone();
                                        let c = cfg.clone();
                                        let res = tokio::task::spawn_blocking(move || config_mod::create_backup_hot(&d, &c))
                                            .await
                                            .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                                        match res {
                                            Ok(v) => {
                                                let _ = config_mod::prune_backups(&data_dir, &cfg.id, sched.keep.max(1));
                                                let stamp = Local::now().to_rfc3339();
                                                config_mod::touch_last_run(&data_dir, &cfg.id, &stamp);
                                                shared.lock().unwrap().backup.last_run_at = Some(stamp);
                                                let file = v["file"].as_str().unwrap_or("").to_string();
                                                let off = match config_mod::sync_offsite(&data_dir, &cfg.id, &file, &sched) {
                                                    Ok(Some(p)) => format!("，异地副本 {p}"),
                                                    Ok(None) => String::new(),
                                                    Err(e) => format!("，异地副本失败：{e}"),
                                                };
                                                let cloud = cloud_note(&data_dir, &cfg.id, &file);
                                                push_line(&shared, 3, &format!("--- 重启前备份完成：{}（{} 字节{off}{cloud}）---", file, v["bytes"]), false);
                                                audit(&data_dir, &cfg.id, &format!("pre-restart backup: {file} hot={}", v["hot"]));
                                            }
                                            Err(e) => {
                                                push_line(&shared, 3, &format!("--- 重启前备份失败：{e}（仍按计划重启）---"), false);
                                                log_daemon(&data_dir, &format!("{}: pre-restart backup failed: {e}", cfg.id));
                                notify_event(&data_dir, &format!("{} 重启前备份失败", cfg.name), &format!("{e}（仍按计划重启）"));
                                            }
                                        }
                                    }
                                    if t.announce_secs > 0 {
                                        let marks = countdown_marks(t.announce_secs);
                                        planned_restart = Some((now_inst + Duration::from_secs(t.announce_secs), marks));
                                        push_line(&shared, 3, &format!("--- 定时任务 {}：将在 {} 秒后重启服务，已开始在游戏内倒计时公告 ---", t.time, t.announce_secs), false);
                                        audit(&data_dir, &cfg.id, &format!("daily task restart {} scheduled in {}s (announce)", t.time, t.announce_secs));
                                    } else {
                                        pending_restart = true;
                                        stopping = true;
                                        stop_deadline = Some(Instant::now() + Duration::from_secs(cfg.control.stop_timeout_secs));
                                        if let Some(stop_line) = cfg.stop_line() {
                                            shared.lock().unwrap().status = "stopping".into();
                                            let _ = write_stdin(&mut stdin, &stop_line).await;
                                        } else if let Some(c) = child.as_mut() {
                                            let _ = c.kill().await;
                                        }
                                        push_line(&shared, 3, &format!("--- 定时任务 {}：定时重启服务 ---", t.time), false);
                                        audit(&data_dir, &cfg.id, &format!("daily task restart {} fired", t.time));
                                    }
                                } else {
                                    push_line(&shared, 3, &format!("--- 定时任务 {}：服务当前未运行，跳过重启 ---", t.time), false);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                // 定时备份到点：在后台线程打包世界，完成后按保留份数清理旧备份
                if let Some(nb) = next_backup {
                    if now_inst >= nb {
                        let d = data_dir.clone();
                        let c = cfg.clone();
                        let res = tokio::task::spawn_blocking(move || config_mod::create_backup_hot(&d, &c))
                            .await
                            .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                        match res {
                            Ok(v) => {
                                let removed = config_mod::prune_backups(&data_dir, &cfg.id, sched.keep.max(1));
                                let stamp = Local::now().to_rfc3339();
                                config_mod::touch_last_run(&data_dir, &cfg.id, &stamp);
                                shared.lock().unwrap().backup.last_run_at = Some(stamp);
                                let extra = if removed.is_empty() { String::new() } else { format!("，清理旧备份 {}", removed.len()) };
                                let file = v["file"].as_str().unwrap_or("").to_string();
                                let off = match config_mod::sync_offsite(&data_dir, &cfg.id, &file, &sched) {
                                    Ok(Some(p)) => format!("，异地副本 {p}"),
                                    Ok(None) => String::new(),
                                    Err(e) => {
                                        log_daemon(&data_dir, &format!("{}: offsite copy failed: {e}", cfg.id));
                                        format!("，异地副本失败：{e}")
                                    }
                                };
                                let cloud = cloud_note(&data_dir, &cfg.id, &file);
                                let flush = if v["hot"].as_bool() == Some(true) {
                                    "，已 RCON 刷盘".to_string()
                                } else if let Some(n) = v["note"].as_str() {
                                    format!("，{n}")
                                } else {
                                    String::new()
                                };
                                let worlds = v["worlds"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("+")).unwrap_or_default();
                                push_line(&shared, 3, &format!("--- 定时备份完成：{}（{} 字节，含 {worlds}{flush}{extra}{off}{cloud}）---", file, v["bytes"]), false);
                                audit(&data_dir, &cfg.id, &format!("scheduled backup: {file} worlds={worlds} hot={} offsite={} cloud={}", v["hot"], !off.is_empty(), !cloud.is_empty()));
                            }
                            Err(e) => {
                                push_line(&shared, 3, &format!("--- 定时备份失败：{e} ---"), false);
                                log_daemon(&data_dir, &format!("{}: scheduled backup failed: {e}", cfg.id));
                                notify_event(&data_dir, &format!("{} 定时备份失败", cfg.name), &format!("{e}"));
                            }
                        }
                        next_backup = Some(Instant::now() + Duration::from_secs(sched.interval_hours.max(1) * 3600));
                    }
                }
                // 带公告的定时重启：到点发公告，倒计时结束执行重启
                if let Some((at, marks)) = planned_restart.as_mut() {
                    let remaining = at.saturating_duration_since(now_inst).as_secs();
                    let mut due_marks: Vec<u64> = Vec::new();
                    marks.retain(|m| {
                        if remaining <= *m {
                            due_marks.push(*m);
                            false
                        } else {
                            true
                        }
                    });
                    if child.is_none() {
                        planned_restart = None;
                        push_line(&shared, 3, "--- 服务已停止，取消待执行的定时重启 ---", false);
                    } else {
                        for m in due_marks {
                            let msg = if m >= 60 && m % 60 == 0 {
                                format!("服务器将在 {} 分钟后重启（定时维护）", m / 60)
                            } else {
                                format!("服务器将在 {m} 秒后重启（定时维护）")
                            };
                            if stdin.is_some() {
                                let _ = write_stdin(&mut stdin, &format!("say {msg}")).await;
                                push_line(&shared, 3, &format!("> say {msg}"), false);
                            }
                        }
                        if now_inst >= *at {
                            planned_restart = None;
                            pending_restart = true;
                            stopping = true;
                            stop_deadline = Some(now_inst + Duration::from_secs(cfg.control.stop_timeout_secs));
                            if let Some(stop_line) = cfg.stop_line() {
                                shared.lock().unwrap().status = "stopping".into();
                                let _ = write_stdin(&mut stdin, &stop_line).await;
                            } else if let Some(c) = child.as_mut() {
                                let _ = c.kill().await;
                            }
                            push_line(&shared, 3, "--- 定时重启：倒计时结束，开始重启服务 ---", false);
                            audit(&data_dir, &cfg.id, "scheduled restart: countdown finished");
                        }
                    }
                }
                // 趋势采样：每 10 秒记一个内存 / TPS 点，保留最近 1 小时（360 点）
                {
                    let due = last_hist.map(|t| now_inst.duration_since(t) >= Duration::from_secs(10)).unwrap_or(true);
                    if due {
                        let (pid_opt, status) = {
                            let s = shared.lock().unwrap();
                            (s.pid, s.status.clone())
                        };
                        if status != "stopped" && status != "crashed" && pid_opt.is_some() {
                            last_hist = Some(now_inst);
                            let mem = pid_opt.and_then(crate::metrics::rss_bytes);
                            let mut s = shared.lock().unwrap();
                            let tps1 = s.tps.map(|t| t.0);
                            let players = s.players_now;
                            let mspt = s.mspt;
                            s.history.push(HistoryPoint { ts: Local::now().timestamp(), mem_bytes: mem, tps: tps1, players, mspt });
                            if s.history.len() > 360 {
                                let excess = s.history.len() - 360;
                                s.history.drain(0..excess);
                            }
                        }
                    }
                }
                // TPS 采样：MC 服务运行中且开了 RCON 时，每 60 秒发一次 `tps`（Paper/Spigot 命令）
                if cfg.kind == vinenode_core::ServiceKind::McJava {
                    let (can, rcon) = {
                        let s = shared.lock().unwrap();
                        let can = (s.status == "running" || s.status == "external") && s.pid.is_some();
                        (can, config_mod::rcon_settings(&s.cfg))
                    };
                    if can {
                        let due = last_tps_probe.map(|t| now_inst.duration_since(t) >= Duration::from_secs(60)).unwrap_or(true);
                        if due {
                            last_tps_probe = Some(now_inst);
                            if let Some((port, pw)) = rcon {
                                // 顺手用 RCON `list` 拿在线人数（"There are 3 of a max of 20 players online: ..."）
                                let pw2 = pw.clone();
                                if let Ok(list_text) = tokio::task::spawn_blocking(move || crate::rcon::exec(port, &pw2, "list")).await.unwrap_or_else(|e| Err(format!("task failed: {e}"))) {
                                    if let Some(n) = parse_list_count(&list_text) {
                                        shared.lock().unwrap().players_now = Some(n);
                                    }
                                }
                                let pw3 = pw.clone();
                                let res = tokio::task::spawn_blocking(move || crate::rcon::exec(port, &pw, "tps"))
                                    .await
                                    .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                                if let Ok(text) = res {
                                    if let Some(t) = parse_tps(&text) {
                                        shared.lock().unwrap().tps = Some(t);
                                        if t.0 < 12.0 {
                                            low_tps_streak += 1;
                                            if low_tps_streak == 3 {
                                                push_line(
                                                    &shared,
                                                    3,
                                                    &format!("--- 服务器主线程卡顿：最近 1 分钟 TPS 只有 {:.1}（连续 3 次采样低于 12），留意实体/红石/插件 ---", t.0),
                                                    false,
                                                );
                                                log_daemon(&data_dir, &format!("{}: low tps 1m={:.1} for 3 samples", cfg.id, t.0));
                                                audit(&data_dir, &cfg.id, &format!("low tps warning: 1m={:.1} 5m={:.1} 15m={:.1}", t.0, t.1, t.2));
                                                notify_event(&data_dir, &format!("{} 主线程卡顿", cfg.name), &format!("最近 1 分钟 TPS 只有 {:.1}（连续 3 次采样低于 12），留意实体 / 红石 / 插件。", t.0));
                                            }
                                        } else {
                                            low_tps_streak = 0;
                                        }
                                    }
                                }
                                // MSPT：Paper 系支持 `mspt` 命令，平均单 tick 耗时超过 50ms 说明已经在掉 TPS 的边缘
                                let mres = tokio::task::spawn_blocking(move || crate::rcon::exec(port, &pw3, "mspt"))
                                    .await
                                    .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                                if let Ok(mtext) = mres {
                                    if let Some(m) = parse_mspt(&mtext) {
                                        shared.lock().unwrap().mspt = Some(m);
                                        if m > 50.0 {
                                            high_mspt_streak += 1;
                                            if high_mspt_streak == 3 {
                                                push_line(
                                                    &shared,
                                                    3,
                                                    &format!("--- 服务器主线程负载偏高：平均 MSPT {:.1} ms（连续 3 次采样超过 50 ms），留意实体/红石/区块加载 ---", m),
                                                    false,
                                                );
                                                log_daemon(&data_dir, &format!("{}: high mspt {:.1}ms for 3 samples", cfg.id, m));
                                                audit(&data_dir, &cfg.id, &format!("high mspt warning: avg={:.1}ms", m));
                                                notify_event(&data_dir, &format!("{} 主线程负载偏高", cfg.name), &format!("平均 MSPT {:.1} ms（连续 3 次采样超过 50 ms），留意实体 / 红石 / 区块加载。", m));
                                            }
                                        } else {
                                            high_mspt_streak = 0;
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        last_tps_probe = None;
                        low_tps_streak = 0;
                        high_mspt_streak = 0;
                        {
                            let mut s = shared.lock().unwrap();
                            if s.tps.is_some() { s.tps = None; }
                            if s.mspt.is_some() { s.mspt = None; }
                        }
                    }
                }
                // 卡死检测：运行中端口连续 hang_secs 秒不可达 → 结束进程，由退出分支按重启策略接手
                if let Some(port) = cfg.health.port {
                    let status = { shared.lock().unwrap().status.clone() };
                    let active = cfg.health.hang_secs > 0
                        && status == "running"
                        && start_deadline.is_none()
                        && !stopping
                        && restart_at.is_none()
                        && child.is_some();
                    if active {
                        let probe_due = last_probe.map(|t| now_inst.duration_since(t) >= Duration::from_secs(10)).unwrap_or(true);
                        if probe_due {
                            last_probe = Some(now_inst);
                            if port_open(port).await {
                                dead_since = None;
                            } else {
                                let since = *dead_since.get_or_insert(now_inst);
                                let dead_for = now_inst.duration_since(since).as_secs();
                                if dead_for >= cfg.health.hang_secs {
                                    dead_since = None;
                                    push_line(&shared, 3, &format!("--- 服务疑似卡死：端口 {port} 已连续 {dead_for} 秒无法连接，结束进程并按重启策略处理 ---"), false);
                                    log_daemon(&data_dir, &format!("{}: unresponsive on port {port} for {dead_for}s, treating as hung", cfg.id));
                                    audit(&data_dir, &cfg.id, &format!("hang detected: port {port} unreachable {dead_for}s, terminating"));
                                    notify_event(&data_dir, &format!("{} 疑似卡死", cfg.name), &format!("端口 {port} 已连续 {dead_for} 秒无法连接，已结束进程并按重启策略处理。"));
                                    if let Some(c) = child.as_mut() {
                                        let _ = c.kill().await;
                                    }
                                }
                            }
                        }
                    } else {
                        last_probe = None;
                        dead_since = None;
                    }
                }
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
                                s.last_exit = Some(ExitInfo { at: Local::now().to_rfc3339(), code: None, uptime_secs: 0, kind: "spawn-failed".into(), diag_file: diag, hint: Some(format!("启动失败：{e}")) });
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
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_join_leave_lines() {
        assert_eq!(parse_player_event("[13:05:22] [Server thread/INFO]: Steve joined the game"), Some(("join", "Steve".to_string())));
        assert_eq!(parse_player_event("[13:06:01] [Server thread/INFO]: Steve left the game"), Some(("leave", "Steve".to_string())));
        assert_eq!(parse_player_event("[13:05:22] [Server thread/INFO]: Alex_99 joined the game"), Some(("join", "Alex_99".to_string())));
        assert_eq!(parse_player_event("[13:05:22] [Server thread/INFO]: [Not Secure] Steve joined the game"), Some(("join", "Steve".to_string())));
        assert_eq!(parse_player_event("[13:05:22] [Server thread/INFO]: Steve lost connection: Disconnected"), None);
        assert_eq!(parse_player_event("joined the game"), None);
    }

    #[test]
    fn mspt_formats() {
        assert_eq!(parse_mspt("Server tick times (avg/min): 3.12/0.85 ms"), Some(3.12));
        assert_eq!(parse_mspt("Average MSPT: 6.0"), Some(6.0));
        assert_eq!(parse_mspt("§aServer tick times (avg/min): §e20.5§f/§a1.2 §fms"), Some(20.5));
        assert_eq!(parse_mspt("Unknown or incomplete command"), None);
    }
}