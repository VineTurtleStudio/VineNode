//! 玩家管理：白名单 / OP / 封禁列表。
//!
//! 服务运行中：生成控制台命令交给 supervisor 写入 stdin，由服务器自己改 json 并立即生效；
//! 服务未运行（或只是被认领的外部进程）：直接改 workdir 下的
//! `whitelist.json` / `ops.json` / `banned-players.json` / `banned-ips.json`，下次启动生效。

use md5::{Digest, Md5};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use vinenode_core::{PropertiesFile, ServiceConfig};

const WHITELIST: &str = "whitelist.json";
const OPS: &str = "ops.json";
const BANNED_PLAYERS: &str = "banned-players.json";
const BANNED_IPS: &str = "banned-ips.json";

fn dir_of(cfg: &ServiceConfig) -> PathBuf {
    PathBuf::from(&cfg.workdir)
}

fn read_arr(path: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Array(a)) => a,
        _ => Vec::new(),
    }
}

fn write_arr(path: &Path, arr: &[Value]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&Value::Array(arr.to_vec())).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("写入 {} 失败：{e}", path.display()))
}

fn online_mode(cfg: &ServiceConfig) -> bool {
    PropertiesFile::read(&dir_of(cfg).join("server.properties"))
        .ok()
        .and_then(|f| f.get("online-mode"))
        .map(|v| v.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(true)
}

pub fn valid_name(name: &str) -> bool {
    let n = name.len();
    (1..=16).contains(&n) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 离线模式 UUID：MD5("OfflinePlayer:<name>") 加版本 3 / 变体位，按 8-4-4-4-12 输出。
fn offline_uuid(name: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(format!("OfflinePlayer:{name}").as_bytes());
    let mut b: [u8; 16] = hasher.finalize().into();
    b[6] = (b[6] & 0x0f) | 0x30;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn dash_uuid(hex32: &str) -> String {
    let h = hex32.replace('-', "");
    if h.len() != 32 {
        return hex32.to_string();
    }
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn now_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S %z").to_string()
}

/// 按名字从现有 json / usercache.json 里找 UUID（不区分大小写）。
fn uuid_from_files(dir: &Path, name: &str) -> Option<String> {
    for f in [WHITELIST, OPS, BANNED_PLAYERS] {
        for e in read_arr(&dir.join(f)) {
            if e["name"].as_str().map(|n| n.eq_ignore_ascii_case(name)).unwrap_or(false) {
                if let Some(u) = e["uuid"].as_str() {
                    return Some(u.to_string());
                }
            }
        }
    }
    for e in read_arr(&dir.join("usercache.json")) {
        if e["name"].as_str().map(|n| n.eq_ignore_ascii_case(name)).unwrap_or(false) {
            if let Some(u) = e["uuid"].as_str() {
                return Some(u.to_string());
            }
        }
    }
    None
}

/// 正版模式向 Mojang 查 UUID；离线模式直接算离线 UUID。
fn resolve_uuid(dir: &Path, name: &str, online: bool) -> Result<String, String> {
    if let Some(u) = uuid_from_files(dir, name) {
        return Ok(u);
    }
    if !online {
        return Ok(offline_uuid(name));
    }
    let url = format!("https://api.mojang.com/users/profiles/minecraft/{name}");
    match ureq::get(&url).timeout(std::time::Duration::from_secs(6)).call() {
        Ok(r) => {
            let v: Value = r.into_json().map_err(|e| format!("Mojang 返回异常：{e}"))?;
            v["id"].as_str().map(dash_uuid).ok_or_else(|| format!("Mojang 没有返回「{name}」的 UUID"))
        }
        Err(ureq::Error::Status(404, _)) => Err(format!(
            "找不到正版玩家「{name}」。检查拼写；如果是离线服务器，请把 server.properties 的 online-mode 设为 false"
        )),
        Err(ureq::Error::Status(429, _)) => Err("Mojang API 限流了，稍后再试".into()),
        Err(e) => Err(format!("查询 Mojang 失败（{e}）。离线服务器请把 online-mode 设为 false，或等服务器启动后用控制台命令添加")),
    }
}

fn sanitize_reason(reason: Option<&str>) -> String {
    let r = reason.unwrap_or("").replace(['\r', '\n'], " ").trim().to_string();
    if r.is_empty() {
        "Banned by a server operator".to_string()
    } else {
        r
    }
}

fn validate_target(action: &str, target: &str) -> Result<(), String> {
    let t = target.trim();
    if t.is_empty() {
        return Err("请填写玩家名或 IP".into());
    }
    if t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("玩家名 / IP 里不能有空白或控制字符".into());
    }
    match action {
        "ban-ip" | "unban-ip" => {
            if t.parse::<std::net::IpAddr>().is_err() {
                return Err(format!("「{t}」不是合法的 IP 地址"));
            }
        }
        _ => {
            if !valid_name(t) {
                return Err(format!("玩家名「{t}」不合法：只能是 1–16 位字母、数字或下划线"));
            }
        }
    }
    Ok(())
}

/// 生成控制台命令（服务运行中走这条）。
/// 注意：原版 / Paper 的 `op` 命令不接受等级参数（写成 `op name 2` 会报 Incorrect argument），
/// 运行中只能授予默认的 4 级；1–3 级只在停止服务、直接写 ops.json 时可用。
pub fn command_for(action: &str, target: &str, level: Option<u8>, reason: Option<&str>) -> Result<String, String> {
    validate_target(action, target)?;
    let t = target.trim();
    let cmd = match action {
        "whitelist-add" => format!("whitelist add {t}"),
        "whitelist-remove" => format!("whitelist remove {t}"),
        "op" => match level {
            Some(l) if l != 4 => {
                return Err(format!(
                    "服务器运行中只能授予默认的 4 级 OP（服务器命令不支持等级参数）。需要 {l} 级请先停止服务再设置"
                ))
            }
            _ => format!("op {t}"),
        },
        "deop" => format!("deop {t}"),
        "ban" => format!("ban {t} {}", sanitize_reason(reason)),
        "pardon" => format!("pardon {t}"),
        "ban-ip" => format!("ban-ip {t} {}", sanitize_reason(reason)),
        "unban-ip" => format!("pardon-ip {t}"),
        _ => return Err(format!("不支持的操作：{action}")),
    };
    Ok(cmd)
}

/// 直接改 json 文件（服务未运行走这条）。
pub fn apply_files(cfg: &ServiceConfig, action: &str, target: &str, level: Option<u8>, reason: Option<&str>) -> Result<(), String> {
    validate_target(action, target)?;
    let dir = dir_of(cfg);
    let t = target.trim();
    let online = online_mode(cfg);
    let keep = |a: &[Value], pred: &dyn Fn(&Value) -> bool| -> Vec<Value> { a.iter().filter(|e| !pred(e)).cloned().collect() };
    let same = |e: &Value| e["name"].as_str().map(|n| n.eq_ignore_ascii_case(t)).unwrap_or(false);

    match action {
        "whitelist-add" => {
            let path = dir.join(WHITELIST);
            let mut arr = read_arr(&path);
            if arr.iter().any(same) {
                return Ok(());
            }
            let uuid = resolve_uuid(&dir, t, online)?;
            arr.push(json!({"uuid": uuid, "name": t}));
            write_arr(&path, &arr)
        }
        "whitelist-remove" => {
            let path = dir.join(WHITELIST);
            let arr = keep(&read_arr(&path), &same);
            write_arr(&path, &arr)
        }
        "op" => {
            let path = dir.join(OPS);
            let mut arr = keep(&read_arr(&path), &same);
            let uuid = resolve_uuid(&dir, t, online)?;
            arr.push(json!({
                "uuid": uuid, "name": t,
                "level": level.unwrap_or(4).clamp(1, 4),
                "bypassesPlayerLimit": false
            }));
            write_arr(&path, &arr)
        }
        "deop" => {
            let path = dir.join(OPS);
            let arr = keep(&read_arr(&path), &same);
            write_arr(&path, &arr)
        }
        "ban" => {
            let path = dir.join(BANNED_PLAYERS);
            let mut arr = keep(&read_arr(&path), &same);
            let uuid = resolve_uuid(&dir, t, online)?;
            let mut e = Map::new();
            e.insert("uuid".into(), json!(uuid));
            e.insert("name".into(), json!(t));
            e.insert("created".into(), json!(now_stamp()));
            e.insert("source".into(), json!("VineNode"));
            e.insert("expires".into(), json!("forever"));
            e.insert("reason".into(), json!(sanitize_reason(reason)));
            arr.push(Value::Object(e));
            write_arr(&path, &arr)
        }
        "pardon" => {
            let path = dir.join(BANNED_PLAYERS);
            let arr = keep(&read_arr(&path), &same);
            write_arr(&path, &arr)
        }
        "ban-ip" => {
            let path = dir.join(BANNED_IPS);
            let mut arr = keep(&read_arr(&path), &|e| e["ip"].as_str() == Some(t));
            let mut e = Map::new();
            e.insert("ip".into(), json!(t));
            e.insert("created".into(), json!(now_stamp()));
            e.insert("source".into(), json!("VineNode"));
            e.insert("expires".into(), json!("forever"));
            e.insert("reason".into(), json!(sanitize_reason(reason)));
            arr.push(Value::Object(e));
            write_arr(&path, &arr)
        }
        "unban-ip" => {
            let path = dir.join(BANNED_IPS);
            let arr = keep(&read_arr(&path), &|e| e["ip"].as_str() == Some(t));
            write_arr(&path, &arr)
        }
        _ => Err(format!("不支持的操作：{action}")),
    }
}

/// 汇总四个列表给界面。
pub fn read(cfg: &ServiceConfig) -> Value {
    let dir = dir_of(cfg);
    let pick = |file: &str, keys: &[&str]| -> Vec<Value> {
        read_arr(&dir.join(file))
            .into_iter()
            .filter_map(|e| {
                let mut o = Map::new();
                for k in keys {
                    if let Some(v) = e.get(*k) {
                        o.insert((*k).to_string(), v.clone());
                    }
                }
                if o.is_empty() { None } else { Some(Value::Object(o)) }
            })
            .collect()
    };
    json!({
        "dir": dir.display().to_string(),
        "online_mode": online_mode(cfg),
        "whitelist": pick(WHITELIST, &["name", "uuid"]),
        "ops": pick(OPS, &["name", "uuid", "level"]),
        "banned_players": pick(BANNED_PLAYERS, &["name", "uuid", "reason", "created", "source", "expires"]),
        "banned_ips": pick(BANNED_IPS, &["ip", "reason", "created", "source", "expires"]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_uuid_matches_known_value() {
        // “Notch” 的离线 UUID 是社区常引用的测试向量
        assert_eq!(offline_uuid("Notch"), "b50ad385-829d-3141-a216-7e7d7539ba7f");
    }

    #[test]
    fn name_validation() {
        assert!(valid_name("Steve_01"));
        assert!(!valid_name(""));
        assert!(!valid_name("a b"));
        assert!(!valid_name("way_too_long_name_here"));
    }
}