//! 最小 RCON 客户端（Source RCON 协议），供守护进程在定时/每日备份前让 MC 把世界刷盘。
//! 只支持本机 127.0.0.1，带 5 秒超时；任何失败都返回 Err，由调用方决定是否降级继续。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const PKT_AUTH: i32 = 3;
const PKT_EXEC: i32 = 2;

fn send_pkt(stream: &mut TcpStream, id: i32, kind: i32, body: &str) -> Result<(), String> {
    let mut payload = Vec::with_capacity(body.len() + 10);
    payload.extend_from_slice(&id.to_le_bytes());
    payload.extend_from_slice(&kind.to_le_bytes());
    payload.extend_from_slice(body.as_bytes());
    payload.push(0);
    payload.push(0);
    let mut buf = Vec::with_capacity(payload.len() + 4);
    buf.extend_from_slice(&(payload.len() as i32).to_le_bytes());
    buf.extend_from_slice(&payload);
    stream.write_all(&buf).map_err(|e| format!("RCON 写入失败：{e}"))
}

fn read_pkt(stream: &mut TcpStream) -> Result<(i32, i32, String), String> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).map_err(|e| format!("RCON 读取失败：{e}"))?;
    let len = i32::from_le_bytes(len_buf);
    if !(10..=1_048_576).contains(&len) {
        return Err(format!("RCON 包长度异常：{len}"));
    }
    let mut buf = vec![0u8; len as usize];
    stream.read_exact(&mut buf).map_err(|e| format!("RCON 读取失败：{e}"))?;
    let id = i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let kind = i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let body = String::from_utf8_lossy(&buf[8..]).trim_end_matches('\0').to_string();
    Ok((id, kind, body))
}

/// 执行一条控制台命令并返回响应文本。
pub fn exec(port: u16, password: &str, command: &str) -> Result<String, String> {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("连接 127.0.0.1:{port} 失败：{e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    send_pkt(&mut stream, 1, PKT_AUTH, password)?;
    // 某些服务端会先回一个空的 RESPONSE 包，再回 AUTH 结果；最多读 3 个包
    let mut authed = false;
    for _ in 0..3 {
        let (id, _kind, _body) = read_pkt(&mut stream)?;
        if id == -1 {
            return Err("RCON 认证失败（密码不对或已被封禁）".into());
        }
        if id == 1 {
            authed = true;
            break;
        }
    }
    if !authed {
        return Err("RCON 认证没有收到确认".into());
    }

    send_pkt(&mut stream, 2, PKT_EXEC, command)?;
    // 跳过中途可能出现的空包，只认 id=2 的响应
    for _ in 0..4 {
        let (id, _kind, body) = read_pkt(&mut stream)?;
        if id == 2 {
            return Ok(body);
        }
    }
    Err("RCON 命令没有收到响应".into())
}