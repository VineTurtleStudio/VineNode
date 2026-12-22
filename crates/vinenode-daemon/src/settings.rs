//! 全局设置（`data/settings.toml`）：跨服务的选项集中放这里，改完立即生效，不用重启 vined。
//!
//! 目前包含：
//! - 旧备份定时复检（`backup_recheck_enabled` / `backup_recheck_days`）
//! - WebDAV 云备份（`cloud_*`）
//! - 定时更新检测间隔（`update_check_hours`）

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 密码字段返回给界面时的占位符；提交这个值表示「不改密码」
pub const MASK: &str = "••••••••";

fn default_recheck_days() -> u64 {
    7
}
fn default_cloud_keep() -> usize {
    5
}
fn default_update_hours() -> u64 {
    24
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalSettings {
    /// 旧备份定时复检：距上次校验超过 N 天的备份重新校验一遍
    pub backup_recheck_enabled: bool,
    pub backup_recheck_days: u64,
    /// WebDAV 云备份：每次备份完成后上传到远端目录
    pub cloud_enabled: bool,
    /// WebDAV 目录地址，例如 https://dav.example.com/VineNode
    pub cloud_url: String,
    pub cloud_username: String,
    pub cloud_password: String,
    /// 远端保留份数（0 = 不清理远端）
    pub cloud_keep: usize,
    /// 定时检测服务端 / 模组更新，0 = 关闭
    pub update_check_hours: u64,
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            backup_recheck_enabled: true,
            backup_recheck_days: default_recheck_days(),
            cloud_enabled: false,
            cloud_url: String::new(),
            cloud_username: String::new(),
            cloud_password: String::new(),
            cloud_keep: default_cloud_keep(),
            update_check_hours: default_update_hours(),
        }
    }
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("settings.toml")
}

pub fn load(data_dir: &Path) -> GlobalSettings {
    let mut s = std::fs::read_to_string(config_path(data_dir))
        .ok()
        .and_then(|raw| toml::from_str::<GlobalSettings>(&raw).ok())
        .unwrap_or_default();
    if s.backup_recheck_days == 0 || s.backup_recheck_days > 90 {
        s.backup_recheck_days = default_recheck_days();
    }
    if s.cloud_keep > 200 {
        s.cloud_keep = 200;
    }
    if s.update_check_hours > 168 {
        s.update_check_hours = 168;
    }
    s
}

pub fn save(data_dir: &Path, s: &GlobalSettings) -> Result<(), String> {
    let _ = std::fs::create_dir_all(data_dir);
    let p = config_path(data_dir);
    let body = toml::to_string_pretty(s).map_err(|e| e.to_string())?;
    std::fs::write(&p, body).map_err(|e| format!("写入 {} 失败: {e}", p.display()))
}

pub fn config_json(data_dir: &Path) -> Value {
    let s = load(data_dir);
    json!({
        "backup_recheck_enabled": s.backup_recheck_enabled,
        "backup_recheck_days": s.backup_recheck_days,
        "cloud_enabled": s.cloud_enabled,
        "cloud_url": s.cloud_url,
        "cloud_username": s.cloud_username,
        // 密码不回传明文：只告诉界面有没有设置过
        "cloud_password": if s.cloud_password.is_empty() { "" } else { MASK },
        "cloud_password_set": !s.cloud_password.is_empty(),
        "cloud_keep": s.cloud_keep,
        "update_check_hours": s.update_check_hours,
    })
}

fn as_bool(v: &Value) -> bool {
    v.as_bool().unwrap_or_else(|| v.as_str().map(|x| x == "true" || x == "1").unwrap_or(false))
}

/// 把 patch 里的字段合并进 s（不校验、不保存），apply_patch 和 test_cloud 共用。
fn merge_patch(s: &mut GlobalSettings, patch: &Value) -> Result<(), String> {
    let obj = patch.as_object().ok_or("patch 必须是对象")?;
    for (k, v) in obj {
        match k.as_str() {
            "backup_recheck_enabled" => s.backup_recheck_enabled = as_bool(v),
            "backup_recheck_days" => {
                let d = v.as_u64().unwrap_or(0);
                if d == 0 || d > 90 {
                    return Err("复检周期应为 1–90 天".into());
                }
                s.backup_recheck_days = d;
            }
            "cloud_enabled" => s.cloud_enabled = as_bool(v),
            "cloud_url" => s.cloud_url = v.as_str().map(|x| x.trim().trim_end_matches('/').to_string()).unwrap_or_default(),
            "cloud_username" => s.cloud_username = v.as_str().map(|x| x.trim().to_string()).unwrap_or_default(),
            "cloud_password" => {
                let p = v.as_str().unwrap_or("");
                if p != MASK {
                    s.cloud_password = p.to_string();
                }
            }
            "cloud_keep" => {
                let n = v.as_u64().unwrap_or(0);
                if n > 200 {
                    return Err("远端保留份数应为 0–200（0 表示不清理）".into());
                }
                s.cloud_keep = n as usize;
            }
            "update_check_hours" => {
                let h = v.as_u64().unwrap_or(0);
                if h > 168 {
                    return Err("更新检测间隔应为 0–168 小时（0 表示关闭）".into());
                }
                s.update_check_hours = h;
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn apply_patch(data_dir: &Path, patch: &Value) -> Result<GlobalSettings, String> {
    let mut s = load(data_dir);
    merge_patch(&mut s, patch)?;
    validate(&s)?;
    save(data_dir, &s)?;
    Ok(s)
}

fn validate(s: &GlobalSettings) -> Result<(), String> {
    if s.cloud_enabled || !s.cloud_url.is_empty() {
        let u = s.cloud_url.trim();
        if s.cloud_enabled && u.is_empty() {
            return Err("开启云备份前请先填写 WebDAV 目录地址".into());
        }
        if !u.is_empty() && !(u.starts_with("https://") || u.starts_with("http://")) {
            return Err("WebDAV 地址必须以 https:// 或 http:// 开头".into());
        }
    }
    Ok(())
}

fn b64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        out.push(T[(b[0] >> 2) as usize] as char);
        out.push(T[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 { T[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(b[2] & 0x3f) as usize] as char } else { '=' });
    }
    out
}

fn auth_header(s: &GlobalSettings) -> Option<String> {
    if s.cloud_username.is_empty() && s.cloud_password.is_empty() {
        return None;
    }
    Some(format!("Basic {}", b64(format!("{}:{}", s.cloud_username, s.cloud_password).as_bytes())))
}

fn cloud_agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout(Duration::from_secs(240)).build()
}

fn upload_to(s: &GlobalSettings, src: &Path, file: &str) -> Result<String, String> {
    let base = s.cloud_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("还没有填写 WebDAV 目录地址".into());
    }
    let url = format!("{base}/{file}");
    let bytes = std::fs::read(src).map_err(|e| format!("读取备份失败：{e}"))?;
    let mut req = cloud_agent().put(&url).set("Content-Type", "application/zip");
    if let Some(a) = auth_header(s) {
        req = req.set("Authorization", &a);
    }
    match req.send_bytes(&bytes) {
        Ok(r) => {
            let code = r.status();
            if (200..300).contains(&code) {
                Ok(url)
            } else {
                Err(format!("云端返回 HTTP {code}"))
            }
        }
        Err(ureq::Error::Status(code, r)) => {
            let tip = match code {
                401 => "（用户名或密码不对）",
                403 => "（没有写入权限）",
                404 => "（目录不存在，先在网盘里建好这个文件夹）",
                507 => "（云端空间不足）",
                _ => "",
            };
            let body: String = r.into_string().unwrap_or_default().chars().take(120).collect();
            Err(format!("云端返回 HTTP {code}{tip}：{body}"))
        }
        Err(e) => Err(format!("上传失败：{e}")),
    }
}

/// 远端保留：PROPFIND 列出目录里的 world-*.zip，按文件名倒序保留最新 keep 个，其余 DELETE。
/// 任何一步失败都只记日志、不报错（不影响已经上传成功的备份）。返回被删掉的文件名。
fn prune_cloud(s: &GlobalSettings, keep: usize) -> Vec<String> {
    if keep == 0 {
        return Vec::new();
    }
    let base = s.cloud_url.trim().trim_end_matches('/');
    let mut req = cloud_agent().request("PROPFIND", base).set("Depth", "1");
    if let Some(a) = auth_header(s) {
        req = req.set("Authorization", &a);
    }
    let body = match req.call() {
        Ok(r) => r.into_string().unwrap_or_default(),
        Err(ureq::Error::Status(207, r)) => r.into_string().unwrap_or_default(),
        _ => return Vec::new(),
    };
    let mut names: Vec<String> = Vec::new();
    let lower = body.to_ascii_lowercase();
    let mut pos = 0usize;
    // 兼容 <href> / <d:href> / <D:href> 等不同命名空间写法
    while let Some(i) = lower[pos..].find("href>") {
        let start = pos + i + 5;
        let Some(j) = body[start..].find('<') else { break };
        let href = &body[start..start + j];
        pos = start + j;
        let last = href.trim().trim_end_matches('/').rsplit('/').next().unwrap_or("");
        if last.starts_with("world-") && last.ends_with(".zip") && !names.iter().any(|n| n == last) {
            names.push(last.to_string());
        }
    }
    names.sort();
    names.reverse();
    let mut removed = Vec::new();
    for name in names.into_iter().skip(keep) {
        let url = format!("{base}/{name}");
        let mut dreq = cloud_agent().delete(&url);
        if let Some(a) = auth_header(s) {
            dreq = dreq.set("Authorization", &a);
        }
        match dreq.call() {
            Ok(_) => removed.push(name),
            Err(ureq::Error::Status(code, _)) if (200..300).contains(&code) => removed.push(name),
            _ => {}
        }
    }
    removed
}

/// 每次备份完成后调用：开了云备份就上传，返回远端地址；没开返回 Ok(None)。
pub fn sync_cloud(data_dir: &Path, id: &str, file: &str) -> Result<Option<String>, String> {
    let s = load(data_dir);
    if !s.cloud_enabled || s.cloud_url.trim().is_empty() {
        return Ok(None);
    }
    let src = crate::config::backup_dir(data_dir, id).join(file);
    if !src.is_file() {
        return Err(format!("源备份不存在：{file}"));
    }
    let url = upload_to(&s, &src, file)?;
    let removed = prune_cloud(&s, s.cloud_keep);
    if !removed.is_empty() {
        crate::supervisor::log_daemon(data_dir, &format!("{id}: 云端清理旧备份 {}", removed.join(", ")));
    }
    Ok(Some(url))
}

/// 测试 WebDAV 连通性：用 PROPFIND 问一下目录在不在；patch 里的字段先覆盖当前设置（方便保存前先测）。
pub fn test_cloud(data_dir: &Path, patch: &Value) -> Result<String, String> {
    let mut s = load(data_dir);
    if !patch.is_null() {
        merge_patch(&mut s, patch)?;
    }
    let u = s.cloud_url.trim().trim_end_matches('/');
    if u.is_empty() {
        return Err("还没有填写 WebDAV 目录地址".into());
    }
    if !(u.starts_with("https://") || u.starts_with("http://")) {
        return Err("WebDAV 地址必须以 https:// 或 http:// 开头".into());
    }
    let mut req = cloud_agent().request("PROPFIND", u).set("Depth", "0");
    if let Some(a) = auth_header(&s) {
        req = req.set("Authorization", &a);
    }
    match req.call() {
        Ok(r) => Ok(format!("连接成功（HTTP {}）", r.status())),
        Err(ureq::Error::Status(code, _)) if code == 207 || code == 200 || code == 204 => Ok(format!("连接成功（HTTP {code}）")),
        Err(ureq::Error::Status(code, _)) => {
            let tip = match code {
                401 => "用户名或密码不对",
                403 => "没有访问权限",
                404 => "目录不存在，请先在网盘里建好这个文件夹",
                405 => "服务端不支持 PROPFIND，可能不是 WebDAV 地址",
                _ => "请检查地址",
            };
            Err(format!("WebDAV 返回 HTTP {code}：{tip}"))
        }
        Err(e) => Err(format!("连接失败：{e}")),
    }
}

/// 旧备份定时复检：每 10 分钟看一眼，把距上次校验超过 N 天（或从没校验过）的备份重新校验一遍。
/// 未通过时写日志 / audit 并发 Webhook 通知。
pub fn recheck_loop(data_dir: PathBuf) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(30));
        loop {
            let s = load(&data_dir);
            if s.backup_recheck_enabled {
                let days = s.backup_recheck_days.clamp(1, 90) as i64;
                let now = chrono::Local::now().timestamp();
                if let Ok(rd) = std::fs::read_dir(data_dir.join("services")) {
                    let mut ids: Vec<String> = rd
                        .flatten()
                        .filter(|e| e.path().is_dir())
                        .filter_map(|e| e.file_name().into_string().ok())
                        .collect();
                    ids.sort();
                    for id in ids {
                        let bdir = crate::config::backup_dir(&data_dir, &id);
                        let mut files: Vec<String> = match std::fs::read_dir(&bdir) {
                            Ok(rd) => rd
                                .flatten()
                                .map(|e| e.file_name().to_string_lossy().to_string())
                                .filter(|n| n.starts_with("world-") && n.ends_with(".zip"))
                                .collect(),
                            Err(_) => continue,
                        };
                        files.sort();
                        files.reverse(); // 新到旧
                        let vmap = crate::config::load_verify_map(&data_dir, &id);
                        for file in files {
                            let last_ts = vmap.get(&file).and_then(|v| v["ts"].as_i64()).unwrap_or(0);
                            if now - last_ts < days * 86400 {
                                continue;
                            }
                            match crate::config::verify_backup(&data_dir, &id, &file) {
                                Ok(v) => {
                                    if v["ok"].as_bool() == Some(true) {
                                        crate::supervisor::log_daemon(&data_dir, &format!("{id}: 旧备份复检通过 {file}"));
                                        crate::supervisor::audit(&data_dir, &id, &format!("backup recheck ok: {file}"));
                                    } else {
                                        let problems = v["problems"]
                                            .as_array()
                                            .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("；"))
                                            .unwrap_or_default();
                                        crate::supervisor::log_daemon(&data_dir, &format!("{id}: 旧备份复检未通过 {file}: {problems}"));
                                        crate::supervisor::audit(&data_dir, &id, &format!("backup recheck FAILED: {file}: {problems}"));
                                        crate::notify::event(&data_dir, &format!("{id} 旧备份复检未通过"), &format!("{file}：{problems}"));
                                    }
                                }
                                Err(e) => {
                                    crate::supervisor::log_daemon(&data_dir, &format!("{id}: 旧备份复检失败 {file}: {e}"));
                                }
                            }
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(600));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(b64(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(b64(b"a"), "YQ==");
        assert_eq!(b64(b"ab"), "YWI=");
        assert_eq!(b64(b"abc"), "YWJj");
    }

    #[test]
    fn patch_keeps_masked_password_and_validates_days() {
        let dir = std::env::temp_dir().join(format!("vn-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let s = apply_patch(&dir, &json!({"cloud_password": "secret", "cloud_url": "https://dav.example.com/VineNode/"})).unwrap();
        assert_eq!(s.cloud_url, "https://dav.example.com/VineNode");
        let s2 = apply_patch(&dir, &json!({"cloud_password": MASK, "cloud_username": "u"})).unwrap();
        assert_eq!(s2.cloud_password, "secret");
        assert_eq!(s2.cloud_username, "u");
        assert!(apply_patch(&dir, &json!({"backup_recheck_days": 0})).is_err());
        assert!(apply_patch(&dir, &json!({"cloud_enabled": true, "cloud_url": "ftp://x"})).is_err());
        let j = config_json(&dir);
        assert_eq!(j["cloud_password"], MASK);
        assert_eq!(j["cloud_password_set"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }
}