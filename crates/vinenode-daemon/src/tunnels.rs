//! 多隧道（多洞）管理：每条隧道 = 一个隧道客户端进程（frpc 等）+ 一个 vined 本地入口代理。
//!
//! 数据流：玩家 → 供应商远端端口 → 隧道客户端 → 127.0.0.1:<local_port>（本模块代理）→ 127.0.0.1:<服务端口>
//! 代理按隧道统计上下行字节、连接数、可限速/限额；每 25 秒对远端做一次 MC Server List Ping 判活。
//!
//! 配置：`data/tunnels.toml`（`[[tunnel]]` 数组）；月度统计：`data/tunnels-stats.json`。

use chrono::{Datelike, Local};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PROBE_INTERVAL: Duration = Duration::from_secs(25);
const PROC_RETRY: Duration = Duration::from_secs(5);
const PROXY_RETRY: Duration = Duration::from_secs(3);
const STATS_FLUSH: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Tunnel {
    pub id: String,
    pub name: String,
    /// 供应商名称（仅展示），如 樱花穿透 / OpenFrp
    pub provider: String,
    /// 地域：国内 / 海外 / 其他
    pub region: String,
    pub enabled: bool,
    /// 目标服务 id（如 mc）；target_port 为 0 时用该服务的 health.port
    pub service: String,
    pub target_port: u16,
    /// vined 本地入口端口；隧道客户端的 local_port 应指向这里
    pub local_port: u16,
    pub remote_host: String,
    pub remote_port: u16,
    /// 隧道客户端程序（frpc.exe 等）；留空表示只做代理/探测，由外部程序负责打洞
    pub exe: String,
    pub args: String,
    pub workdir: String,
    /// 单洞带宽上限（kbps，0 = 不限）；上下行各自限速
    pub bandwidth_kbps: u32,
    /// 单洞每月流量配额（GB，0 = 不限；按 上行 + 下行 估算）
    pub quota_gb: f64,
    /// 单洞最大同时连接数（0 = 不限）
    pub max_conns: u32,
    /// 调度权重（多洞 SRV 自动调度用，0 = 不参与）
    pub weight: u32,
    /// 是否参与多洞 SRV 自动调度（开启后 vined 会把它写进域名 SRV 记录）
    pub srv: bool,
    pub note: String,
}

impl Default for Tunnel {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            provider: String::new(),
            region: "国内".into(),
            enabled: true,
            service: "mc".into(),
            target_port: 0,
            local_port: 25571,
            remote_host: String::new(),
            remote_port: 0,
            exe: String::new(),
            args: String::new(),
            workdir: String::new(),
            bandwidth_kbps: 0,
            quota_gb: 0.0,
            max_conns: 0,
            weight: 100,
            srv: true,
            note: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct TunnelFile {
    #[serde(rename = "tunnel")]
    tunnels: Vec<Tunnel>,
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("tunnels.toml")
}

pub fn stats_path(data_dir: &Path) -> PathBuf {
    data_dir.join("tunnels-stats.json")
}

fn load_file(data_dir: &Path) -> Result<Vec<Tunnel>, String> {
    let p = config_path(data_dir);
    if !p.is_file() {
        return Ok(Vec::new());
    }
    let raw = std::fs::read_to_string(&p).map_err(|e| format!("读取 {} 失败：{e}", p.display()))?;
    let f: TunnelFile = toml::from_str(&raw).map_err(|e| format!("解析 {} 失败：{e}", p.display()))?;
    Ok(f.tunnels)
}

fn save_file(data_dir: &Path, tunnels: &[Tunnel]) -> Result<(), String> {
    let _ = std::fs::create_dir_all(data_dir);
    let body = toml::to_string_pretty(&TunnelFile { tunnels: tunnels.to_vec() }).map_err(|e| e.to_string())?;
    let header = "# VineNode 多隧道配置。local_port 是 vined 的本地入口端口，隧道客户端的 local_port 请指向它。\n";
    std::fs::write(config_path(data_dir), format!("{header}{body}")).map_err(|e| format!("写入 tunnels.toml 失败：{e}"))
}

fn month_key() -> String {
    let n = Local::now();
    format!("{:04}-{:02}", n.year(), n.month())
}

// ---------- 月度统计 ----------

fn load_stats_raw(data_dir: &Path) -> Value {
    std::fs::read_to_string(stats_path(data_dir))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(|v| v.get("tunnels").is_some())
        .unwrap_or_else(|| json!({"tunnels": {}}))
}

fn stats_base(data_dir: &Path, id: &str) -> (String, u64, u64) {
    let v = load_stats_raw(data_dir);
    let e = &v["tunnels"][id];
    let month = e["month"].as_str().unwrap_or("").to_string();
    (month, e["up"].as_u64().unwrap_or(0), e["down"].as_u64().unwrap_or(0))
}

fn write_stats_entry(data_dir: &Path, id: &str, month: &str, up: u64, down: u64) {
    let mut v = load_stats_raw(data_dir);
    if !v["tunnels"].is_object() {
        v["tunnels"] = json!({});
    }
    v["tunnels"][id] = json!({"month": month, "up": up, "down": down});
    if let Ok(text) = serde_json::to_string_pretty(&v) {
        let _ = std::fs::write(stats_path(data_dir), text);
    }
}

// ---------- 共享状态 ----------

#[derive(Default)]
struct Counters {
    conns: AtomicU64,
    total: AtomicU64,
    up: AtomicU64,
    down: AtomicU64,
    rej_quota: AtomicU64,
    rej_limit: AtomicU64,
}

#[derive(Clone)]
struct Live {
    cfg: Tunnel,
    target_port: u16,
    proc_pid: Option<u32>,
    proc_ok: bool,
    proc_restarts: u32,
    proxy_ok: bool,
    proxy_error: String,
    remote_ok: bool,
    latency_ms: Option<u32>,
    probe_at: i64,
    probe_error: String,
    mc_version: String,
    players_online: Option<u32>,
    players_max: Option<u32>,
    conns: u64,
    total_conns: u64,
    rej_quota: u64,
    rej_limit: u64,
    up_bytes: u64,
    down_bytes: u64,
    month_key: String,
    month_up: u64,
    month_down: u64,
    last_error: String,
}

struct Mgr {
    data_dir: PathBuf,
    live: Mutex<HashMap<String, Live>>,
    srv: Mutex<SrvState>,
}

static MGR: OnceLock<Arc<Mgr>> = OnceLock::new();

struct Worker {
    key: String,
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

/// 守护启动时调用：启动隧道总管线程（每 2 秒对照 tunnels.toml 增删/重启工作线程）。
pub fn start(data_dir: &Path) {
    if MGR.get().is_some() {
        return;
    }
    let mgr = Arc::new(Mgr { data_dir: data_dir.to_path_buf(), live: Mutex::new(HashMap::new()), srv: Mutex::new(SrvState::default()) });
    if MGR.set(mgr.clone()).is_err() {
        return;
    }
    let mgr2 = mgr.clone();
    thread::spawn(move || supervisor_loop(mgr));
    thread::spawn(move || srv_loop(mgr2));
}

fn supervisor_loop(mgr: Arc<Mgr>) {
    let mut workers: HashMap<String, Worker> = HashMap::new();
    loop {
        thread::sleep(Duration::from_secs(2));
        let tunnels = match load_file(&mgr.data_dir) {
            Ok(t) => t,
            Err(e) => {
                crate::supervisor::log_daemon(&mgr.data_dir, &format!("[tunnels] 配置读取失败：{e}"));
                continue;
            }
        };
        let mut ports: HashMap<String, u16> = HashMap::new();
        for item in vinenode_core::load_services(&mgr.data_dir).into_iter().flatten() {
            if let Some(p) = item.health.port {
                ports.insert(item.id, p);
            }
        }
        // 需要的 worker 列表：id -> (key, cfg, target_port)
        let mut wanted: HashMap<String, (String, Tunnel, u16)> = HashMap::new();
        for t in tunnels {
            if t.id.trim().is_empty() {
                continue;
            }
            let target_port = if t.target_port > 0 { t.target_port } else { *ports.get(&t.service).unwrap_or(&0) };
            let key = format!("{:?}|{target_port}", t);
            wanted.insert(t.id.clone(), (key, t, target_port));
        }
        // 去掉已删除或配置有变化的
        let ids: Vec<String> = workers.keys().cloned().collect();
        for id in ids {
            let stale = match wanted.get(&id) {
                Some((k, _, _)) => workers.get(&id).map(|w| &w.key != k).unwrap_or(true),
                None => true,
            };
            if stale {
                if let Some(mut w) = workers.remove(&id) {
                    w.stop.store(true, Ordering::Relaxed);
                    if let Some(j) = w.join.take() {
                        let _ = j.join();
                    }
                }
                mgr.live.lock().unwrap().remove(&id);
            }
        }
        // 新增
        for (id, (key, cfg, target_port)) in wanted {
            if workers.contains_key(&id) {
                continue;
            }
            let live = Live {
                cfg: cfg.clone(),
                target_port,
                proc_pid: None,
                proc_ok: false,
                proc_restarts: 0,
                proxy_ok: false,
                proxy_error: String::new(),
                remote_ok: false,
                latency_ms: None,
                probe_at: 0,
                probe_error: String::new(),
                mc_version: String::new(),
                players_online: None,
                players_max: None,
                conns: 0,
                total_conns: 0,
                rej_quota: 0,
                rej_limit: 0,
                up_bytes: 0,
                down_bytes: 0,
                month_key: month_key(),
                month_up: 0,
                month_down: 0,
                last_error: String::new(),
            };
            mgr.live.lock().unwrap().insert(id.clone(), live);
            let stop = Arc::new(AtomicBool::new(false));
            let data_dir = mgr.data_dir.clone();
            let mgr2 = mgr.clone();
            let stop2 = stop.clone();
            let tid = id.clone();
            let join = thread::spawn(move || worker_loop(tid, cfg, target_port, data_dir, mgr2, stop2));
            workers.insert(id, Worker { key, stop, join: Some(join) });
        }
    }
}

fn set_live(mgr: &Mgr, id: &str, f: impl FnOnce(&mut Live)) {
    if let Some(l) = mgr.live.lock().unwrap().get_mut(id) {
        f(l);
    }
}

fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    let mut has = false;
    for ch in s.chars() {
        match ch {
            '"' => {
                in_q = !in_q;
                has = true;
            }
            c if c.is_whitespace() && !in_q => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

fn spawn_tunnel_proc(t: &Tunnel, data_dir: &Path) -> Result<Child, String> {
    let exe = t.exe.trim();
    if exe.is_empty() {
        return Err("未配置隧道客户端程序".into());
    }
    let _ = std::fs::create_dir_all(data_dir.join("logs"));
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("logs").join(format!("tunnel-{}.log", t.id)))
        .ok();
    let mut cmd = Command::new(exe);
    cmd.args(split_args(&t.args));
    if !t.workdir.trim().is_empty() && Path::new(t.workdir.trim()).is_dir() {
        cmd.current_dir(t.workdir.trim());
    }
    cmd.stdin(Stdio::null());
    match log {
        Some(f) => {
            let f2 = f.try_clone().map_err(|e| e.to_string())?;
            cmd.stdout(Stdio::from(f)).stderr(Stdio::from(f2));
        }
        None => {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.spawn().map_err(|e| format!("启动 {exe} 失败：{e}"))
}

fn worker_loop(id: String, t: Tunnel, target_port: u16, data_dir: PathBuf, mgr: Arc<Mgr>, stop: Arc<AtomicBool>) {
    let counters = Arc::new(Counters::default());
    let base: Arc<Mutex<(String, u64, u64)>> = Arc::new(Mutex::new(stats_base(&data_dir, &id)));
    let mut child: Option<Child> = None;
    let mut proxy: Option<ProxyHandle> = None;
    let mut last_proc_spawn: Option<Instant> = None;
    let mut last_proxy_try: Option<Instant> = None;
    let mut last_probe: Option<Instant> = None;
    let mut last_flush: Option<Instant> = None;
    let mut was_remote_ok = false;
    let limiter_up = if t.bandwidth_kbps > 0 { Some(Limiter::new(t.bandwidth_kbps)) } else { None };
    let limiter_down = if t.bandwidth_kbps > 0 { Some(Limiter::new(t.bandwidth_kbps)) } else { None };
    let quota_bytes = if t.quota_gb > 0.0 { (t.quota_gb * 1024.0 * 1024.0 * 1024.0) as u64 } else { 0 };

    while !stop.load(Ordering::Relaxed) {
        // ---- 1. 隧道客户端进程 ----
        if t.enabled && !t.exe.trim().is_empty() {
            if let Some(c) = child.as_mut() {
                match c.try_wait() {
                    Ok(Some(st)) => {
                        crate::supervisor::log_daemon(&data_dir, &format!("[tunnel:{id}] 隧道客户端退出（{st}），{} 秒后重新拉起", PROC_RETRY.as_secs()));
                        set_live(&mgr, &id, |l| {
                            l.proc_ok = false;
                            l.proc_pid = None;
                            l.last_error = format!("隧道客户端退出（{st}）");
                        });
                        child = None;
                    }
                    Ok(None) => {
                        let pid = c.id();
                        set_live(&mgr, &id, |l| {
                            l.proc_ok = true;
                            l.proc_pid = Some(pid);
                        });
                    }
                    Err(_) => {}
                }
            }
            if child.is_none() && last_proc_spawn.map(|x| x.elapsed() >= PROC_RETRY).unwrap_or(true) {
                last_proc_spawn = Some(Instant::now());
                match spawn_tunnel_proc(&t, &data_dir) {
                    Ok(c) => {
                        let pid = c.id();
                        crate::supervisor::log_daemon(&data_dir, &format!("[tunnel:{id}] 已启动隧道客户端 pid={pid}"));
                        child = Some(c);
                        set_live(&mgr, &id, |l| {
                            l.proc_ok = true;
                            l.proc_pid = Some(pid);
                            l.proc_restarts += 1;
                            l.last_error.clear();
                        });
                    }
                    Err(e) => {
                        crate::supervisor::log_daemon(&data_dir, &format!("[tunnel:{id}] {e}"));
                        set_live(&mgr, &id, |l| {
                            l.proc_ok = false;
                            l.proc_pid = None;
                            l.last_error = e;
                        });
                    }
                }
            }
        } else if child.is_some() {
            if let Some(mut c) = child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            set_live(&mgr, &id, |l| {
                l.proc_ok = false;
                l.proc_pid = None;
            });
        }

        // ---- 2. 本地入口代理 ----
        if t.enabled && t.local_port != 0 && target_port != 0 {
            if proxy.is_none() && last_proxy_try.map(|x| x.elapsed() >= PROXY_RETRY).unwrap_or(true) {
                last_proxy_try = Some(Instant::now());
                match spawn_proxy(t.local_port, target_port, counters.clone(), base.clone(), quota_bytes, t.max_conns, limiter_up.clone(), limiter_down.clone(), stop.clone()) {
                    Ok(h) => {
                        proxy = Some(h);
                        set_live(&mgr, &id, |l| {
                            l.proxy_ok = true;
                            l.proxy_error.clear();
                        });
                    }
                    Err(e) => {
                        set_live(&mgr, &id, |l| {
                            l.proxy_ok = false;
                            l.proxy_error = e;
                        });
                    }
                }
            }
        } else if proxy.is_some() {
            proxy = None;
            set_live(&mgr, &id, |l| {
                l.proxy_ok = false;
                l.proxy_error.clear();
            });
        }

        // ---- 3. 远端健康探测（MC Server List Ping） ----
        if t.enabled && !t.remote_host.trim().is_empty() && t.remote_port != 0 && last_probe.map(|x| x.elapsed() >= PROBE_INTERVAL).unwrap_or(true) {
            last_probe = Some(Instant::now());
            let res = mc_ping(t.remote_host.trim(), t.remote_port, Duration::from_millis(3500));
            let now = Local::now().timestamp();
            match res {
                Ok((lat, ver, online, max)) => {
                    if !was_remote_ok {
                        crate::supervisor::log_daemon(&data_dir, &format!("[tunnel:{id}] 远端可达 延迟 {lat}ms"));
                    }
                    was_remote_ok = true;
                    set_live(&mgr, &id, |l| {
                        l.remote_ok = true;
                        l.latency_ms = Some(lat);
                        l.probe_at = now;
                        l.probe_error.clear();
                        l.mc_version = ver;
                        l.players_online = online;
                        l.players_max = max;
                    });
                }
                Err(e) => {
                    if was_remote_ok || last_probe.map(|x| x.elapsed() >= PROBE_INTERVAL).unwrap_or(true) {
                        crate::supervisor::log_daemon(&data_dir, &format!("[tunnel:{id}] 远端不可用：{e}"));
                    }
                    was_remote_ok = false;
                    set_live(&mgr, &id, |l| {
                        l.remote_ok = false;
                        l.latency_ms = None;
                        l.probe_at = now;
                        l.probe_error = e;
                        l.players_online = None;
                        l.players_max = None;
                        l.mc_version.clear();
                    });
                }
            }
        }

        // ---- 4. 同步计数与月度统计 ----
        let up = counters.up.load(Ordering::Relaxed);
        let down = counters.down.load(Ordering::Relaxed);
        {
            let mut b = base.lock().unwrap();
            let mk = month_key();
            if b.0 != mk {
                b.0 = mk;
                b.1 = 0;
                b.2 = 0;
            }
            let (mkey, mup, mdown) = (b.0.clone(), b.1 + up, b.2 + down);
            set_live(&mgr, &id, |l| {
                l.conns = counters.conns.load(Ordering::Relaxed);
                l.total_conns = counters.total.load(Ordering::Relaxed);
                l.rej_quota = counters.rej_quota.load(Ordering::Relaxed);
                l.rej_limit = counters.rej_limit.load(Ordering::Relaxed);
                l.up_bytes = up;
                l.down_bytes = down;
                l.month_key = mkey;
                l.month_up = mup;
                l.month_down = mdown;
            });
            if last_flush.map(|x| x.elapsed() >= STATS_FLUSH).unwrap_or(true) {
                last_flush = Some(Instant::now());
                write_stats_entry(&data_dir, &id, &b.0, b.1 + up, b.2 + down);
            }
        }
        thread::sleep(Duration::from_millis(800));
    }

    // ---- 清理 ----
    drop(proxy.take());
    if let Some(mut c) = child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    {
        let b = base.lock().unwrap();
        write_stats_entry(&data_dir, &id, &b.0, b.1 + counters.up.load(Ordering::Relaxed), b.2 + counters.down.load(Ordering::Relaxed));
    }
}

// ---------- 本地入口代理 ----------

struct Limiter {
    rate: f64,
    state: Mutex<(f64, Instant)>,
}

impl Limiter {
    fn new(kbps: u32) -> Arc<Self> {
        let rate = (kbps as f64) * 125.0; // kbit/s -> bytes/s
        Arc::new(Self { rate, state: Mutex::new((rate, Instant::now())) })
    }
    fn consume(&self, mut need: f64) {
        while need > 0.0 {
            let wait = {
                let mut s = self.state.lock().unwrap();
                let now = Instant::now();
                let dt = now.duration_since(s.1).as_secs_f64();
                s.1 = now;
                s.0 = (s.0 + dt * self.rate).min(self.rate.max(need));
                if s.0 >= need {
                    s.0 -= need;
                    return;
                }
                // 先取走已攒的令牌，剩余部分等下一轮补足，避免进度被清零
                need -= s.0;
                s.0 = 0.0;
                (need / self.rate).min(0.3)
            };
            thread::sleep(Duration::from_secs_f64(wait.max(0.005)));
        }
    }
}

struct ProxyHandle {
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_proxy(
    listen: u16,
    target: u16,
    counters: Arc<Counters>,
    base: Arc<Mutex<(String, u64, u64)>>,
    quota_bytes: u64,
    max_conns: u32,
    limiter_up: Option<Arc<Limiter>>,
    limiter_down: Option<Arc<Limiter>>,
    stop: Arc<AtomicBool>,
) -> Result<ProxyHandle, String> {
    let listener = TcpListener::bind(("127.0.0.1", listen)).map_err(|e| format!("监听 127.0.0.1:{listen} 失败：{e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let shut = stop.clone();
    let accept_stop = stop.clone();
    let join = thread::spawn(move || loop {
        if shut.load(Ordering::Relaxed) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                let counters = counters.clone();
                let base = base.clone();
                let lim_up = limiter_up.clone();
                let lim_down = limiter_down.clone();
                let stop2 = accept_stop.clone();
                thread::spawn(move || handle_conn(stream, target, counters, base, quota_bytes, max_conns, lim_up, lim_down, stop2));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(120)),
            Err(_) => thread::sleep(Duration::from_millis(200)),
        }
    });
    Ok(ProxyHandle { stop, join: Some(join) })
}

#[allow(clippy::too_many_arguments)]
fn handle_conn(
    client: TcpStream,
    target: u16,
    counters: Arc<Counters>,
    base: Arc<Mutex<(String, u64, u64)>>,
    quota_bytes: u64,
    max_conns: u32,
    limiter_up: Option<Arc<Limiter>>,
    limiter_down: Option<Arc<Limiter>>,
    stop: Arc<AtomicBool>,
) {
    // 配额与连接数上限：超了直接拒绝新连接
    if max_conns > 0 && counters.conns.load(Ordering::Relaxed) >= max_conns as u64 {
        counters.rej_limit.fetch_add(1, Ordering::Relaxed);
        let _ = client.shutdown(Shutdown::Both);
        return;
    }
    if quota_bytes > 0 {
        let (bu, bd) = {
            let b = base.lock().unwrap();
            (b.1, b.2)
        };
        let used = bu + bd + counters.up.load(Ordering::Relaxed) + counters.down.load(Ordering::Relaxed);
        if used >= quota_bytes {
            counters.rej_quota.fetch_add(1, Ordering::Relaxed);
            let _ = client.shutdown(Shutdown::Both);
            return;
        }
    }
    counters.conns.fetch_add(1, Ordering::Relaxed);
    counters.total.fetch_add(1, Ordering::Relaxed);
    let addr = SocketAddr::from(([127, 0, 0, 1], target));
    let server = match TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
        Ok(s) => s,
        Err(_) => {
            counters.conns.fetch_sub(1, Ordering::Relaxed);
            let _ = client.shutdown(Shutdown::Both);
            return;
        }
    };
    let _ = server.set_nodelay(true);
    let (c1, c2) = match (client.try_clone(), server.try_clone()) {
        (Ok(a), Ok(b)) => (a, b),
        _ => {
            counters.conns.fetch_sub(1, Ordering::Relaxed);
            return;
        }
    };
    // 上行：玩家 → 服务端
    let up_c = counters.clone();
    let up_lim = limiter_up;
    let up_stop = stop.clone();
    let t_up = thread::spawn(move || pump(client, server, up_c, true, up_lim, up_stop));
    // 下行：服务端 → 玩家
    let down_c = counters.clone();
    pump(c2, c1, down_c, false, limiter_down, stop);
    let _ = t_up.join();
    counters.conns.fetch_sub(1, Ordering::Relaxed);
}

fn pump(mut src: TcpStream, mut dst: TcpStream, counters: Arc<Counters>, dir_up: bool, limiter: Option<Arc<Limiter>>, stop: Arc<AtomicBool>) {
    let counter = if dir_up { &counters.up } else { &counters.down };
    let _ = src.set_read_timeout(Some(Duration::from_millis(500)));
    let mut buf = [0u8; 4096];
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(l) = &limiter {
                    l.consume(n as f64);
                }
                if dst.write_all(&buf[..n]).is_err() {
                    break;
                }
                counter.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => continue,
            Err(_) => break,
        }
    }
    let _ = dst.shutdown(Shutdown::Write);
}

// ---------- MC Server List Ping ----------

fn write_varint(buf: &mut Vec<u8>, v: i32) {
    let mut u = v as u32;
    loop {
        let mut b = (u & 0x7f) as u8;
        u >>= 7;
        if u != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if u == 0 {
            break;
        }
    }
}

fn read_varint<R: Read>(r: &mut R) -> Result<i32, String> {
    let mut num: i32 = 0;
    let mut shift = 0;
    loop {
        let mut b = [0u8; 1];
        r.read_exact(&mut b).map_err(|e| e.to_string())?;
        let byte = b[0];
        num |= ((byte & 0x7f) as i32) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 35 {
            return Err("varint 过长".into());
        }
    }
    Ok(num)
}

/// 经远端地址做一次 MC 状态查询，返回 (延迟 ms, 版本名, 在线人数, 上限)。
fn mc_ping(host: &str, port: u16, timeout: Duration) -> Result<(u32, String, Option<u32>, Option<u32>), String> {
    let t0 = Instant::now();
    let addr = (host, port).to_socket_addrs().map_err(|e| format!("解析 {host} 失败：{e}"))?.next().ok_or_else(|| format!("解析不到 {host}"))?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("连接 {host}:{port} 失败：{e}"))?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let _ = s.set_nodelay(true);
    // handshake：packet id 0，协议版本 -1，地址，端口，next state = 1（status）
    let mut inner: Vec<u8> = Vec::new();
    write_varint(&mut inner, 0x00);
    write_varint(&mut inner, -1);
    write_varint(&mut inner, host.len() as i32);
    inner.extend_from_slice(host.as_bytes());
    inner.extend_from_slice(&port.to_be_bytes());
    write_varint(&mut inner, 1);
    let mut out: Vec<u8> = Vec::new();
    write_varint(&mut out, inner.len() as i32);
    out.extend_from_slice(&inner);
    // status request
    out.extend_from_slice(&[0x01, 0x00]);
    s.write_all(&out).map_err(|e| format!("发送握手失败：{e}"))?;
    let len = read_varint(&mut s).map_err(|e| format!("读取响应长度失败：{e}"))?;
    if !(0..=2_097_152).contains(&len) {
        return Err(format!("响应长度异常：{len}"));
    }
    let mut buf = vec![0u8; len as usize];
    s.read_exact(&mut buf).map_err(|e| format!("读取响应失败：{e}"))?;
    let latency = t0.elapsed().as_millis().min(u32::MAX as u128) as u32;
    let mut cur = std::io::Cursor::new(&buf[..]);
    let _pid = read_varint(&mut cur).map_err(|e| format!("解析包 id 失败：{e}"))?;
    let slen = read_varint(&mut cur).map_err(|e| format!("解析字符串长度失败：{e}"))?;
    let start = cur.position() as usize;
    let end = start.saturating_add(slen.max(0) as usize).min(buf.len());
    let text = String::from_utf8_lossy(&buf[start..end]);
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析状态 JSON 失败：{e}"))?;
    let ver = v["version"]["name"].as_str().unwrap_or("").to_string();
    let online = v["players"]["online"].as_u64().map(|x| x as u32);
    let max = v["players"]["max"].as_u64().map(|x| x as u32);
    Ok((latency, ver, online, max))
}

// ---------- 对外：配置读写（IPC 调用） ----------

fn validate(tunnels: &mut Vec<Tunnel>, data_dir: &Path, mut t: Tunnel) -> Result<Tunnel, String> {
    t.name = t.name.trim().to_string();
    if t.name.is_empty() {
        t.name = "未命名隧道".into();
    }
    if t.id.trim().is_empty() {
        t.id = format!("tun-{}", Local::now().timestamp());
    }
    t.id = t.id.trim().to_string();
    if !t.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("隧道 ID 只能包含字母、数字、- 和 _".into());
    }
    t.provider = t.provider.trim().to_string();
    t.service = t.service.trim().to_string();
    t.remote_host = t.remote_host.trim().to_string();
    t.exe = t.exe.trim().to_string();
    t.args = t.args.trim().to_string();
    t.workdir = t.workdir.trim().to_string();
    if t.local_port == 0 {
        return Err("本机入口端口不能为 0".into());
    }
    if t.remote_port == 0 {
        return Err("远端端口不能为 0（供应商分配的对外端口）".into());
    }
    if t.remote_host.is_empty() {
        return Err("远端主机不能为空（供应商给的节点域名或 IP）".into());
    }
    if t.bandwidth_kbps > 1_000_000 {
        return Err("带宽上限过大（单位 kbps，0 表示不限）".into());
    }
    if t.quota_gb < 0.0 || t.quota_gb > 1_000_000.0 {
        return Err("月流量配额不合法".into());
    }
    // 入口端口不能与目标服务端口相同，也不能和其他隧道重复
    let target = if t.target_port > 0 {
        t.target_port
    } else {
        vinenode_core::load_services(data_dir)
            .into_iter()
            .flatten()
            .find(|c| c.id == t.service)
            .and_then(|c| c.health.port)
            .unwrap_or(0)
    };
    if target != 0 && t.local_port == target {
        return Err(format!("本机入口端口不能和 {} 的服务端口（{target}）相同，换一个如 25571", t.service));
    }
    for o in tunnels.iter() {
        if o.id != t.id && o.local_port == t.local_port {
            return Err(format!("本机入口端口 {} 已被隧道「{}」占用", t.local_port, o.name));
        }
    }
    if let Some(pos) = tunnels.iter().position(|o| o.id == t.id) {
        tunnels[pos] = t.clone();
    } else {
        tunnels.push(t.clone());
    }
    Ok(t)
}

pub fn save_tunnel(data_dir: &Path, value: Value) -> Result<Value, String> {
    let mut tunnels = load_file(data_dir)?;
    let t: Tunnel = serde_json::from_value(value).map_err(|e| format!("隧道参数不合法：{e}"))?;
    let saved = validate(&mut tunnels, data_dir, t)?;
    save_file(data_dir, &tunnels)?;
    Ok(json!({"tunnel": saved, "tunnels": tunnels}))
}

pub fn delete_tunnel(data_dir: &Path, id: &str) -> Result<Value, String> {
    let mut tunnels = load_file(data_dir)?;
    let before = tunnels.len();
    tunnels.retain(|t| t.id != id);
    if tunnels.len() == before {
        return Err(format!("找不到隧道 '{id}'"));
    }
    save_file(data_dir, &tunnels)?;
    Ok(json!({"id": id, "deleted": true}))
}

pub fn toggle_tunnel(data_dir: &Path, id: &str, enabled: bool) -> Result<Value, String> {
    let mut tunnels = load_file(data_dir)?;
    let Some(t) = tunnels.iter_mut().find(|t| t.id == id) else {
        return Err(format!("找不到隧道 '{id}'"));
    };
    t.enabled = enabled;
    save_file(data_dir, &tunnels)?;
    Ok(json!({"id": id, "enabled": enabled}))
}

// ---------- 对外：状态 ----------

fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

fn live_json(l: &Live, monthly: &Value) -> Value {
    let state = if !l.cfg.enabled {
        "stopped"
    } else if !l.remote_ok {
        "down"
    } else if l.cfg.exe.trim().is_empty() || l.proc_ok {
        if l.proxy_ok { "up" } else { "degraded" }
    } else {
        "starting"
    };
    let used = l.month_up + l.month_down;
    let quota_bytes = if l.cfg.quota_gb > 0.0 { (l.cfg.quota_gb * 1024.0 * 1024.0 * 1024.0) as u64 } else { 0 };
    let mut cfg = serde_json::to_value(&l.cfg).unwrap_or_else(|_| json!({}));
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert("target_port".into(), json!(l.target_port));
    }
    let _ = monthly;
    json!({
        "id": l.cfg.id,
        "name": l.cfg.name,
        "provider": l.cfg.provider,
        "region": l.cfg.region,
        "enabled": l.cfg.enabled,
        "service": l.cfg.service,
        "target_port": l.target_port,
        "local_port": l.cfg.local_port,
        "remote_host": l.cfg.remote_host,
        "remote_port": l.cfg.remote_port,
        "exe": l.cfg.exe,
        "args": l.cfg.args,
        "workdir": l.cfg.workdir,
        "bandwidth_kbps": l.cfg.bandwidth_kbps,
        "quota_gb": l.cfg.quota_gb,
        "max_conns": l.cfg.max_conns,
        "weight": l.cfg.weight,
        "srv": l.cfg.srv,
        "note": l.cfg.note,
        "state": state,
        "proc_ok": l.proc_ok,
        "proc_pid": l.proc_pid,
        "proc_restarts": l.proc_restarts,
        "proxy_ok": l.proxy_ok,
        "proxy_error": l.proxy_error,
        "remote_ok": l.remote_ok,
        "latency_ms": l.latency_ms,
        "probe_at": l.probe_at,
        "probe_error": l.probe_error,
        "mc_version": l.mc_version,
        "players_online": l.players_online,
        "players_max": l.players_max,
        "conns": l.conns,
        "total_conns": l.total_conns,
        "rej_quota": l.rej_quota,
        "rej_limit": l.rej_limit,
        "up_bytes": l.up_bytes,
        "down_bytes": l.down_bytes,
        "month_key": l.month_key,
        "month_up": l.month_up,
        "month_down": l.month_down,
        "month_total": used,
        "month_total_label": fmt_bytes(used),
        "quota_bytes": quota_bytes,
        "quota_used_ratio": if quota_bytes > 0 { (used as f64 / quota_bytes as f64).min(1.0) } else { 0.0 },
        "last_error": l.last_error,
        "config": cfg,
    })
}

pub fn status(data_dir: &Path) -> Value {
    let (tunnels, err) = match load_file(data_dir) {
        Ok(t) => (t, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    let order: Vec<String> = tunnels.iter().map(|t| t.id.clone()).collect();
    let mut list: Vec<Value> = Vec::new();
    if let Some(mgr) = MGR.get() {
        let map = mgr.live.lock().unwrap();
        for id in &order {
            if let Some(l) = map.get(id) {
                list.push(live_json(l, &Value::Null));
            }
        }
        // 配置里没有、但还在跑的（一般是被删掉前的瞬间），也列出来
        for (id, l) in map.iter() {
            if !order.contains(id) {
                list.push(live_json(l, &Value::Null));
            }
        }
    } else {
        // 还没启动总管（极少见）：只回配置
        for t in &tunnels {
            let mut obj = serde_json::to_value(t).unwrap_or_else(|_| json!({}));
            if let Some(m) = obj.as_object_mut() {
                m.insert("state".into(), json!(if t.enabled { "starting" } else { "stopped" }));
                m.insert("target_port".into(), json!(t.target_port));
            }
            list.push(obj);
        }
    }
    json!({
        "config_file": config_path(data_dir).display().to_string(),
        "stats_file": stats_path(data_dir).display().to_string(),
        "tunnels": list,
        "count": list.len(),
        "srv": srv_status_json(data_dir),
        "error": err,
    })
}

// ---------- 多洞 SRV 自动调度（Cloudflare） ----------
//
// 开启后，vined 每 5 秒看一遍各隧道健康状态，把「在线且参与调度、未超配额」的隧道
// 写成 `_minecraft._tcp.<mc>` 下的多条 SRV 记录（TTL 60 秒，优先级 10，权重取隧道 weight）；
// 某个洞掉线 / 被停用 / 配额用到 90% 就把它从 SRV 里摘掉，恢复后再加回来。

const SRV_TTL: u32 = 60;
const SRV_TICK: Duration = Duration::from_secs(5);
const SRV_CHANGE_MIN_GAP: Duration = Duration::from_secs(20);
const SRV_RESYNC: Duration = Duration::from_secs(300);
const SRV_QUOTA_CUTOFF: f64 = 0.9;

struct SrvState {
    last_try: Option<Instant>,
    last_ok_at: i64,
    last_ok: bool,
    message: String,
    error: String,
    applied_fp: String,
    desired: Vec<Value>,
    records: Vec<Value>,
}

impl Default for SrvState {
    fn default() -> Self {
        Self { last_try: None, last_ok_at: 0, last_ok: false, message: String::new(), error: String::new(), applied_fp: String::new(), desired: Vec::new(), records: Vec::new() }
    }
}

fn compute_srv_desired(mgr: &Mgr) -> (String, Vec<Value>) {
    let tunnels = load_file(&mgr.data_dir).unwrap_or_default();
    let live_map = mgr.live.lock().unwrap().clone();
    let mut out: Vec<Value> = Vec::new();
    for t in &tunnels {
        if !t.srv || !t.enabled || t.weight == 0 || t.remote_host.trim().is_empty() || t.remote_port == 0 {
            continue;
        }
        let Some(l) = live_map.get(&t.id) else { continue };
        let up = l.remote_ok && (l.cfg.exe.trim().is_empty() || l.proc_ok) && l.proxy_ok;
        if !up {
            continue;
        }
        if t.quota_gb > 0.0 {
            let qb = (t.quota_gb * 1024.0 * 1024.0 * 1024.0) as u64;
            if qb > 0 && (l.month_up + l.month_down) as f64 / qb as f64 >= SRV_QUOTA_CUTOFF {
                continue;
            }
        }
        out.push(json!({
            "tunnel_id": t.id,
            "tunnel": t.name,
            "target": t.remote_host.trim(),
            "port": t.remote_port,
            "priority": 10,
            "weight": t.weight,
        }));
    }
    out.sort_by(|a, b| (a["target"].as_str(), a["port"].as_u64()).cmp(&(b["target"].as_str(), b["port"].as_u64())));
    let fp = out
        .iter()
        .map(|r| format!("{}:{}#{}", r["target"].as_str().unwrap_or(""), r["port"], r["weight"]))
        .collect::<Vec<_>>()
        .join("|");
    (fp, out)
}

fn srv_loop(mgr: Arc<Mgr>) {
    loop {
        thread::sleep(SRV_TICK);
        let net = crate::network::load_or_init(&mgr.data_dir);
        if !net.srv_auto {
            continue;
        }
        let (fp, desired) = compute_srv_desired(&mgr);
        {
            let mut st = mgr.srv.lock().unwrap();
            st.desired = desired.clone();
            if desired.is_empty() {
                // 全部洞都不在线：保留现有 SRV，不去删玩家可能还在用的记录
                if st.error != "当前没有可用隧道，已保留现有 SRV 记录" {
                    st.error = "当前没有可用隧道，已保留现有 SRV 记录".into();
                }
                continue;
            }
            let changed = fp != st.applied_fp;
            let due = st.last_try.map(|t| t.elapsed() >= SRV_CHANGE_MIN_GAP).unwrap_or(true);
            let resync = st.last_try.map(|t| t.elapsed() >= SRV_RESYNC).unwrap_or(true);
            if !((changed && due) || (resync && due)) {
                continue;
            }
            st.last_try = Some(Instant::now());
        }
        let res = sync_srv_records(&mgr.data_dir, &desired);
        let mut st = mgr.srv.lock().unwrap();
        match res {
            Ok(v) => {
                let msg = v["message"].as_str().unwrap_or("").to_string();
                let changed = v["changed"].as_bool() == Some(true);
                st.last_ok_at = Local::now().timestamp();
                st.last_ok = true;
                st.message = msg.clone();
                st.error.clear();
                st.applied_fp = fp;
                if let Some(a) = v["records"].as_array() {
                    st.records = a.clone();
                }
                drop(st);
                if changed {
                    crate::supervisor::log_daemon(&mgr.data_dir, &format!("[srv] {msg}"));
                    crate::supervisor::audit(&mgr.data_dir, "network", &format!("srv auto sync: {msg}"));
                }
            }
            Err(e) => {
                st.last_ok_at = Local::now().timestamp();
                st.last_ok = false;
                st.error = e.clone();
                drop(st);
                crate::supervisor::log_daemon(&mgr.data_dir, &format!("[srv] 同步失败：{e}"));
            }
        }
    }
}

fn sync_srv_records(data_dir: &Path, desired: &[Value]) -> Result<Value, String> {
    let cfg = crate::network::load_or_init(data_dir);
    if cfg.srv_name.trim().is_empty() {
        return Err("network.toml 里还没填 SRV 记录名（srv_name，例如 _minecraft._tcp.mc）".into());
    }
    let want = crate::network::fqdn(&cfg, &cfg.srv_name);
    let list_path = format!("/zones/{}/dns_records?per_page=100&type=SRV&name={want}", cfg.zone_id);
    let rec = crate::network::cf_call(&cfg, "GET", &list_path, None)?;
    let mut existing: Vec<Value> = crate::network::simplify_records(&rec)
        .into_iter()
        .filter(|r| r["type"] == "SRV" && crate::network::norm(r["name"].as_str().unwrap_or("")) == want)
        .collect();
    let domain = crate::network::norm(&cfg.domain);
    let relative = want.trim_end_matches(&format!(".{domain}")).to_string();
    let mut created = 0u32;
    let mut updated = 0u32;
    let mut deleted = 0u32;
    let mut kept: Vec<String> = Vec::new();
    for d in desired {
        let target = d["target"].as_str().unwrap_or("").trim().to_string();
        let port = d["port"].as_u64().unwrap_or(0);
        if target.is_empty() || port == 0 || port > 65535 {
            continue;
        }
        let priority = d["priority"].as_u64().unwrap_or(10);
        let weight = d["weight"].as_u64().unwrap_or(1).max(1);
        let data = json!({"type": 1, "priority": priority, "weight": weight, "port": port, "target": target});
        let pos = existing.iter().position(|r| {
            let id = r["id"].as_str().unwrap_or("").to_string();
            !kept.contains(&id) && r["port"].as_u64() == Some(port) && crate::network::norm(r["target"].as_str().unwrap_or("")) == crate::network::norm(&target)
        });
        match pos {
            Some(i) => {
                let r = &existing[i];
                let id = r["id"].as_str().unwrap_or("").to_string();
                let same = r["priority"].as_u64() == Some(priority) && r["weight"].as_u64() == Some(weight) && r["ttl"].as_u64() == Some(SRV_TTL as u64);
                if !same {
                    crate::network::cf_call(
                        &cfg,
                        "PATCH",
                        &format!("/zones/{}/dns_records/{id}", cfg.zone_id),
                        Some(json!({"type": "SRV", "name": want, "data": data, "ttl": SRV_TTL})),
                    )?;
                    updated += 1;
                }
                kept.push(id);
            }
            None => {
                let c = crate::network::cf_call(
                    &cfg,
                    "POST",
                    &format!("/zones/{}/dns_records", cfg.zone_id),
                    Some(json!({"type": "SRV", "name": relative, "data": data, "ttl": SRV_TTL})),
                )?;
                let id = c["result"]["id"].as_str().unwrap_or("").to_string();
                if !id.is_empty() {
                    kept.push(id.clone());
                    existing.push(json!({"id": id, "name": want, "type": "SRV", "ttl": SRV_TTL, "priority": priority, "weight": weight, "port": port, "target": target}));
                }
                created += 1;
            }
        }
    }
    // 同名但不在期望列表里的记录删掉（它们由 vined 统一管理）
    for r in existing.iter() {
        let id = r["id"].as_str().unwrap_or("").to_string();
        if id.is_empty() || kept.contains(&id) {
            continue;
        }
        crate::network::cf_call(&cfg, "DELETE", &format!("/zones/{}/dns_records/{id}", cfg.zone_id), None)?;
        deleted += 1;
    }
    let changed = created + updated + deleted > 0;
    let rec2 = crate::network::cf_call(&cfg, "GET", &list_path, None)?;
    let records: Vec<Value> = crate::network::simplify_records(&rec2)
        .into_iter()
        .filter(|r| r["type"] == "SRV" && crate::network::norm(r["name"].as_str().unwrap_or("")) == want)
        .collect();
    let count = desired.len();
    let msg = if changed {
        format!("SRV 已同步为 {count} 条：新增 {created}、更新 {updated}、删除 {deleted}")
    } else {
        format!("SRV 已是最新：{count} 条记录")
    };
    Ok(json!({"changed": changed, "created": created, "updated": updated, "deleted": deleted, "count": count, "name": want, "message": msg, "records": records}))
}

/// 供「多洞穿透」状态接口返回的 SRV 调度信息。
pub fn srv_status_json(data_dir: &Path) -> Value {
    let cfg = crate::network::load_or_init(data_dir);
    let want = if cfg.srv_name.trim().is_empty() { String::new() } else { crate::network::fqdn(&cfg, &cfg.srv_name) };
    let (records, desired, last_ok_at, last_ok, message, error) = match MGR.get() {
        Some(mgr) => {
            let st = mgr.srv.lock().unwrap();
            (st.records.clone(), st.desired.clone(), st.last_ok_at, st.last_ok, st.message.clone(), st.error.clone())
        }
        None => (Vec::new(), Vec::new(), 0i64, false, String::new(), String::new()),
    };
    json!({
        "enabled": cfg.srv_auto,
        "name": want,
        "ttl": SRV_TTL,
        "quota_cutoff": SRV_QUOTA_CUTOFF,
        "last_ok_at": last_ok_at,
        "last_ok": last_ok,
        "message": message,
        "error": error,
        "records": records,
        "desired": desired,
    })
}

/// 打开 / 关闭多洞 SRV 自动调度（写 network.toml 的 srv_auto）。
pub fn set_srv_auto(data_dir: &Path, enabled: bool) -> Result<Value, String> {
    let cfg = crate::network::apply_patch(data_dir, &json!({"srv_auto": enabled}))?;
    Ok(json!({"enabled": cfg.srv_auto}))
}

/// 立即按当前健康状态同步一次 SRV（需要 Cloudflare 凭据已配置在 network.toml）。
pub fn srv_sync_now(data_dir: &Path) -> Result<Value, String> {
    let mgr = MGR.get().cloned().ok_or("守护尚未启动隧道管理器")?;
    let (fp, desired) = compute_srv_desired(&mgr);
    if desired.is_empty() {
        return Err("当前没有可用的隧道：需要至少一条「隧道在线」、勾选参与 SRV 调度、权重 > 0 且未超过流量配额".into());
    }
    let res = sync_srv_records(data_dir, &desired)?;
    {
        let mut st = mgr.srv.lock().unwrap();
        st.last_try = Some(Instant::now());
        st.last_ok_at = Local::now().timestamp();
        st.last_ok = true;
        st.message = res["message"].as_str().unwrap_or("").to_string();
        st.error.clear();
        st.applied_fp = fp;
        st.desired = desired;
        if let Some(a) = res["records"].as_array() {
            st.records = a.clone();
        }
    }
    let msg = res["message"].as_str().unwrap_or("").to_string();
    Ok(json!({"result": res, "srv": srv_status_json(data_dir), "message": msg}))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_roundtrip() {
        let mut b = Vec::new();
        write_varint(&mut b, -1);
        assert_eq!(b, vec![0xff, 0xff, 0xff, 0xff, 0x0f]);
        let mut c = std::io::Cursor::new(b);
        assert_eq!(read_varint(&mut c).unwrap(), -1);
        let mut b2 = Vec::new();
        write_varint(&mut b2, 300);
        let mut c2 = std::io::Cursor::new(b2);
        assert_eq!(read_varint(&mut c2).unwrap(), 300);
    }

    #[test]
    fn split_args_handles_quotes() {
        let a = split_args(r#"-c "C:\frpc config\a.toml" --flag"#);
        assert_eq!(a, vec!["-c", r"C:\frpc config\a.toml", "--flag"]);
    }
}