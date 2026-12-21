//! Named-pipe transport (server side lives with the daemon, client side is used by `vined <cmd>`).

use crate::daemon::Daemon;
use crate::protocol::{Request, Response, PIPE_NAME};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};

async fn serve_conn(pipe: NamedPipeServer, daemon: Arc<Daemon>) {
    let (rd, mut wr) = tokio::io::split(pipe);
    let mut reader = BufReader::new(rd);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Request>(t) {
            Ok(req) => daemon.handle(req).await,
            Err(e) => Response::err(format!("bad request: {e}")),
        };
        let mut out = serde_json::to_string(&resp).unwrap_or_else(|_| r#"{"ok":false}"#.into());
        out.push('\n');
        if wr.write_all(out.as_bytes()).await.is_err() {
            break;
        }
        let _ = wr.flush().await;
    }
}

/// Bind the pipe (fails if another daemon owns it) and serve until `shutdown` fires.
pub async fn serve(daemon: Arc<Daemon>) -> Result<(), String> {
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(PIPE_NAME)
        .map_err(|e| format!("another vined instance is already listening on {PIPE_NAME}: {e}"))?;
    // 预建几个待连接实例，避免多个客户端同时打开管道时撞上 ERROR_PIPE_BUSY(231)
    let mut spare: Vec<NamedPipeServer> = Vec::new();
    for _ in 0..3 {
        spare.push(
            ServerOptions::new()
                .create(PIPE_NAME)
                .map_err(|e| format!("pipe create failed: {e}"))?,
        );
    }
    loop {
        server.connect().await.map_err(|e| format!("pipe connect failed: {e}"))?;
        let conn = server;
        // 立刻补上一个新的待连接实例，再把这一个交给任务
        server = match spare.pop() {
            Some(s) => s,
            None => ServerOptions::new()
                .create(PIPE_NAME)
                .map_err(|e| format!("pipe create failed: {e}"))?,
        };
        if let Ok(extra) = ServerOptions::new().create(PIPE_NAME) {
            spare.push(extra);
        }
        let d = daemon.clone();
        tokio::spawn(async move {
            serve_conn(conn, d).await;
        });
    }
}

pub async fn call(req: &Request) -> Result<Response, String> {
    let mut client = {
        let mut last = String::new();
        let mut ok = None;
        // 所有实例都在忙时短暂重试，而不是直接报错
        for _ in 0..60 {
            match ClientOptions::new().open(PIPE_NAME) {
                Ok(c) => {
                    ok = Some(c);
                    break;
                }
                Err(e) if e.raw_os_error() == Some(231) => {
                    last = e.to_string();
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(e) => {
                    return Err(format!(
                        "cannot reach vined on {PIPE_NAME} (is the daemon running?): {e}"
                    ));
                }
            }
        }
        ok.ok_or_else(|| format!("cannot reach vined on {PIPE_NAME}: {last}"))?
    };
    let mut out = serde_json::to_string(req).map_err(|e| e.to_string())?;
    out.push('\n');
    client.write_all(out.as_bytes()).await.map_err(|e| e.to_string())?;
    client.flush().await.map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(client);
    let mut line = String::new();
    reader.read_line(&mut line).await.map_err(|e| e.to_string())?;
    serde_json::from_str::<Response>(line.trim()).map_err(|e| format!("bad response: {e}"))
}