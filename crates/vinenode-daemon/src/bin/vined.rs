use std::sync::Arc;
use vinenode_daemon::daemon::Daemon;
use vinenode_daemon::ipc;
use vinenode_daemon::protocol::{Request, Response};
use vinenode_daemon::supervisor::ServiceStatus;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(|s| s.as_str()) {
        None | Some("daemon") | Some("run") => run_daemon().await,
        _ => run_cli(&args).await,
    };
    std::process::exit(code);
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
    eprintln!("usage: vined [daemon] | status [--json] | start <id> | stop <id> [--force] | restart <id> | send <id> <line...> | logs <id> [-n N] | auto <id> on|off | shutdown");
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