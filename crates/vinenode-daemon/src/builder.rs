//! "From scratch" install jobs for the new-service wizard:
//! Mock-free, blocking work (HTTP downloads, archive extraction, process calls)
//! is executed on `spawn_blocking`, while progress is published through `JobState`.

use crate::daemon::Daemon;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vinenode_core::{
    Autostart, Control, Health, Launch, Restart, RestartPolicy, ServiceConfig, ServiceKind, TerminalMode,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub type JobRef = Arc<Mutex<JobState>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobState {
    pub active: bool,
    pub job_id: u64,
    pub kind: String,
    pub title: String,
    /// idle | running | done | error
    pub state: String,
    pub step: String,
    pub percent: u32,
    pub message: String,
    pub log: Vec<String>,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub service_id: Option<String>,
}

impl Default for JobState {
    fn default() -> Self {
        Self {
            active: false,
            job_id: 0,
            kind: String::new(),
            title: String::new(),
            state: "idle".into(),
            step: String::new(),
            percent: 0,
            message: String::new(),
            log: Vec::new(),
            result: None,
            error: None,
            started_at: None,
            finished_at: None,
            service_id: None,
        }
    }
}

fn now_rfc3339() -> String {
    chrono::Local::now().to_rfc3339()
}

pub fn new_job() -> JobRef {
    Arc::new(Mutex::new(JobState::default()))
}

pub fn status(job: &JobRef) -> Value {
    serde_json::to_value(&*job.lock().unwrap()).unwrap_or(Value::Null)
}

fn log(job: &JobRef, line: &str) {
    if let Ok(mut j) = job.lock() {
        for l in line.lines() {
            j.log.push(l.to_string());
        }
        if j.log.len() > 500 {
            let drop = j.log.len() - 500;
            j.log.drain(0..drop);
        }
    }
}

fn step(job: &JobRef, name: &str, percent: u32, message: &str) {
    if let Ok(mut j) = job.lock() {
        j.step = name.to_string();
        j.percent = percent.min(100);
        j.message = message.to_string();
    }
}

fn set_progress(job: &JobRef, percent: u32, message: &str) {
    if let Ok(mut j) = job.lock() {
        j.percent = percent.min(100);
        j.message = message.to_string();
    }
}

/// Reserve the job slot. Returns Err if another job is still running or the spec is unknown.
pub fn try_begin(daemon: &Arc<Daemon>, spec: &Value) -> Result<(), String> {
    let mut j = daemon.job.lock().unwrap();
    if j.active {
        return Err("已有安装任务正在运行，请等它结束".into());
    }
    let kind = spec["kind"].as_str().unwrap_or("").to_string();
    // Fail fast on bad input instead of spawning a job that immediately errors.
    preflight(daemon, &kind, spec)?;
    let title = match kind.as_str() {
        "mc" => format!("安装 Minecraft 服务器（{}）", spec["mc_version"].as_str().unwrap_or("?")),
        "java" => format!("下载 Java {} 运行时", spec["major"].as_u64().unwrap_or(21)),
        "vinechat" => "登记 VineChat 服务".to_string(),
        "filebridge" => "登记 FileBridge 服务".to_string(),
        "custom" => "登记自定义服务".to_string(),
        _ => return Err(format!("未知的安装类型：{kind}")),
    };
    *j = JobState {
        active: true,
        job_id: j.job_id + 1,
        kind: kind.clone(),
        title,
        state: "running".into(),
        step: "准备中".into(),
        percent: 0,
        message: String::new(),
        log: Vec::new(),
        result: None,
        error: None,
        started_at: Some(now_rfc3339()),
        finished_at: None,
        service_id: spec["id"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string()),
    };
    Ok(())
}

pub fn spawn_job(daemon: Arc<Daemon>, spec: Value) {
    let job = daemon.job.clone();
    tokio::task::spawn_blocking(move || {
        let res = run_job(&daemon, &job, &spec);
        let mut j = job.lock().unwrap();
        j.active = false;
        j.finished_at = Some(now_rfc3339());
        match res {
            Ok(v) => {
                j.state = "done".into();
                j.percent = 100;
                j.step = "完成".into();
                j.message = "完成".into();
                j.result = Some(v);
                j.log.push("=== 任务完成 ===".into());
            }
            Err(e) => {
                j.state = "error".into();
                j.error = Some(e.clone());
                j.message = e.clone();
                j.log.push(format!("=== 失败：{e} ==="));
            }
        }
    });
}

/// Cheap synchronous checks so obvious mistakes come back as an immediate error response.
fn preflight(daemon: &Arc<Daemon>, kind: &str, spec: &Value) -> Result<(), String> {
    match kind {
        "mc" => {
            let id = parse_id(spec)?;
            if daemon.has_service(&id) {
                return Err(format!("服务 '{id}' 已存在，请换一个标识"));
            }
            let dir = parse_dir(spec)?;
            if spec["mc_version"].as_str().unwrap_or("").trim().is_empty() {
                return Err("请选择 Minecraft 版本".into());
            }
            let loader = spec["loader"].as_str().unwrap_or("vanilla");
            if !matches!(loader, "vanilla" | "paper" | "fabric" | "arclight") {
                return Err(format!("不支持的加载器：{loader}"));
            }
            let port = spec["port"].as_u64().or_else(|| spec["port"].as_str().and_then(|s| s.parse().ok())).unwrap_or(25565);
            if port == 0 || port > 65535 {
                return Err("端口需在 1–65535 之间".into());
            }
            check_mem(&parse_mem(spec, "xms", "1G"), &parse_mem(spec, "xmx", "2G"))?;
            if !spec["accept_eula"].as_bool().unwrap_or(false) {
                return Err("需要勾选同意 Minecraft EULA 才能继续".into());
            }
            if dir.exists() && std::fs::read_dir(&dir).map(|mut d| d.next().is_some()).unwrap_or(false) {
                return Err(format!("目录已存在且不为空：{}\n为避免覆盖旧存档，请换一个新目录。", dir.display()));
            }
            Ok(())
        }
        "java" => {
            let major = spec["major"].as_u64().unwrap_or(21);
            if !(8..=30).contains(&major) {
                return Err(format!("不支持的 Java 版本：{major}"));
            }
            Ok(())
        }
        "vinechat" | "filebridge" => {
            let id = parse_id(spec)?;
            if daemon.has_service(&id) {
                return Err(format!("服务 '{id}' 已存在，请换一个标识"));
            }
            let dir = parse_dir(spec)?;
            if kind == "vinechat" && !dir.join("bin").join("vinechat-server.exe").is_file() {
                return Err(format!("这里没有 VineChat 服务端：{}\n请填写包含 bin\\vinechat-server.exe 的目录。", dir.display()));
            }
            if kind == "filebridge" && !dir.join("server.js").is_file() {
                return Err(format!("这里没有 FileBridge：{} 不存在", dir.join("server.js").display()));
            }
            if let Some(p) = spec["port"].as_u64() {
                if p > 65535 {
                    return Err("端口超出范围".into());
                }
            }
            Ok(())
        }
        "custom" => {
            let id = parse_id(spec)?;
            if daemon.has_service(&id) {
                return Err(format!("服务 '{id}' 已存在，请换一个标识"));
            }
            let _ = parse_dir(spec)?;
            if spec["program"].as_str().unwrap_or("").trim().is_empty() {
                return Err("请填写要运行的程序（完整路径，或位于工作目录内的相对路径）".into());
            }
            if let Some(p) = spec["port"].as_u64() {
                if p > 65535 {
                    return Err("端口超出范围".into());
                }
            }
            Ok(())
        }
        _ => Err(format!("未知的安装类型：{kind}")),
    }
}

fn run_job(daemon: &Arc<Daemon>, job: &JobRef, spec: &Value) -> Result<Value, String> {
    match spec["kind"].as_str().unwrap_or("") {
        "mc" => install_mc(daemon, job, spec),
        "java" => install_java(daemon, job, spec),
        "vinechat" => install_vinechat(daemon, job, spec),
        "filebridge" => install_filebridge(daemon, job, spec),
        "custom" => install_custom(daemon, job, spec),
        other => Err(format!("未知的安装类型：{other}")),
    }
}

// ---------- HTTP helpers ----------

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(12))
        .timeout(Duration::from_secs(25))
        .user_agent("VineNode/0.2")
        .build()
}

fn download_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent("VineNode/0.2")
        .build()
}

fn http_err(url: &str, e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("{url} 返回 HTTP {code}"),
        other => format!("请求 {url} 失败：{other}"),
    }
}

fn get_json(agent: &ureq::Agent, url: &str) -> Result<Value, String> {
    let r = agent.get(url).call().map_err(|e| http_err(url, e))?;
    r.into_json::<Value>().map_err(|e| format!("解析 {url} 响应失败：{e}"))
}

fn cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("cache")
}

fn cached_json_fresh(path: &Path, ttl: Duration) -> Option<Value> {
    let md = std::fs::metadata(path).ok()?;
    let age = md.modified().ok()?.elapsed().ok()?;
    if age > ttl {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_cache(path: &Path, v: &Value) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, serde_json::to_string(v).unwrap_or_default());
}

fn fetch_manifest(data_dir: &Path, max_age: Duration) -> Result<Value, String> {
    let path = cache_dir(data_dir).join("version_manifest_v2.json");
    if let Some(v) = cached_json_fresh(&path, max_age) {
        return Ok(v);
    }
    let agent = http_agent();
    match get_json(&agent, "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json") {
        Ok(v) => {
            write_cache(&path, &v);
            Ok(v)
        }
        Err(e) => std::fs::read_to_string(&path)
            .ok()
            .and_then(|r| serde_json::from_str(&r).ok())
            .ok_or(e),
    }
}

fn manifest_entry(data_dir: &Path, mc_version: &str) -> Result<Value, String> {
    let m = fetch_manifest(data_dir, Duration::from_secs(600))?;
    m["versions"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|v| v["id"].as_str() == Some(mc_version))
                .map(|v| json!({"id": v["id"], "type": v["type"], "url": v["url"]}))
        })
        .ok_or_else(|| format!("Mojang 版本清单里没有 {mc_version}"))
}

// ---------- Downloads ----------

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn download(job: &JobRef, url: &str, dest: &Path, label: &str, p0: u32, p1: u32, expect: Option<(&str, &str)>) -> Result<u64, String> {
    download_inner(job, url, dest, label, p0, p1, expect, None)
}

/// Try each URL in order; a source that stays below `MIN_DOWNLOAD_BPS` for the first few seconds is abandoned
/// and the next one (e.g. a GitHub proxy) is used instead.
fn download_candidates(job: &JobRef, urls: &[String], dest: &Path, label: &str, p0: u32, p1: u32, expect: Option<(&str, &str)>) -> Result<u64, String> {
    let mut last = String::new();
    for u in urls {
        match download_inner(job, u, dest, label, p0, p1, expect, if urls.len() > 1 { Some(MIN_DOWNLOAD_BPS) } else { None }) {
            Ok(n) => return Ok(n),
            Err(e) => {
                let _ = std::fs::remove_file(dest);
                log(job, &format!("下载源失败，换下一个：{e}"));
                last = e;
            }
        }
    }
    Err(last)
}

const MIN_DOWNLOAD_BPS: f64 = 25.0 * 1024.0;

/// GitHub release assets are often nearly unreachable from mainland China; try the origin first, then public proxies.
fn github_urls(url: &str) -> Vec<String> {
    vec![
        url.to_string(),
        format!("https://gh-proxy.com/{url}"),
        format!("https://ghproxy.net/{url}"),
    ]
}

fn download_inner(job: &JobRef, url: &str, dest: &Path, label: &str, p0: u32, p1: u32, expect: Option<(&str, &str)>, min_bps: Option<f64>) -> Result<u64, String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
    }
    log(job, &format!("下载 {label}：{url}"));
    let agent = download_agent();
    let resp = agent.get(url).call().map_err(|e| http_err(url, e))?;
    let total: Option<u64> = resp.header("Content-Length").and_then(|s| s.trim().parse().ok());
    let mut reader = resp.into_reader();
    let mut file = std::fs::File::create(dest).map_err(|e| format!("创建 {} 失败：{e}", dest.display()))?;
    let mut h1 = Sha1::new();
    let mut h2 = Sha256::new();
    let mut buf = vec![0u8; 128 * 1024];
    let mut done = 0u64;
    let mut last = Instant::now();
    let started = Instant::now();
    let mut slow_ticks = 0u32;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("下载 {label} 中断：{e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| format!("写入 {} 失败：{e}", dest.display()))?;
        h1.update(&buf[..n]);
        h2.update(&buf[..n]);
        done += n as u64;
        if let Some(min) = min_bps {
            // judged over 1-second windows so a single fast burst doesn't mask a stalled transfer
            if started.elapsed() >= Duration::from_secs(5) {
                let rate = done as f64 / started.elapsed().as_secs_f64();
                if rate < min {
                    slow_ticks += 1;
                    if slow_ticks >= 3 {
                        let _ = file.flush();
                        drop(file);
                        let _ = std::fs::remove_file(dest);
                        return Err(format!("下载速度过慢（{:.0} KB/s）：{url}", rate / 1024.0));
                    }
                } else {
                    slow_ticks = 0;
                }
            }
        }
        if last.elapsed() >= Duration::from_millis(180) {
            let frac = total.map(|t| (done as f64 / t as f64).clamp(0.0, 1.0)).unwrap_or(0.0);
            let msg = match total {
                Some(t) => format!("下载 {label}  {:.1} / {:.1} MB", done as f64 / 1048576.0, t as f64 / 1048576.0),
                None => format!("下载 {label}  {:.1} MB", done as f64 / 1048576.0),
            };
            set_progress(job, p0 + ((p1 - p0) as f64 * frac) as u32, &msg);
            last = Instant::now();
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    if let Some((algo, want)) = expect {
        if !want.trim().is_empty() {
            let got = if algo == "sha1" { hex(&h1.finalize()) } else { hex(&h2.finalize()) };
            if !got.eq_ignore_ascii_case(want.trim()) {
                let _ = std::fs::remove_file(dest);
                return Err(format!("{label} 校验失败（{algo} 不匹配，下载可能不完整）"));
            }
        }
    }
    set_progress(job, p1, &format!("{label} 下载完成（{:.1} MB）", done as f64 / 1048576.0));
    log(job, &format!("✓ {label} -> {}", dest.display()));
    Ok(done)
}

/// Run a helper program (e.g. Fabric installer) with output collected into the job log.
fn run_logged(job: &JobRef, program: &Path, args: &[String], cwd: &Path, label: &str) -> Result<(), String> {
    let logfile = std::env::temp_dir().join(format!("vinenode-{}-{}.log", std::process::id(), chrono::Local::now().format("%H%M%S")));
    let f = std::fs::File::create(&logfile).map_err(|e| e.to_string())?;
    let f2 = f.try_clone().map_err(|e| e.to_string())?;
    let status = std::process::Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdout(std::process::Stdio::from(f))
        .stderr(std::process::Stdio::from(f2))
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("启动 {label} 失败：{e}"))?;
    let text = std::fs::read(&logfile).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
    let _ = std::fs::remove_file(&logfile);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        log(job, &format!("  [{label}] {line}"));
    }
    if status.success() {
        Ok(())
    } else {
        Err(format!("{label} 执行失败（退出码 {:?}），详见日志", status.code()))
    }
}

// ---------- Environment probe ----------

#[derive(Debug, Clone, Serialize)]
pub struct JavaInfo {
    pub path: String,
    pub version: String,
    pub major: u32,
}

fn java_info(path: &Path) -> Option<JavaInfo> {
    let out = std::process::Command::new(path)
        .arg("-version")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let line = text.lines().find(|l| l.to_ascii_lowercase().contains("version"))?;
    let quoted = line.split('"').nth(1)?;
    let major = if let Some(rest) = quoted.strip_prefix("1.") {
        rest.split('.').next()?.parse().ok()?
    } else {
        quoted.split(['.', '-', '+']).next()?.parse().ok()?
    };
    Some(JavaInfo { path: path.display().to_string(), version: quoted.to_string(), major })
}

fn where_exe(name: &str) -> Vec<PathBuf> {
    let out = std::process::Command::new("where")
        .arg(name)
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(|l| PathBuf::from(l.trim()))
            .filter(|p| p.is_file())
            .collect(),
        Err(_) => Vec::new(),
    }
}

pub fn java_root(data_dir: &Path) -> PathBuf {
    data_dir
        .parent()
        .map(|p| p.join("java"))
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("java"))
}

pub fn probe_javas(data_dir: &Path) -> Vec<JavaInfo> {
    let mut cands: Vec<PathBuf> = Vec::new();
    let real = |p: PathBuf| {
        let s = p.display().to_string().to_ascii_lowercase();
        !s.contains("doubaowork") && !s.contains("sandbox_runtime") && !s.contains("workbuddy")
    };
    cands.extend(where_exe("java.exe").into_iter().filter(|p| real(p.clone())));
    cands.extend(where_exe("java").into_iter().filter(|p| real(p.clone())));
    cands.push(PathBuf::from(r"C:\VineTurtleStudio\MinecraftServer\java\bin\java.exe"));
    let root = java_root(data_dir);
    if let Ok(rd) = std::fs::read_dir(&root) {
        for e in rd.flatten() {
            for sub in ["bin/java.exe", "java.exe"] {
                let p = e.path().join(sub);
                if p.is_file() {
                    cands.push(p);
                }
            }
        }
    }
    for base in [r"C:\Program Files\Java", r"C:\Program Files\Eclipse Adoptium", r"C:\Program Files\Microsoft", r"C:\Program Files\Zulu"] {
        if let Ok(rd) = std::fs::read_dir(base) {
            for e in rd.flatten() {
                let p = e.path().join("bin").join("java.exe");
                if p.is_file() {
                    cands.push(p);
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<JavaInfo> = Vec::new();
    for p in cands {
        let key = p.display().to_string().to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        if let Some(info) = java_info(&p) {
            // skip duplicates that resolve to the same real executable + version
            if out.iter().any(|x| x.path.eq_ignore_ascii_case(&info.path)) {
                continue;
            }
            out.push(info);
        }
    }
    out.sort_by(|a, b| b.major.cmp(&a.major));
    out
}

fn resolve_java(data_dir: &Path, wanted: &str) -> Result<(PathBuf, JavaInfo), String> {
    let w = wanted.trim();
    if !w.is_empty() {
        let mut p = PathBuf::from(w);
        if !p.is_absolute() {
            p = std::env::current_dir().unwrap_or_default().join(&p);
        }
        if !p.is_file() && p.extension().is_none() {
            let with_exe = p.with_extension("exe");
            if with_exe.is_file() {
                p = with_exe;
            }
        }
        if !p.is_file() {
            return Err(format!("指定的 Java 不存在：{w}"));
        }
        let info = java_info(&p).ok_or_else(|| format!("无法运行 Java：{}", p.display()))?;
        return Ok((p, info));
    }
    probe_javas(data_dir)
        .into_iter()
        .next()
        .map(|i| (PathBuf::from(&i.path), i))
        .ok_or_else(|| "本机没有找到可用的 Java，请先在向导里下载 Java 运行时".to_string())
}

fn probe_node() -> Option<Value> {
    // 优先固定位置里的 Node，`where` 可能解析到别的软件自带的 node
    let mut cands: Vec<PathBuf> = Vec::new();
    cands.push(PathBuf::from(r"C:\Env\nodejs\node-v24.22.2\node.exe"));
    if let Ok(rd) = std::fs::read_dir(r"C:\Env\nodejs") {
        for e in rd.flatten() {
            let p = e.path().join("node.exe");
            if p.is_file() {
                cands.push(p);
            }
        }
    }
    for p in where_exe("node.exe") {
        let s = p.display().to_string().to_ascii_lowercase();
        if s.contains("doubaowork") || s.contains("sandbox_runtime") || s.contains("workbuddy") {
            continue;
        }
        cands.push(p);
    }
    for p in cands {
        if !p.is_file() {
            continue;
        }
        if let Ok(o) = std::process::Command::new(&p).arg("-v").creation_flags(CREATE_NO_WINDOW).output() {
            if o.status.success() {
                let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
                return Some(json!({"path": p.display().to_string(), "version": v}));
            }
        }
    }
    None
}

pub fn env_probe(data_dir: &Path) -> Value {
    let java = probe_javas(data_dir);
    let node = probe_node();
    let vinechat = PathBuf::from(r"C:\VineTurtleStudio\VineChat");
    let filebridge = PathBuf::from(r"C:\VineTurtleStudio\FileBridge");
    json!({
        "java": java,
        "node": node,
        "java_root": java_root(data_dir).display().to_string(),
        "dirs": {
            "mc_root": r"C:\VineTurtleStudio\MinecraftServers",
            "vinechat": {"path": vinechat.display().to_string(), "exists": vinechat.join("bin").join("vinechat-server.exe").is_file()},
            "filebridge": {"path": filebridge.display().to_string(), "exists": filebridge.join("server.js").is_file()},
        },
    })
}

// ---------- Minecraft versions & loaders ----------

pub fn mc_versions(data_dir: &Path) -> Result<Value, String> {
    let m = fetch_manifest(data_dir, Duration::from_secs(600))?;
    let versions: Vec<Value> = m["versions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|v| json!({"id": v["id"], "type": v["type"], "releaseTime": v["releaseTime"]}))
        .collect();
    Ok(json!({"latest": m["latest"], "versions": versions}))
}

fn arclight_releases(data_dir: &Path) -> Result<Vec<Value>, String> {
    let path = cache_dir(data_dir).join("arclight-releases.json");
    if let Some(v) = cached_json_fresh(&path, Duration::from_secs(3600)) {
        if let Some(arr) = v.as_array() {
            return Ok(arr.clone());
        }
    }
    let agent = http_agent();
    let r = agent
        .get("https://api.github.com/repos/IzzelAliz/Arclight/releases?per_page=50")
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| http_err("GitHub Arclight releases", e))?;
    let v: Value = r.into_json().map_err(|e| format!("解析 GitHub 响应失败：{e}"))?;
    let arr = v.as_array().cloned().ok_or("GitHub 返回格式异常")?;
    write_cache(&path, &Value::Array(arr.clone()));
    Ok(arr)
}

pub(crate) fn arclight_asset(data_dir: &Path, mc_version: &str) -> Result<Option<Value>, String> {
    let rels = arclight_releases(data_dir)?;
    for variant in ["neoforge", "forge", "fabric"] {
        let prefix = format!("arclight-{variant}-{mc_version}-");
        for rel in &rels {
            if let Some(assets) = rel["assets"].as_array() {
                for a in assets {
                    if let Some(name) = a["name"].as_str() {
                        if name.starts_with(&prefix) && name.ends_with(".jar") {
                            return Ok(Some(json!({
                                "name": name,
                                "url": a["browser_download_url"],
                                "size": a["size"],
                                "variant": variant,
                            })));
                        }
                    }
                }
            }
        }
    }
    Ok(None)
}

pub fn mc_loaders(data_dir: &Path, mc_version: &str) -> Result<Value, String> {
    let mv = mc_version.trim();
    if mv.is_empty() {
        return Err("mc_version 不能为空".into());
    }
    let agent = http_agent();
    let mut loaders: Vec<Value> = Vec::new();

    // Vanilla
    let vanilla_ok = manifest_entry(data_dir, mv).is_ok();
    loaders.push(json!({
        "id": "vanilla", "label": "原版 Vanilla", "available": vanilla_ok,
        "note": "Mojang 官方服务端，最稳定，不支持插件和模组",
        "detail": if vanilla_ok { String::new() } else { "版本清单中没有该版本".into() },
    }));

    // Paper
    let (paper_ok, paper_detail) = match get_json(&agent, "https://fill.papermc.io/v3/projects/paper/versions") {
        Ok(v) => {
            let found = match &v["versions"] {
                // {"versions": [{"version": {"id": "1.21.4", ...}}, ...]}
                Value::Array(arr) => arr.iter().any(|x| x["version"]["id"].as_str() == Some(mv) || x["id"].as_str() == Some(mv)),
                // {"versions": {"1.21": ["1.21.4", ...], ...}}
                Value::Object(map) => map.values().any(|list| list.as_array().map(|a| a.iter().any(|x| x.as_str() == Some(mv))).unwrap_or(false)),
                _ => false,
            };
            (found, if found { String::new() } else { "Paper 没有该版本的构建".into() })
        }
        Err(e) => (false, format!("Paper API 不可用：{e}")),
    };
    loaders.push(json!({
        "id": "paper", "label": "Paper", "available": paper_ok,
        "note": "插件服（Bukkit/Spigot 插件），性能优化好",
        "detail": paper_detail,
    }));

    // Fabric
    let (fabric_ok, fabric_detail) = match get_json(&agent, "https://meta.fabricmc.net/v2/versions/game") {
        Ok(v) => {
            let found = v.as_array().map(|a| a.iter().any(|g| g["version"].as_str() == Some(mv))).unwrap_or(false);
            (found, if found { String::new() } else { "Fabric 暂不支持该版本".into() })
        }
        Err(e) => (false, format!("Fabric Meta 不可用：{e}")),
    };
    loaders.push(json!({
        "id": "fabric", "label": "Fabric", "available": fabric_ok,
        "note": "轻量模组服（Fabric 模组）",
        "detail": fabric_detail,
    }));

    // Arclight (NeoForge/Forge + plugins)
    let (arc_ok, arc_detail) = match arclight_asset(data_dir, mv) {
        Ok(Some(a)) => (true, a["name"].as_str().unwrap_or("").to_string()),
        Ok(None) => (false, "GitHub 上没有该版本的 Arclight 构建".into()),
        Err(e) => (false, e),
    };
    loaders.push(json!({
        "id": "arclight", "label": "Arclight（NeoForge）", "available": arc_ok,
        "note": "模组 + 插件混合服；首次启动会自动下载 NeoForge 运行库，耗时较长",
        "detail": arc_detail,
    }));

    Ok(json!({"mc_version": mv, "loaders": loaders}))
}

fn min_java_for_mc(v: &str) -> u32 {
    if !v.starts_with("1.") {
        // 26.x 及以后的新版本号体系
        return 25;
    }
    let parts: Vec<&str> = v.trim_start_matches("1.").split('.').collect();
    let minor: u32 = parts.first().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch: u32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    if minor >= 21 || (minor == 20 && patch >= 5) {
        21
    } else if minor >= 18 {
        17
    } else if minor == 17 {
        16
    } else {
        8
    }
}

// ---------- Install helpers ----------

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    let len = id.chars().count();
    (2..=24).contains(&len) && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn parse_id(spec: &Value) -> Result<String, String> {
    let id = spec["id"].as_str().unwrap_or("").trim().to_string();
    if !valid_id(&id) {
        return Err("服务标识只能用小写字母、数字、- 和 _，2–24 个字符，且以字母或数字开头".into());
    }
    Ok(id)
}

fn parse_name(spec: &Value, id: &str) -> String {
    let n = spec["name"].as_str().unwrap_or("").trim();
    if n.is_empty() {
        id.to_string()
    } else {
        n.chars().take(40).collect()
    }
}

fn parse_dir(spec: &Value) -> Result<PathBuf, String> {
    let raw = spec["dir"].as_str().unwrap_or("").trim();
    if raw.is_empty() {
        return Err("请填写目录".into());
    }
    let p = PathBuf::from(raw);
    if !p.is_absolute() {
        return Err("目录必须是绝对路径，例如 C:\\VineTurtleStudio\\MinecraftServers\\mc".into());
    }
    Ok(p)
}

fn parse_mem(spec: &Value, key: &str, default: &str) -> String {
    let v = spec[key].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| default.to_string());
    v.to_ascii_uppercase()
}

fn mem_mb(s: &str) -> Option<u64> {
    let t = s.trim();
    let (num, mult) = match t.chars().last()? {
        'g' | 'G' => (&t[..t.len() - 1], 1024),
        'm' | 'M' => (&t[..t.len() - 1], 1),
        _ => (t, 1),
    };
    num.parse::<u64>().ok().map(|n| n * mult)
}

fn check_mem(xms: &str, xmx: &str) -> Result<(), String> {
    let a = mem_mb(xms).ok_or_else(|| format!("Xms 格式不对：{xms}（应类似 1G / 512M）"))?;
    let b = mem_mb(xmx).ok_or_else(|| format!("Xmx 格式不对：{xmx}（应类似 2G / 4G）"))?;
    if a > b {
        return Err("Xms 不能大于 Xmx".into());
    }
    Ok(())
}

fn base_restart() -> Restart {
    Restart { policy: RestartPolicy::OnFailure, backoff: vec![5, 10, 20, 60], max_failures: 5, stable_secs: 60 }
}

// ---------- Minecraft install ----------

fn install_mc(daemon: &Arc<Daemon>, job: &JobRef, spec: &Value) -> Result<Value, String> {
    let id = parse_id(spec)?;
    let name = parse_name(spec, &id);
    let dir = parse_dir(spec)?;
    let mc_version = spec["mc_version"].as_str().unwrap_or("").trim().to_string();
    if mc_version.is_empty() {
        return Err("请选择 Minecraft 版本".into());
    }
    let loader = spec["loader"].as_str().unwrap_or("vanilla").to_string();
    if !matches!(loader.as_str(), "vanilla" | "paper" | "fabric" | "arclight") {
        return Err(format!("不支持的加载器：{loader}"));
    }
    let port: u16 = spec["port"].as_u64().or_else(|| spec["port"].as_str().and_then(|s| s.parse().ok())).unwrap_or(25565).try_into().map_err(|_| "端口超出范围")?;
    if port == 0 {
        return Err("端口不能为 0".into());
    }
    let xms = parse_mem(spec, "xms", "1G");
    let xmx = parse_mem(spec, "xmx", "2G");
    check_mem(&xms, &xmx)?;
    let accept_eula = spec["accept_eula"].as_bool().unwrap_or(false);
    if !accept_eula {
        return Err("需要勾选同意 Minecraft EULA 才能继续".into());
    }

    step(job, "检查环境", 3, "检查目录与 Java…");
    if dir.exists() {
        let non_empty = std::fs::read_dir(&dir).map(|mut d| d.next().is_some()).unwrap_or(false);
        if non_empty {
            return Err(format!("目录已存在且不为空：{}\n为避免覆盖旧存档，请换一个新目录。", dir.display()));
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败：{e}"))?;
    log(job, &format!("安装目录：{}", dir.display()));

    let (java_path, java) = resolve_java(&daemon.data_dir, spec["java"].as_str().unwrap_or(""))?;
    log(job, &format!("Java：{}（{}，Java {}）", java_path.display(), java.version, java.major));

    // ---- resolve + download server files ----
    let server_jar: String;
    let mut notes: Vec<String> = Vec::new();

    match loader.as_str() {
        "vanilla" => {
            step(job, "解析版本", 5, &format!("查询 Minecraft {mc_version}…"));
            let entry = manifest_entry(&daemon.data_dir, &mc_version)?;
            let url = entry["url"].as_str().ok_or("版本清单缺少版本 JSON 地址")?;
            let vj = get_json(&http_agent(), url)?;
            let dl = &vj["downloads"]["server"];
            let jar_url = dl["url"].as_str().ok_or("该版本没有服务端下载地址")?;
            let sha1 = dl["sha1"].as_str().unwrap_or("");
            let need = min_java_for_mc(&mc_version);
            if java.major < need {
                return Err(format!("Minecraft {mc_version} 需要 Java {need} 或更高，当前 Java 是 {}。请先在向导里下载 Java {need}。", java.major));
            }
            server_jar = "server.jar".into();
            download(job, jar_url, &dir.join(&server_jar), &format!("Minecraft {mc_version} 服务端"), 10, 70, Some(("sha1", sha1)))?;
        }
        "paper" => {
            step(job, "解析版本", 5, &format!("查询 Paper {mc_version} 构建…"));
            let builds = get_json(&http_agent(), &format!("https://fill.papermc.io/v3/projects/paper/versions/{mc_version}/builds"))
                .map_err(|e| format!("找不到 Paper {mc_version} 的构建（{e}）"))?;
            let first = builds.as_array().and_then(|a| a.first()).ok_or_else(|| format!("Paper {mc_version} 没有可用构建"))?;
            let dl = &first["downloads"]["server:default"];
            let jar_url = dl["url"].as_str().ok_or("Paper 构建缺少下载地址")?;
            let file_name = dl["name"].as_str().unwrap_or("paper.jar").to_string();
            let sha256 = dl["checksums"]["sha256"].as_str().unwrap_or("");
            // Paper 在版本列表里声明了最低 Java，优先用它
            let mut need = min_java_for_mc(&mc_version);
            if let Ok(v) = get_json(&http_agent(), "https://fill.papermc.io/v3/projects/paper/versions") {
                if let Some(arr) = v["versions"].as_array() {
                    if let Some(item) = arr.iter().find(|x| x["version"]["id"].as_str() == Some(mc_version.as_str())) {
                        if let Some(m) = item["version"]["java"]["version"]["minimum"].as_u64() {
                            need = m as u32;
                        }
                    }
                }
            }
            if java.major < need {
                return Err(format!("Paper {mc_version} 需要 Java {need} 或更高，当前 Java 是 {}。请先在向导里下载 Java {need}。", java.major));
            }
            server_jar = file_name.clone();
            download(job, jar_url, &dir.join(&file_name), &file_name, 10, 70, Some(("sha256", sha256)))?;
            notes.push(format!("Paper 构建 #{}", first["id"]));
        }
        "fabric" => {
            step(job, "解析版本", 5, "查询 Fabric Loader…");
            let loaders = get_json(&http_agent(), &format!("https://meta.fabricmc.net/v2/versions/loader/{mc_version}"))?;
            let arr = loaders.as_array().cloned().unwrap_or_default();
            let pick = arr.iter().find(|x| x["loader"]["stable"].as_bool() == Some(true)).or_else(|| arr.first()).ok_or_else(|| format!("Fabric 不支持 {mc_version}"))?;
            let loader_ver = pick["loader"]["version"].as_str().ok_or("Fabric Meta 返回异常")?.to_string();
            let need = min_java_for_mc(&mc_version);
            if java.major < need {
                return Err(format!("Minecraft {mc_version} 需要 Java {need} 或更高，当前 Java 是 {}。请先在向导里下载 Java {need}。", java.major));
            }
            let xml = http_agent()
                .get("https://maven.fabricmc.net/net/fabricmc/fabric-installer/maven-metadata.xml")
                .call()
                .map_err(|e| http_err("Fabric installer metadata", e))?
                .into_string()
                .map_err(|e| e.to_string())?;
            let installer_ver = xml_tag(&xml, "release").or_else(|| xml_tag(&xml, "latest")).ok_or("解析 Fabric installer 版本失败")?;
            let inst_url = format!("https://maven.fabricmc.net/net/fabricmc/fabric-installer/{installer_ver}/fabric-installer-{installer_ver}.jar");
            let inst_path = dir.join("fabric-installer.jar");
            download(job, &inst_url, &inst_path, &format!("Fabric Installer {installer_ver}"), 5, 15, None)?;

            step(job, "安装 Fabric 服务端", 15, "运行 Fabric 安装器（会同时下载原版服务端与依赖库）…");
            let args: Vec<String> = vec![
                // The installer prints in the Windows console code page (GBK on zh-CN); force UTF-8 so the job log is readable.
                "-Dstdout.encoding=UTF-8".into(), "-Dstderr.encoding=UTF-8".into(),
                "-jar".into(), inst_path.display().to_string(), "server".into(),
                "-dir".into(), dir.display().to_string(),
                "-mcversion".into(), mc_version.clone(),
                "-loader".into(), loader_ver.clone(),
                "-downloadMinecraft".into(),
            ];
            run_logged(job, &java_path, &args, &dir, "fabric-installer")?;
            set_progress(job, 66, "Fabric 安装器完成");
            let mut found: Option<String> = None;
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    let lower = n.to_ascii_lowercase();
                    if lower.starts_with("fabric-server") && lower.ends_with(".jar") {
                        found = Some(n);
                    }
                }
            }
            server_jar = found.ok_or_else(|| format!("Fabric 安装器没有生成启动 jar，请查看上面的安装日志。目录：{}", dir.display()))?;
            log(job, &format!("Fabric 启动 jar：{server_jar}"));
            let _ = std::fs::remove_file(&inst_path);
            notes.push(format!("Fabric Loader {loader_ver}"));
        }
        "arclight" => {
            step(job, "解析版本", 5, "查询 Arclight 构建…");
            let asset = arclight_asset(&daemon.data_dir, &mc_version)?.ok_or_else(|| format!("GitHub 上没有支持 {mc_version} 的 Arclight 构建"))?;
            let asset_name = asset["name"].as_str().ok_or("Arclight 资源信息异常")?.to_string();
            let url = asset["url"].as_str().ok_or("Arclight 下载地址缺失")?;
            let need = min_java_for_mc(&mc_version);
            if java.major < need {
                return Err(format!("Minecraft {mc_version} 需要 Java {need} 或更高，当前 Java 是 {}。请先在向导里下载 Java {need}。", java.major));
            }
            download_candidates(job, &github_urls(url), &dir.join(&asset_name), &asset_name, 10, 70, None)?;
            server_jar = asset_name.clone();
            notes.push(format!("Arclight {}", asset["variant"].as_str().unwrap_or("")));
        }
        _ => unreachable!(),
    }

    // ---- eula / server.properties / service.toml ----
    step(job, "写入配置", 80, "生成 eula.txt 与 server.properties…");
    let eula = "#By changing the setting below to TRUE you are indicating your agreement to our EULA (https://aka.ms/MinecraftEULA).\r\neula=true\r\n";
    std::fs::write(dir.join("eula.txt"), eula).map_err(|e| format!("写入 eula.txt 失败：{e}"))?;

    let motd = spec["motd"].as_str().unwrap_or("A VineNode Minecraft Server").replace(['\r', '\n'], " ");
    let max_players = spec["max_players"].as_u64().unwrap_or(20).clamp(1, 2000);
    let difficulty = pick_one(spec["difficulty"].as_str(), &["peaceful", "easy", "normal", "hard"], "normal");
    let gamemode = pick_one(spec["gamemode"].as_str(), &["survival", "creative", "adventure", "spectator"], "survival");
    let online_mode = spec["online_mode"].as_bool().unwrap_or(true);
    let view_distance = spec["view_distance"].as_u64().unwrap_or(10).clamp(2, 32);
    let props: Vec<(&str, String)> = vec![
        ("allow-flight", "false".into()),
        ("difficulty", difficulty.into()),
        ("enable-rcon", "false".into()),
        ("enforce-secure-profile", if online_mode { "true".into() } else { "false".into() }),
        ("gamemode", gamemode.into()),
        ("level-name", "world".into()),
        ("max-players", max_players.to_string()),
        ("motd", motd.clone()),
        ("online-mode", online_mode.to_string()),
        ("pause-when-empty-seconds", "0".into()),
        ("pvp", "true".into()),
        ("server-port", port.to_string()),
        ("simulation-distance", view_distance.to_string()),
        ("view-distance", view_distance.to_string()),
        ("white-list", "false".into()),
    ];
    let mut text = String::from("#Minecraft server properties\r\n#generated by VineNode\r\n");
    for (k, v) in &props {
        text.push_str(&format!("{k}={v}\r\n"));
    }
    std::fs::write(dir.join("server.properties"), text).map_err(|e| format!("写入 server.properties 失败：{e}"))?;

    step(job, "登记服务", 90, "写入 service.toml…");
    let autostart = spec["autostart"].as_bool().unwrap_or(true);
    let start_after = spec["start_after"].as_bool().unwrap_or(false);
    let cfg = ServiceConfig {
        id: id.clone(),
        name,
        kind: ServiceKind::McJava,
        workdir: dir.display().to_string(),
        launch: Launch {
            java: Some(java_path.display().to_string()),
            jar: Some(server_jar.clone()),
            xms: Some(xms.clone()),
            xmx: Some(xmx.clone()),
            ..Default::default()
        },
        restart: base_restart(),
        health: Health { port: Some(port), startup_pattern: Some("Done (".into()), startup_timeout_secs: 180, hang_secs: 120 },
        control: Control { stop_command: Some("stop".into()), stop_timeout_secs: 60 },
        autostart: Autostart { enabled: autostart, trigger: "logon".into() },
        terminal: TerminalMode::Pipe,
    };
    daemon.register_service(cfg, start_after)?;
    step(job, "完成", 100, "安装完成");
    Ok(json!({
        "service_id": id,
        "dir": dir.display().to_string(),
        "loader": loader,
        "mc_version": mc_version,
        "jar": server_jar,
        "port": port,
        "java": java_path.display().to_string(),
        "notes": notes,
        "started": start_after,
    }))
}

fn pick_one<'a>(given: Option<&'a str>, allowed: &[&'a str], default: &'a str) -> &'a str {
    match given {
        Some(g) if allowed.contains(&g) => g,
        _ => default,
    }
}

fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let v = xml[start..end].trim().to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

// ---------- Java runtime download ----------

/// Collect `href="..."` targets ending with `suffix` from a simple HTML directory listing.
fn hrefs(html: &str, suffix: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("href=\"") {
        rest = &rest[i + 6..];
        let Some(e) = rest.find('"') else { break };
        let h = &rest[..e];
        if h.ends_with(suffix) && !h.starts_with("http") && !h.contains('/') {
            out.push(h.to_string());
        }
        rest = &rest[e..];
    }
    out
}

fn install_java(daemon: &Arc<Daemon>, job: &JobRef, spec: &Value) -> Result<Value, String> {
    let major = spec["major"].as_u64().unwrap_or(21) as u32;
    if !(8..=30).contains(&major) {
        return Err(format!("不支持的 Java 版本：{major}"));
    }
    let root = java_root(&daemon.data_dir);
    std::fs::create_dir_all(&root).map_err(|e| format!("创建 {} 失败：{e}", root.display()))?;
    let target = root.join(format!("jre-{major}"));
    let exe = target.join("bin").join("java.exe");
    if exe.is_file() {
        let info = java_info(&exe);
        log(job, &format!("已存在 {}", exe.display()));
        return Ok(json!({"path": exe.display().to_string(), "major": major, "version": info.map(|i| i.version).unwrap_or_default(), "already": true}));
    }
    // Prefer domestic mirrors: GitHub release downloads (what Adoptium's API redirects to) are unreliable here.
    let mut urls: Vec<String> = Vec::new();
    for base in [
        format!("https://mirrors.tuna.tsinghua.edu.cn/Adoptium/{major}/jre/x64/windows/"),
        format!("https://mirrors.ustc.edu.cn/adoptium/{major}/jre/x64/windows/"),
    ] {
        if let Some(html) = http_agent().get(&base).call().ok().and_then(|r| r.into_string().ok()) {
            let mut zips: Vec<String> = hrefs(&html, ".zip");
            zips.sort();
            if let Some(z) = zips.pop() {
                urls.push(format!("{base}{z}"));
            }
        }
    }
    urls.push(format!("https://api.adoptium.net/v3/binary/latest/{major}/ga/windows/x64/jre/hotspot/normal/eclipse"));
    let tmp = root.join(format!("jre-{major}.download.zip"));
    step(job, "下载 Java 运行时", 5, &format!("下载 Eclipse Temurin JRE {major}…"));
    let mut last_err = String::new();
    let mut downloaded = false;
    for u in &urls {
        log(job, &format!("下载源：{u}"));
        match download(job, u, &tmp, &format!("Temurin JRE {major}"), 5, 70, None) {
            Ok(_) => {
                downloaded = true;
                break;
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                log(job, &format!("该下载源失败，尝试下一个：{e}"));
                last_err = e;
            }
        }
    }
    if !downloaded {
        return Err(format!("下载 Java {major} 失败：{last_err}"));
    }

    step(job, "解压 Java 运行时", 72, "解压中…");
    let staging = root.join(format!("jre-{major}.staging"));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|e| e.to_string())?;
    }
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&tmp).map_err(|e| e.to_string())?).map_err(|e| format!("打开 JRE 压缩包失败：{e}"))?;
    let total = archive.len();
    for i in 0..total {
        let mut entry = archive.by_index(i).map_err(|e| format!("读取压缩包失败：{e}"))?;
        let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else { continue };
        // 去掉压缩包里的顶级目录
        let mut comps = rel.components();
        comps.next();
        let rest: PathBuf = comps.collect();
        if rest.as_os_str().is_empty() {
            continue;
        }
        let dest = staging.join(&rest);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
        if i % 40 == 0 {
            set_progress(job, 72 + (i as u32 * 20 / total.max(1) as u32), &format!("解压中 {i}/{total}"));
        }
    }
    if target.exists() {
        std::fs::remove_dir_all(&target).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&staging, &target).map_err(|e| format!("落盘失败：{e}"))?;
    let _ = std::fs::remove_file(&tmp);
    if !exe.is_file() {
        return Err(format!("解压后没有找到 {}", exe.display()));
    }
    let info = java_info(&exe).ok_or("解压后的 java.exe 无法运行")?;
    log(job, &format!("✓ Java {}（{}）-> {}", info.version, info.major, exe.display()));
    Ok(json!({"path": exe.display().to_string(), "major": major, "version": info.version, "already": false}))
}

// ---------- VineChat / FileBridge / custom ----------

fn install_vinechat(daemon: &Arc<Daemon>, job: &JobRef, spec: &Value) -> Result<Value, String> {
    let id = parse_id(spec)?;
    let name = parse_name(spec, &id);
    let dir = parse_dir(spec)?;
    let exe = dir.join("bin").join("vinechat-server.exe");
    if !exe.is_file() {
        return Err(format!("这里没有 VineChat 服务端：{}\n请填写包含 bin\\vinechat-server.exe 的目录。", exe.display()));
    }
    let port: u16 = spec["port"].as_u64().or_else(|| spec["port"].as_str().and_then(|s| s.parse().ok())).unwrap_or(8080).try_into().map_err(|_| "端口超出范围")?;
    let data_dir = spec["data_dir"].as_str().map(|s| s.trim()).filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| dir.join("data"));
    let backup_dir = spec["backup_dir"].as_str().unwrap_or("").trim().to_string();
    let mut args = vec!["-addr".to_string(), format!(":{port}"), "-data".to_string(), data_dir.display().to_string()];
    if !backup_dir.is_empty() {
        args.push("-backup-offsite".into());
        args.push(backup_dir);
    }
    step(job, "登记服务", 60, "写入 service.toml…");
    log(job, &format!("程序：{}", exe.display()));
    log(job, &format!("参数：{}", args.join(" ")));
    let cfg = ServiceConfig {
        id: id.clone(),
        name,
        kind: ServiceKind::Process,
        workdir: dir.display().to_string(),
        launch: Launch { program: Some(r"bin\vinechat-server.exe".into()), args, ..Default::default() },
        restart: Restart { policy: RestartPolicy::OnFailure, backoff: vec![3, 5, 10, 30], max_failures: 5, stable_secs: 60 },
        health: Health { port: Some(port), startup_pattern: None, startup_timeout_secs: 60, hang_secs: 120 },
        control: Control { stop_command: None, stop_timeout_secs: 15 },
        autostart: Autostart { enabled: spec["autostart"].as_bool().unwrap_or(true), trigger: "logon".into() },
        terminal: TerminalMode::Pipe,
    };
    let start_after = spec["start_after"].as_bool().unwrap_or(false);
    daemon.register_service(cfg, start_after)?;
    Ok(json!({"service_id": id, "dir": dir.display().to_string(), "port": port, "started": start_after}))
}

fn install_filebridge(daemon: &Arc<Daemon>, job: &JobRef, spec: &Value) -> Result<Value, String> {
    let id = parse_id(spec)?;
    let name = parse_name(spec, &id);
    let dir = parse_dir(spec)?;
    if !dir.join("server.js").is_file() {
        return Err(format!("这里没有 FileBridge：{} 不存在", dir.join("server.js").display()));
    }
    let node_raw = spec["node"].as_str().unwrap_or("").trim().to_string();
    let node_path: PathBuf = if !node_raw.is_empty() && Path::new(&node_raw).is_file() {
        PathBuf::from(node_raw)
    } else {
        probe_node()
            .and_then(|v| v["path"].as_str().map(PathBuf::from))
            .ok_or("本机没有找到 Node.js，请先填写 node.exe 的完整路径")?
    };
    let port: Option<u16> = spec["port"].as_u64().filter(|&n| n > 0).map(|n| n as u16).or_else(|| {
        std::fs::read_to_string(dir.join("config.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v["port"].as_u64())
            .map(|n| n as u16)
    });
    step(job, "登记服务", 60, "写入 service.toml…");
    log(job, &format!("Node：{}", node_path.display()));
    let cfg = ServiceConfig {
        id: id.clone(),
        name,
        kind: ServiceKind::Process,
        workdir: dir.display().to_string(),
        launch: Launch { program: Some(node_path.display().to_string()), args: vec!["server.js".into()], ..Default::default() },
        restart: Restart { policy: RestartPolicy::OnFailure, backoff: vec![3, 5, 10, 30], max_failures: 5, stable_secs: 60 },
        health: Health { port, startup_pattern: None, startup_timeout_secs: 60, hang_secs: 120 },
        control: Control { stop_command: None, stop_timeout_secs: 15 },
        autostart: Autostart { enabled: spec["autostart"].as_bool().unwrap_or(true), trigger: "logon".into() },
        terminal: TerminalMode::Pipe,
    };
    let start_after = spec["start_after"].as_bool().unwrap_or(false);
    daemon.register_service(cfg, start_after)?;
    Ok(json!({"service_id": id, "dir": dir.display().to_string(), "port": port, "node": node_path.display().to_string(), "started": start_after}))
}

fn install_custom(daemon: &Arc<Daemon>, job: &JobRef, spec: &Value) -> Result<Value, String> {
    let id = parse_id(spec)?;
    let name = parse_name(spec, &id);
    let dir = parse_dir(spec)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败：{e}"))?;
    let program = spec["program"].as_str().unwrap_or("").trim().to_string();
    if program.is_empty() {
        return Err("请填写要运行的程序（完整路径，或位于工作目录内的相对路径）".into());
    }
    let args: Vec<String> = match spec["args"].as_array() {
        Some(arr) => arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect(),
        None => spec["args_text"]
            .as_str()
            .unwrap_or("")
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect(),
    };
    let port = spec["port"].as_u64().filter(|&n| n > 0 && n < 65536).map(|n| n as u16);
    let startup_pattern = spec["startup_pattern"].as_str().map(|s| s.to_string()).filter(|s| !s.is_empty());
    let stop_command = spec["stop_command"].as_str().map(|s| s.to_string()).filter(|s| !s.is_empty());
    step(job, "登记服务", 60, "写入 service.toml…");
    log(job, &format!("程序：{program} {}", args.join(" ")));
    let cfg = ServiceConfig {
        id: id.clone(),
        name,
        kind: ServiceKind::Process,
        workdir: dir.display().to_string(),
        launch: Launch { program: Some(program), args, ..Default::default() },
        restart: base_restart(),
        health: Health { port, startup_pattern, startup_timeout_secs: 120, hang_secs: 120 },
        control: Control { stop_command, stop_timeout_secs: 30 },
        autostart: Autostart { enabled: spec["autostart"].as_bool().unwrap_or(true), trigger: "logon".into() },
        terminal: TerminalMode::Pipe,
    };
    let start_after = spec["start_after"].as_bool().unwrap_or(false);
    daemon.register_service(cfg, start_after)?;
    Ok(json!({"service_id": id, "dir": dir.display().to_string(), "port": port, "started": start_after}))
}

// ---------- Import an existing Minecraft server directory ----------

fn jar_kind(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    if !n.ends_with(".jar") || n.starts_with('.') {
        return None;
    }
    let stem = &n[..n.len() - 4];
    if stem.starts_with("paper") {
        Some("Paper")
    } else if stem.starts_with("purpur") {
        Some("Purpur")
    } else if stem.starts_with("spigot") {
        Some("Spigot")
    } else if stem.starts_with("fabric-server") {
        Some("Fabric")
    } else if stem.starts_with("arclight") {
        Some("Arclight")
    } else if stem.starts_with("neoforge") {
        Some("NeoForge")
    } else if stem.starts_with("forge") {
        Some("Forge")
    } else if stem.starts_with("minecraft_server") || stem == "server" || stem.contains("vanilla") {
        Some("原版")
    } else {
        None
    }
}

fn read_prop_map(path: &Path) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = t.split_once('=') {
                map.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    map
}

fn suggest_id_for_dir(dir: &Path) -> String {
    let base = dir.file_name().and_then(|n| n.to_str()).unwrap_or("mc").to_ascii_lowercase();
    let mut s = String::new();
    let mut last_dash = false;
    for c in base.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            s.push(c);
            last_dash = false;
        } else if !last_dash && !s.is_empty() {
            s.push('-');
            last_dash = true;
        }
    }
    let s = s.trim_matches('-').to_string();
    let s: String = s.chars().take(24).collect();
    if s.len() < 2 {
        "mc-import".into()
    } else {
        s
    }
}

/// 扫描一个已有服务端目录，返回识别信息（jar、服务端类型、MC 版本、端口、EULA、世界目录、可用 Java）。
pub fn import_scan(data_dir: &Path, dir_raw: &str) -> Result<Value, String> {
    let raw = dir_raw.trim();
    if raw.is_empty() {
        return Err("请填写服务端目录".into());
    }
    let dir = PathBuf::from(raw);
    if !dir.is_dir() {
        return Err(format!("目录不存在：{}", dir.display()));
    }
    let mut jars: Vec<(String, String, u64)> = Vec::new();
    let mut worlds: Vec<String> = Vec::new();
    let mut has_mods = false;
    let mut has_plugins = false;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if p.is_dir() {
                if p.join("level.dat").is_file() {
                    worlds.push(name);
                } else if name == "mods" {
                    has_mods = true;
                } else if name == "plugins" {
                    has_plugins = true;
                }
                continue;
            }
            if let Some(kind) = jar_kind(&name) {
                jars.push((kind.to_string(), name, e.metadata().map(|m| m.len()).unwrap_or(0)));
            }
        }
    }
    jars.sort_by(|a, b| b.2.cmp(&a.2));
    let (loader, jar) = match jars.first() {
        Some((k, n, _)) => (k.clone(), Some(n.clone())),
        None => ("未知".to_string(), None),
    };
    let mc_version = jar.as_deref().and_then(crate::addons::version_from_jar_name);
    let props = read_prop_map(&dir.join("server.properties"));
    let port = props.get("server-port").and_then(|s| s.parse::<u16>().ok()).unwrap_or(25565);
    let level_name = props.get("level-name").cloned().unwrap_or_else(|| "world".into());
    let motd = props.get("motd").cloned().unwrap_or_default();
    let eula_text = std::fs::read_to_string(dir.join("eula.txt")).unwrap_or_default();
    let eula_ok = eula_text.to_ascii_lowercase().contains("eula=true");
    let need_java = mc_version.as_deref().map(min_java_for_mc).unwrap_or(21);
    let javas: Vec<Value> = probe_javas(data_dir)
        .into_iter()
        .map(|j| json!({ "path": j.path, "version": j.version, "major": j.major, "ok": j.major >= need_java }))
        .collect();
    let has_jar = jar.is_some();
    let has_start_script = ["start.bat", "run.bat", "start.sh", "start.cmd"].iter().any(|s| dir.join(s).is_file());
    Ok(json!({
        "dir": dir.display().to_string(),
        "suggest_id": suggest_id_for_dir(&dir),
        "suggest_name": dir.file_name().and_then(|n| n.to_str()).unwrap_or("Minecraft 服务端"),
        "loader": loader,
        "jar": jar,
        "has_jar": has_jar,
        "jars": jars.iter().map(|(k, n, sz)| json!({"kind": k, "name": n, "bytes": sz})).collect::<Vec<_>>(),
        "mc_version": mc_version,
        "port": port,
        "level_name": level_name,
        "motd": motd,
        "eula_ok": eula_ok,
        "need_java": need_java,
        "javas": javas,
        "worlds": worlds,
        "has_mods": has_mods,
        "has_plugins": has_plugins,
        "has_start_script": has_start_script,
    }))
}

/// 把已有服务端目录登记为服务：不改动目录里的任何文件（除非用户明确同意补写缺失的 eula.txt），
/// 只写 `service.toml`。
pub fn import_service(daemon: &Arc<Daemon>, spec: &Value) -> Result<Value, String> {
    let id = parse_id(spec)?;
    let name = parse_name(spec, &id);
    let dir = parse_dir(spec)?;
    if !dir.is_dir() {
        return Err(format!("目录不存在：{}", dir.display()));
    }
    let scanned = import_scan(&daemon.data_dir, &dir.display().to_string())?;
    let mut jar = spec["jar"].as_str().unwrap_or("").trim().to_string();
    if jar.is_empty() {
        jar = scanned["jar"].as_str().unwrap_or("").to_string();
    }
    if jar.is_empty() {
        return Err("目录里没有找到可识别的服务端 jar，请手动填写 jar 文件名".into());
    }
    if jar.contains('/') || jar.contains('\\') || jar.contains("..") || !jar.to_lowercase().ends_with(".jar") {
        return Err("服务端 jar 文件名不合法".into());
    }
    if !dir.join(&jar).is_file() {
        return Err(format!("目录里找不到 {jar}"));
    }
    let port: u16 = spec["port"]
        .as_u64()
        .or_else(|| spec["port"].as_str().and_then(|s| s.parse().ok()))
        .or_else(|| scanned["port"].as_u64())
        .unwrap_or(25565)
        .try_into()
        .map_err(|_| "端口超出范围")?;
    if port == 0 {
        return Err("端口不能为 0".into());
    }
    let xms = parse_mem(spec, "xms", "1G");
    let xmx = parse_mem(spec, "xmx", "2G");
    check_mem(&xms, &xmx)?;
    let eula_ok = scanned["eula_ok"].as_bool().unwrap_or(false);
    let accept_eula = spec["accept_eula"].as_bool().or_else(|| spec["eula"].as_bool()).unwrap_or(false);
    if !eula_ok {
        if !accept_eula {
            return Err("该目录的 eula.txt 尚未同意 EULA，请勾选同意后再导入".into());
        }
        let eula = "#By changing the setting below to TRUE you are indicating your agreement to our EULA (https://aka.ms/MinecraftEULA).\r\neula=true\r\n";
        std::fs::write(dir.join("eula.txt"), eula).map_err(|e| format!("写入 eula.txt 失败：{e}"))?;
    }
    // Java：指定了就解析它，否则从探测结果里挑满足版本要求的最新 Java
    let wanted_java = spec["java"].as_str().unwrap_or("").trim();
    let java_path: String = if !wanted_java.is_empty() {
        let (p, _) = resolve_java(&daemon.data_dir, wanted_java)?;
        p.display().to_string()
    } else {
        let need = scanned["need_java"].as_u64().unwrap_or(21) as u32;
        let best = probe_javas(&daemon.data_dir).into_iter().find(|j| j.major >= need);
        match best {
            Some(j) => j.path,
            None => {
                return Err(format!(
                    "本机没有找到满足要求的 Java（需要 Java {need} 或更高）。请先在向导里下载 Java，或在下面手动选择 Java。"
                ))
            }
        }
    };
    let autostart = spec["autostart"].as_bool().unwrap_or(false);
    let start_after = spec["start_after"].as_bool().unwrap_or(false);
    let cfg = ServiceConfig {
        id: id.clone(),
        name,
        kind: ServiceKind::McJava,
        workdir: dir.display().to_string(),
        launch: Launch {
            java: Some(java_path.clone()),
            jar: Some(format!("{jar}")),
            xms: Some(xms.clone()),
            xmx: Some(xmx.clone()),
            ..Default::default()
        },
        restart: base_restart(),
        health: Health { port: Some(port), startup_pattern: Some("Done (".into()), startup_timeout_secs: 180, hang_secs: 120 },
        control: Control { stop_command: Some("stop".into()), stop_timeout_secs: 60 },
        autostart: Autostart { enabled: autostart, trigger: "logon".into() },
        terminal: TerminalMode::Pipe,
    };
    daemon.register_service(cfg, start_after)?;
    Ok(json!({
        "service_id": id,
        "dir": dir.display().to_string(),
        "jar": jar,
        "port": port,
        "java": java_path,
        "eula_written": !eula_ok && accept_eula,
        "started": start_after,
        "restart_required": false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_versions() {
        assert!(valid_id("mc2"));
        assert!(valid_id("mc-1_21"));
        assert!(!valid_id("MC"));
        assert!(!valid_id("a"));
        assert!(!valid_id("-abc"));
        assert!(!valid_id("a b"));
        assert_eq!(min_java_for_mc("1.21.4"), 21);
        assert_eq!(min_java_for_mc("1.20.4"), 17);
        assert_eq!(min_java_for_mc("1.16.5"), 8);
        assert_eq!(min_java_for_mc("26.1.2"), 25);
        assert!(check_mem("2G", "6G").is_ok());
        assert!(check_mem("8G", "4G").is_err());
        assert_eq!(xml_tag("<a><release>2.1.0</release></a>", "release").as_deref(), Some("2.1.0"));
    }
}