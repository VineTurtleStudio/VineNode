#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent, Wry};
use vinenode_daemon::ipc;
use vinenode_daemon::protocol::{Request, Response};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Start `vined.exe daemon` from the same folder as the GUI if it isn't running yet.
fn spawn_daemon() -> bool {
    let Some(exe) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("vined.exe"))) else {
        return false;
    };
    if !exe.is_file() {
        return false;
    }
    std::process::Command::new(&exe)
        .arg("daemon")
        .current_dir(exe.parent().unwrap_or_else(|| std::path::Path::new(".")))
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// Bring the daemon up (at most once every few seconds) and wait until the pipe answers.
fn ensure_daemon_blocking() -> bool {
    static LAST_TRY: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let prev = LAST_TRY.load(Ordering::Relaxed);
    if now.saturating_sub(prev) < 8 {
        std::thread::sleep(Duration::from_millis(600));
        return true;
    }
    LAST_TRY.store(now, Ordering::Relaxed);
    if !spawn_daemon() {
        return false;
    }
    for _ in 0..14 {
        std::thread::sleep(Duration::from_millis(300));
        if tauri::async_runtime::block_on(ipc::call(&Request::Status)).is_ok() {
            return true;
        }
    }
    false
}

/// Single entry point for the UI: forwards a protocol request to `vined` over the local named pipe.
#[tauri::command]
async fn vn(req: Request) -> Response {
    match ipc::call(&req).await {
        Ok(r) => r,
        Err(e) => {
            // Transport failure: the daemon may not be running yet (e.g. launched manually before the logon task).
            if tauri::async_runtime::spawn_blocking(ensure_daemon_blocking).await.unwrap_or(false) {
                if let Ok(r) = ipc::call(&req).await {
                    return r;
                }
            }
            Response::err(e)
        }
    }
}

/// Probe whether something is listening on 127.0.0.1:<port>.
/// Used by the UI to warn before starting a service whose port is already taken
/// (e.g. by an instance started outside VineNode), and to flag stopped services
/// whose port still has a listener.
#[tauri::command]
async fn port_busy(port: u16) -> bool {
    tauri::async_runtime::spawn_blocking(move || {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(350)).is_ok()
    })
    .await
    .unwrap_or(false)
}

#[derive(serde::Serialize)]
struct PortOwner {
    pid: u32,
    name: String,
}

/// 找出 127.0.0.1:<port> 上的监听进程（netstat 拿 PID，tasklist 拿映像名）。
/// 只用于界面提示，不参与任何服务控制。
#[tauri::command]
async fn port_owner(port: u16) -> Option<PortOwner> {
    tauri::async_runtime::spawn_blocking(move || find_port_owner(port)).await.unwrap_or(None)
}

fn find_port_owner(port: u16) -> Option<PortOwner> {
    let net = std::process::Command::new("netstat")
        .args(["-ano", "-p", "TCP"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&net.stdout);
    let suffix = format!(":{port}");
    let mut pid: Option<u32> = None;
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        // Proto  Local Address  Foreign Address  State  PID
        if cols.len() >= 5 && cols[0].eq_ignore_ascii_case("TCP") && cols[1].ends_with(&suffix) && cols[3].eq_ignore_ascii_case("LISTENING") {
            if let Ok(p) = cols[4].parse::<u32>() {
                pid = Some(p);
                break;
            }
        }
    }
    let pid = pid?;
    let tl = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let t = String::from_utf8_lossy(&tl.stdout);
    let name = t
        .lines()
        .next()
        .and_then(|l| l.split("\",\"").next())
        .map(|s| s.trim_matches('"').trim().to_string())
        .filter(|s| !s.is_empty() && !s.contains("No tasks"))
        .unwrap_or_else(|| "未知进程".into());
    Some(PortOwner { pid, name })
}

#[derive(serde::Serialize, Default)]
struct McPing {
    ok: bool,
    /// 服务器地址（127.0.0.1:port），成功时有
    addr: Option<String>,
    version: Option<String>,
    protocol: Option<i64>,
    players_online: Option<u32>,
    players_max: Option<u32>,
    sample: Vec<String>,
    description: Option<String>,
    latency_ms: Option<f64>,
    error: Option<String>,
}

/// Minecraft Server List Ping（Java 版协议）：握手 → 状态请求 → 读 JSON → ping/pong 测延迟。
/// 只连接本机，用于在界面显示在线人数、版本和 MOTD；不经过 vined。
#[tauri::command]
async fn mc_ping(port: u16) -> McPing {
    tauri::async_runtime::spawn_blocking(move || mc_ping_blocking(port, Duration::from_millis(1500)))
        .await
        .unwrap_or_else(|_| McPing { error: Some("探测线程失败".into()), ..Default::default() })
}

fn mc_ping_blocking(port: u16, timeout: Duration) -> McPing {
    match mc_ping_inner(port, timeout) {
        Ok(p) => p,
        Err(e) => McPing { error: Some(e), ..Default::default() },
    }
}

fn mc_ping_inner(port: u16, timeout: Duration) -> Result<McPing, String> {
    use std::io::{Read, Write};
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = std::net::TcpStream::connect_timeout(&addr, timeout).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    // 握手包：id=0x00, protocol, host, port, next_state=1(status)
    let mut body = Vec::new();
    write_varint(&mut body, 0x00);
    write_varint(&mut body, 770);
    let host = b"127.0.0.1";
    write_varint(&mut body, host.len() as i32);
    body.extend_from_slice(host);
    body.extend_from_slice(&port.to_be_bytes());
    write_varint(&mut body, 1);
    let mut out = Vec::new();
    write_varint(&mut out, body.len() as i32);
    out.extend_from_slice(&body);
    // 状态请求：len=1, id=0x00
    out.extend_from_slice(&[0x01, 0x00]);
    stream.write_all(&out).map_err(|e| e.to_string())?;

    let mut r = std::io::BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let _len = read_varint(&mut r).map_err(|e| format!("读取响应失败：{e}"))?;
    let pid = read_varint(&mut r).map_err(|e| format!("读取响应失败：{e}"))?;
    if pid != 0 {
        return Err(format!("意外的包类型 0x{pid:02x}"));
    }
    let jlen = read_varint(&mut r).map_err(|e| format!("读取响应失败：{e}"))?;
    if jlen <= 0 || jlen > 1 << 20 {
        return Err("响应长度异常".into());
    }
    let mut data = vec![0u8; jlen as usize];
    r.read_exact(&mut data).map_err(|e| format!("读取响应失败：{e}"))?;
    let v: serde_json::Value = serde_json::from_slice(&data).map_err(|e| format!("解析响应失败：{e}"))?;

    // ping/pong 测延迟（失败不影响结果）
    let t0 = std::time::Instant::now();
    let mut ping = vec![0x09u8, 0x01];
    ping.extend_from_slice(&t0.elapsed().as_nanos().to_be_bytes());
    let latency_ms = if stream.write_all(&ping).is_ok() {
        let mut hdr = [0u8; 2];
        if r.read_exact(&mut hdr).is_ok() && hdr == [0x09, 0x01] {
            let mut payload = [0u8; 8];
            if r.read_exact(&mut payload).is_ok() {
                // 本机往返常常不到 1ms，保留一位小数才有意义
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                Some((ms * 10.0).round() / 10.0)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let sample = v["players"]["sample"]
        .as_array()
        .map(|a| a.iter().filter_map(|p| p["name"].as_str().map(String::from)).collect())
        .unwrap_or_default();
    Ok(McPing {
        ok: true,
        addr: Some(format!("127.0.0.1:{port}")),
        version: v["version"]["name"].as_str().map(String::from),
        protocol: v["version"]["protocol"].as_i64(),
        players_online: v["players"]["online"].as_u64().map(|x| x as u32),
        players_max: v["players"]["max"].as_u64().map(|x| x as u32),
        sample,
        description: v.get("description").map(|d| strip_mc_codes(&desc_text(d))),
        latency_ms,
        error: None,
    })
}

fn write_varint(buf: &mut Vec<u8>, mut v: i32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if v == 0 {
            break;
        }
    }
}

fn read_varint<R: std::io::Read>(r: &mut R) -> std::io::Result<i32> {
    let mut val: i32 = 0;
    for i in 0..5 {
        let mut b = [0u8; 1];
        r.read_exact(&mut b)?;
        val |= ((b[0] & 0x7f) as i32) << (7 * i);
        if b[0] & 0x80 == 0 {
            return Ok(val);
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "varint too long"))
}

/// description 可能是字符串，也可能是 {"text": "...", "extra": [...]} 结构。
fn desc_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(a) => a.iter().map(desc_text).collect::<Vec<_>>().join(""),
        serde_json::Value::Object(o) => {
            let mut s = o.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if let Some(extra) = o.get("extra") {
                s.push_str(&desc_text(extra));
            }
            s
        }
        _ => String::new(),
    }
}

/// 去掉 Minecraft 的 § 颜色/格式代码。
fn strip_mc_codes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

#[derive(serde::Serialize)]
struct RconReply {
    ok: bool,
    output: String,
    error: Option<String>,
}

/// 通过 RCON 给本机 Minecraft 服务器发一条命令（RCON 协议：长度 + id + type + 正文 + 两个 0 字节）。
/// 用于服务由外部进程托管、没有 stdin 管道时的命令入口，也用于关闭/开启网络插件等场景。
#[tauri::command]
async fn rcon(port: u16, password: String, command: String) -> RconReply {
    tauri::async_runtime::spawn_blocking(move || rcon_blocking(port, &password, &command))
        .await
        .unwrap_or_else(|e| RconReply { ok: false, output: String::new(), error: Some(format!("task failed: {e}")) })
}

fn rcon_packet(id: i32, kind: i32, body: &str) -> Vec<u8> {
    let mut payload = Vec::with_capacity(body.len() + 10);
    payload.extend_from_slice(&id.to_le_bytes());
    payload.extend_from_slice(&kind.to_le_bytes());
    payload.extend_from_slice(body.as_bytes());
    payload.extend_from_slice(&[0, 0]);
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.extend_from_slice(&(payload.len() as i32).to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

fn read_rcon_packet<R: std::io::Read>(r: &mut R) -> std::io::Result<(i32, i32, String)> {
    let mut lenb = [0u8; 4];
    r.read_exact(&mut lenb)?;
    let len = i32::from_le_bytes(lenb);
    if !(10..=65536).contains(&len) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "rcon 包长度异常"));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)?;
    let id = i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let kind = i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let body = &buf[8..buf.len() - 2];
    Ok((id, kind, String::from_utf8_lossy(body).to_string()))
}

fn rcon_blocking(port: u16, password: &str, command: &str) -> RconReply {
    use std::io::Write as _;
    let fail = |msg: String| RconReply { ok: false, output: String::new(), error: Some(msg) };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
        Ok(s) => s,
        Err(e) => return fail(format!("连接本机 RCON 端口 {port} 失败：{e}。先在「配置」里把 enable-rcon 设为 true 并重启服务")),
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    if let Err(e) = stream.write_all(&rcon_packet(1, 3, password)) {
        return fail(format!("发送认证失败：{e}"));
    }
    // 认证回复：有的实现先回一个空的 type=0 包，再回 type=2；id=-1 表示密码错
    let mut authed = false;
    for _ in 0..4 {
        match read_rcon_packet(&mut stream) {
            Ok((id, _kind, _)) => {
                if id == 1 {
                    authed = true;
                    break;
                }
                if id == -1 {
                    return fail("RCON 密码错误（server.properties 的 rcon.password 与登录时不一致）".into());
                }
            }
            Err(e) => return fail(format!("读取认证回复失败：{e}")),
        }
    }
    if !authed {
        return fail("RCON 认证没有通过".into());
    }

    if let Err(e) = stream.write_all(&rcon_packet(2, 2, command)) {
        return fail(format!("发送命令失败：{e}"));
    }
    let mut output = String::new();
    for i in 0..16 {
        if i == 1 {
            // 第一条之后用短超时探测是否还有分包
            let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        }
        match read_rcon_packet(&mut stream) {
            Ok((id, _, body)) => {
                if id == 2 {
                    output.push_str(&body);
                }
            }
            Err(_) => break,
        }
    }
    RconReply { ok: true, output: output.trim().to_string(), error: None }
}

/// Windows 桌面通知（Toast）。不依赖额外插件：通过 PowerShell 调用系统 WinRT 通知接口。
/// 失败只返回 false，不影响界面其它功能。
#[tauri::command]
async fn notify(title: String, body: String) -> bool {
    tauri::async_runtime::spawn_blocking(move || notify_blocking(&title, &body)).await.unwrap_or(false)
}

fn notify_blocking(title: &str, body: &str) -> bool {
    let ps = |s: &str| s.replace('\'', "''").replace(['\r', '\n'], " ");
    let script = format!(
        "$ErrorActionPreference='Stop'; try {{ [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
$t=[Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
$n=$t.GetElementsByTagName('text'); $n.Item(0).AppendChild($t.CreateTextNode('{}')) | Out-Null; $n.Item(1).AppendChild($t.CreateTextNode('{}')) | Out-Null; \
$toast=[Windows.UI.Notifications.ToastNotification]::new($t); \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('VineNode').Show($toast); exit 0 }} catch {{ exit 1 }}",
        ps(title),
        ps(body)
    );
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(0x0800_0000)
        .output();
    matches!(out, Ok(o) if o.status.success())
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// WebView2 profile lives in `data\webview` next to the exe, not in %LOCALAPPDATA%.
fn portable_webview_profile() -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("data").join("webview");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 托盘菜单用到的服务摘要：(id, 名称, 状态, 类型)
fn tray_service_list() -> Vec<(String, String, String, String)> {
    let Ok(resp) = tauri::async_runtime::block_on(ipc::call(&Request::Status)) else {
        return Vec::new();
    };
    let Some(arr) = resp.data.as_ref().and_then(|d| d.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap_or("").to_string(),
                s["name"].as_str().unwrap_or("").to_string(),
                s["status"].as_str().unwrap_or("").to_string(),
                s["kind"].as_str().unwrap_or("").to_string(),
            )
        })
        .filter(|(id, _, _, _)| !id.is_empty())
        .collect()
}

fn tray_status_label(st: &str) -> &'static str {
    match st {
        "running" => "运行中",
        "starting" => "启动中",
        "stopping" => "停止中",
        "backoff" => "等待重启",
        "crashed" => "已熔断",
        "external" => "外部进程",
        _ => "已停止",
    }
}

/// 生成托盘菜单：显示主窗口 / 每个服务的操作子菜单 / 退出。
fn build_tray_menu(app: &AppHandle<Wry>, services: &[(String, String, String, String)]) -> tauri::Result<Menu<Wry>> {
    let mut items: Vec<Box<dyn tauri::menu::IsMenuItem<Wry>>> = Vec::new();
    let show_i = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    items.push(Box::new(show_i));
    items.push(Box::new(PredefinedMenuItem::separator(app)?));
    // 全局操作：一次处理所有服务
    let any_startable = services.iter().any(|(_, _, st, _)| matches!(st.as_str(), "stopped" | "crashed"));
    let any_running = services.iter().any(|(_, _, st, _)| matches!(st.as_str(), "running" | "starting" | "backoff"));
    let any_mc = services.iter().any(|(_, _, _, k)| k == "mc-java");
    items.push(Box::new(MenuItem::with_id(app, "all|start", "▶ 全部启动", any_startable, None::<&str>)?));
    items.push(Box::new(MenuItem::with_id(app, "all|stop", "■ 全部停止", any_running, None::<&str>)?));
    items.push(Box::new(MenuItem::with_id(app, "all|backup", "备份所有 MC 世界", any_mc, None::<&str>)?));
    items.push(Box::new(PredefinedMenuItem::separator(app)?));
    if services.is_empty() {
        items.push(Box::new(MenuItem::with_id(app, "noop", "（vined 未连接或暂无服务）", false, None::<&str>)?));
    }
    for (id, name, st, kind) in services {
        let title = format!("{name} · {}", tray_status_label(st));
        let running = matches!(st.as_str(), "running" | "starting" | "backoff");
        let external = st == "external";
        let start_i = MenuItem::with_id(app, format!("svc|start|{id}"), "启动", matches!(st.as_str(), "stopped" | "crashed"), None::<&str>)?;
        let restart_i = MenuItem::with_id(app, format!("svc|restart|{id}"), "重启", running || external, None::<&str>)?;
        let stop_i = MenuItem::with_id(app, format!("svc|stop|{id}"), "停止", running, None::<&str>)?;
        let kill_i = MenuItem::with_id(app, format!("svc|kill|{id}"), "强制结束", st != "stopped", None::<&str>)?;
        let backup_i = MenuItem::with_id(app, format!("svc|backup|{id}"), "立即备份世界", true, None::<&str>)?;
        let sep = PredefinedMenuItem::separator(app)?;
        let mut sub_items: Vec<&dyn tauri::menu::IsMenuItem<Wry>> = vec![&start_i, &restart_i, &stop_i, &kill_i];
        if kind == "mc-java" {
            sub_items.push(&sep);
            sub_items.push(&backup_i);
        }
        let sub = Submenu::with_id_and_items(app, format!("svc|menu|{id}"), title, true, &sub_items)?;
        items.push(Box::new(sub));
    }
    items.push(Box::new(PredefinedMenuItem::separator(app)?));
    let quit_i = MenuItem::with_id(app, "quit", "退出控制台（服务继续运行）", true, None::<&str>)?;
    items.push(Box::new(quit_i));
    Menu::with_items(app, &items.iter().map(|b| b.as_ref() as &dyn tauri::menu::IsMenuItem<Wry>).collect::<Vec<_>>())
}

/// 托盘菜单点击 → 对应的守护协议请求。
fn tray_action_request(menu_id: &str) -> Option<Request> {
    let mut parts = menu_id.split('|');
    if parts.next()? != "svc" {
        return None;
    }
    let action = parts.next()?;
    let id = parts.next()?.to_string();
    match action {
        "start" => Some(Request::Start { id }),
        "restart" => Some(Request::Restart { id }),
        "stop" => Some(Request::Stop { id, force: false }),
        "kill" => Some(Request::Stop { id, force: true }),
        "backup" => Some(Request::BackupCreate { id }),
        _ => None,
    }
}

/// 托盘全局操作：按当前状态挑出需要处理的服务，依次发起请求（间隔 400ms，避免同时拉起多个进程抢资源）。
async fn run_all_action(action: &str) {
    let Ok(resp) = ipc::call(&Request::Status).await else {
        return;
    };
    let Some(arr) = resp.data.as_ref().and_then(|d| d.as_array()) else {
        return;
    };
    let list: Vec<(String, String, String)> = arr
        .iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap_or("").to_string(),
                s["status"].as_str().unwrap_or("").to_string(),
                s["kind"].as_str().unwrap_or("").to_string(),
            )
        })
        .filter(|(id, _, _)| !id.is_empty())
        .collect();
    let mut first = true;
    for (id, st, kind) in list {
        let req = match action {
            "start" if matches!(st.as_str(), "stopped" | "crashed") => Some(Request::Start { id }),
            "stop" if matches!(st.as_str(), "running" | "starting" | "backoff") => Some(Request::Stop { id, force: false }),
            "backup" if kind == "mc-java" => Some(Request::BackupCreate { id }),
            _ => None,
        };
        let Some(req) = req else { continue };
        if !first {
            let _ = tauri::async_runtime::spawn_blocking(|| std::thread::sleep(Duration::from_millis(400))).await;
        }
        first = false;
        let _ = ipc::call(&req).await;
    }
}

/// 每 5 秒看一眼服务状态，有变化就在主线程重建托盘菜单（标题带状态、按钮按状态启停）。
fn start_tray_refresh(app: AppHandle<Wry>) {
    std::thread::spawn(move || {
        let mut last_sig = String::from("\u{0}");
        loop {
            let list = tray_service_list();
            let sig = list
                .iter()
                .map(|(id, name, st, kind)| format!("{id}\u{1}{name}\u{1}{st}\u{1}{kind}"))
                .collect::<String>();
            if sig != last_sig {
                last_sig = sig;
                let list2 = list.clone();
                let app2 = app.clone();
                let _ = app.run_on_main_thread(move || {
                    let res = build_tray_menu(&app2, &list2).map(|menu| {
                        if let Some(tray) = app2.tray_by_id("vinenode-tray") {
                            let _ = tray.set_menu(Some(menu));
                        }
                        list2.len()
                    });
                    // 排查托盘菜单问题时设置 VINENODE_TRAY_DEBUG=1，会把最近一次重建结果写到临时目录
                    if std::env::var("VINENODE_TRAY_DEBUG").is_ok() {
                        let line = match &res {
                            Ok(n) => format!("ok services={n}"),
                            Err(e) => format!("err {e}"),
                        };
                        let _ = std::fs::write(std::env::temp_dir().join("vinenode-tray-debug.txt"), line);
                    }
                });
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![vn, port_busy, port_owner, mc_ping, rcon, notify])
        .setup(|app| {
            // If the daemon isn't already running, start it alongside the console.
            tauri::async_runtime::spawn(async move {
                if ipc::call(&Request::Status).await.is_err() {
                    let _ = tauri::async_runtime::spawn_blocking(ensure_daemon_blocking).await;
                }
            });

            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("VineNode")
                .inner_size(1180.0, 760.0)
                .min_inner_size(920.0, 600.0)
                .data_directory(portable_webview_profile())
                .build()?;

            let menu = build_tray_menu(&app.handle().clone(), &[])?;
            TrayIconBuilder::with_id("vinenode-tray")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("VineNode")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    let id = event.id().as_ref().to_string();
                    match id.as_str() {
                        "show" => show_main(app),
                        "quit" => app.exit(0),
                        _ => {
                            if let Some(action) = id.strip_prefix("all|").map(|s| s.to_string()) {
                                tauri::async_runtime::spawn(async move {
                                    run_all_action(&action).await;
                                });
                            } else if let Some(req) = tray_action_request(&id) {
                                tauri::async_runtime::spawn(async move {
                                    let _ = ipc::call(&req).await;
                                });
                            }
                        }
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let tauri::tray::TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        button_state: tauri::tray::MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;
            start_tray_refresh(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window only hides it; services keep running under vined.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running VineNode");
}