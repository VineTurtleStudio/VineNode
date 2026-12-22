use std::sync::Arc;
use vinenode_daemon::daemon::Daemon;
use vinenode_daemon::ipc;
use vinenode_daemon::protocol::{Request, Response};
use vinenode_daemon::supervisor::ServiceStatus;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is_daemon = matches!(args.first().map(|s| s.as_str()), None | Some("daemon") | Some("run"));
    // 已经有守护在监听管道：直接退出，别重复加载服务定义（计划任务和手动启动撞在一起时常见）
    if is_daemon && ipc::call(&Request::Status).await.is_ok() {
        println!("[vined] 守护进程已经在运行（{}）", vinenode_daemon::protocol::pipe_name());
        return;
    }
    // 在终端里直接敲 `vined daemon` 时默认转到后台运行：不然关掉终端就会把守护一起带走。
    // 想留在前台看输出加 --foreground；GUI 自动拉起时同样会转到后台（无窗口）。
    if is_daemon && !args.iter().any(|a| a == "--foreground") && detach_self() {
        println!("[vined] 守护进程已在后台启动，可以关闭本终端");
        return;
    }
    let code = match args.first().map(|s| s.as_str()) {
        None | Some("daemon") | Some("run") => run_daemon().await,
        _ => run_cli(&args).await,
    };
    std::process::exit(code);
}

/// 把自己以 DETACHED_PROCESS 重新拉起（脱离当前控制台），成功返回 true。
#[cfg(windows)]
fn detach_self() -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    if std::env::var_os("VINED_DETACHED").is_some() {
        return false;
    }
    // 本来就没有控制台（服务 / 计划任务方式），不用再脱离
    if unsafe { windows_sys::Win32::System::Console::GetConsoleWindow().is_null() } {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("daemon")
        .arg("--foreground")
        .env("VINED_DETACHED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    cmd.spawn().is_ok()
}

#[cfg(not(windows))]
fn detach_self() -> bool {
    false
}

async fn run_daemon() -> i32 {
    let data_dir = vinenode_core::data_dir();
    if let Err(e) = std::fs::create_dir_all(data_dir.join("logs")) {
        eprintln!("[vined] cannot create {}: {e}", data_dir.join("logs").display());
        return 1;
    }
    let daemon = Arc::new(Daemon::load(&data_dir));
    println!("[vined] data dir: {}", data_dir.display());
    for s in daemon.statuses() {
        println!("[vined] service {} ({}) -> {}", s.id, s.kind, s.status);
    }
    let serve = ipc::serve(daemon.clone());
    tokio::pin!(serve);
    tokio::select! {
        res = &mut serve => {
            if let Err(e) = res {
                eprintln!("[vined] {e}");
                return 1;
            }
        }
        _ = tokio::signal::ctrl_c() => {
            let _ = daemon.handle(Request::Shutdown).await;
            println!("[vined] stopped");
        }
    }
    0
}

async fn run_cli(args: &[String]) -> i32 {
    let json_out = args.iter().any(|a| a == "--json");
    let positional: Vec<&str> = args.iter().filter(|a| !a.starts_with("--")).map(|s| s.as_str()).collect();
    let req = match args[0].as_str() {
        "status" | "list" => Request::Status,
        "start" => match positional.get(1) {
            Some(id) => Request::Start { id: id.to_string() },
            None => return usage(),
        },
        "stop" => match positional.get(1) {
            Some(id) => Request::Stop { id: id.to_string(), force: args.iter().any(|a| a == "--force" || a == "-f") },
            None => return usage(),
        },
        "restart" => match positional.get(1) {
            Some(id) => Request::Restart { id: id.to_string() },
            None => return usage(),
        },
        "send" => match (positional.get(1), positional.get(2..)) {
            (Some(id), Some(rest)) if !rest.is_empty() => Request::Send { id: id.to_string(), line: rest.join(" ") },
            _ => return usage(),
        },
        "logs" => {
            let id = match positional.get(1) { Some(id) => id.to_string(), None => return usage() };
            let n = args.iter().position(|a| a == "-n").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(50);
            Request::Logs { id, lines: n, after: None }
        }
        "auto" => match (positional.get(1), positional.get(2).copied()) {
            (Some(id), Some("on")) => Request::AutoRestart { id: id.to_string(), enabled: true },
            (Some(id), Some("off")) => Request::AutoRestart { id: id.to_string(), enabled: false },
            _ => return usage(),
        },
        "adopt" => match (positional.get(1), positional.get(2).and_then(|p| p.parse::<u32>().ok())) {
            (Some(id), Some(pid)) => Request::AdoptService { id: id.to_string(), pid },
            (Some(id), None) => {
                // 没给 PID 就按服务配置的端口找监听者
                let port = match ipc::call(&Request::ServiceSettings { id: id.to_string() }).await {
                    Ok(r) => r.data.and_then(|d| d.get("port").and_then(|p| p.as_u64())).map(|p| p as u16),
                    Err(e) => {
                        eprintln!("vined: {e}");
                        return 1;
                    }
                };
                match port.and_then(|p| vinenode_daemon::metrics::listener_pid(p)) {
                    Some(pid) => Request::AdoptService { id: id.to_string(), pid },
                    None => {
                        eprintln!("vined: 找不到服务 {id} 的监听进程，请手动指定 PID：vined adopt {id} <pid>");
                        return 1;
                    }
                }
            }
            _ => return usage(),
        },
        "release" => match positional.get(1) {
            Some(id) => Request::ReleaseAdopt { id: id.to_string() },
            None => return usage(),
        },
        "shutdown" => Request::Shutdown,
        _ => return usage(),
    };
    match ipc::call(&req).await {
        Ok(resp) => print_response(resp, &req, json_out),
        Err(e) => {
            eprintln!("vined: {e}");
            1
        }
    }
}

fn usage() -> i32 {
    eprintln!("usage: vined [daemon [--foreground]] | status [--json] | start <id> | stop <id> [--force] | restart <id> | send <id> <line...> | logs <id> [-n N] | auto <id> on|off | adopt <id> [pid] | release <id> | shutdown");
    2
}

fn print_response(resp: Response, req: &Request, json_out: bool) -> i32 {
    if json_out {
        println!("{}", serde_json::to_string_pretty(&resp).unwrap_or_default());
        return if resp.ok { 0 } else { 1 };
    }
    if !resp.ok {
        eprintln!("error: {}", resp.error.unwrap_or_else(|| "unknown".into()));
        return 1;
    }
    let data = resp.data.unwrap_or(serde_json::Value::Null);
    match req {
        Request::Status => {
            let list: Vec<ServiceStatus> = serde_json::from_value(data).unwrap_or_default();
            println!("{:<10} {:<14} {:<9} {:<7} {:>8} {:>5} {:<5} {}", "ID", "NAME", "STATUS", "PID", "UPTIME", "FAIL", "AUTO", "LAST EXIT");
            for s in list {
                let up = s.uptime_secs.map(fmt_uptime).unwrap_or_else(|| "-".into());
                let exit = match &s.last_exit {
                    Some(e) => format!("{} code={:?} ran={}s", e.kind, e.code, e.uptime_secs),
                    None => "-".into(),
                };
                println!("{:<10} {:<14} {:<9} {:<7} {:>8} {:>5} {:<5} {}", s.id, truncate(&s.name, 14), s.status, s.pid.map(|p| p.to_string()).unwrap_or_else(|| "-".into()), up, s.failures, if s.auto_restart { "on" } else { "off" }, exit);
            }
            0
        }
        Request::Logs { .. } => {
            if let Some(lines) = data.get("lines").and_then(|v| v.as_array()) {
                for l in lines {
                    let text = match l {
                        serde_json::Value::String(s) => s.as_str(),
                        other => other.get("text").and_then(|t| t.as_str()).unwrap_or(""),
                    };
                    println!("{text}");
                }
            }
            0
        }
        _ => {
            println!("ok: {}", data);
            0
        }
    }
}

fn fmt_uptime(secs: u64) -> String {
    if secs < 60 { format!("{secs}s") }
    else if secs < 3600 { format!("{}m{:02}s", secs / 60, secs % 60) }
    else { format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60) }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n.saturating_sub(1)).collect::<String>() + "…" }
}