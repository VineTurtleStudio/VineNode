//! Plugins / mods management for Minecraft services (list / enable / disable / delete /
//! Modrinth search & install).

use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use vinenode_core::ServiceConfig;

#[derive(Clone, Debug)]
pub struct AddonKind {
    /// "plugins" or "mods"
    pub dir: &'static str,
    /// "paper" or "fabric"
    pub loader: &'static str,
    /// Modrinth project_type: "plugin" or "mod"
    pub project_type: &'static str,
}

/// 按工作目录里的文件判断是插件服还是模组服。
pub fn detect(cfg: &ServiceConfig) -> AddonKind {
    let wd = Path::new(&cfg.workdir);
    let names: Vec<String> = std::fs::read_dir(wd)
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect())
        .unwrap_or_default();
    let fabric = names.iter().any(|n| n.starts_with("fabric-server"));
    let has_mods = wd.join("mods").is_dir();
    let has_plugins = wd.join("plugins").is_dir();
    if fabric || (has_mods && !has_plugins) {
        AddonKind { dir: "mods", loader: "fabric", project_type: "mod" }
    } else {
        AddonKind { dir: "plugins", loader: "paper", project_type: "plugin" }
    }
}

/// 从服务端 jar 文件名猜 Minecraft 版本：paper-1.21.11-133.jar / paper-26.4.1-81.jar / fabric-server-mc.1.21.11-…
pub fn minecraft_version(cfg: &ServiceConfig) -> Option<String> {
    let wd = Path::new(&cfg.workdir);
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(wd) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if !name.ends_with(".jar") {
                continue;
            }
            let stem = name.trim_end_matches(".jar");
            let toks: Vec<&str> = stem.split('-').collect();
            for tok in toks.iter() {
                let t = strip_loader_prefix(tok);
                if looks_like_version(&t) {
                    candidates.push(t);
                    break;
                }
            }
        }
    }
    candidates.sort();
    candidates.pop()
}

fn strip_loader_prefix(t: &str) -> String {
    let t = t.trim_start_matches("mc");
    t.trim_start_matches('.').to_string()
}

fn looks_like_version(t: &str) -> bool {
    let t = t.trim();
    if t.is_empty() || !t.starts_with(|c: char| c.is_ascii_digit()) || !t.contains('.') {
        return false;
    }
    t.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-')
}

fn dir_of(cfg: &ServiceConfig, k: &AddonKind) -> PathBuf {
    Path::new(&cfg.workdir).join(k.dir)
}

fn valid_file(file: &str) -> Result<(), String> {
    let lower = file.to_lowercase();
    if file.contains('/') || file.contains('\\') || file.contains("..") || file.trim().is_empty() {
        return Err("文件名不合法".into());
    }
    if !(lower.ends_with(".jar") || lower.ends_with(".jar.disabled")) {
        return Err("只支持 .jar 插件/模组文件".into());
    }
    Ok(())
}

pub fn list(cfg: &ServiceConfig) -> Value {
    let k = detect(cfg);
    let dir = dir_of(cfg, &k);
    let mut items: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let lower = name.to_lowercase();
            if !(lower.ends_with(".jar") || lower.ends_with(".jar.disabled")) {
                continue;
            }
            let md = e.metadata().ok();
            let modified = md.as_ref().and_then(|m| m.modified().ok()).map(|t| {
                chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string()
            });
            items.push(json!({
                "name": name,
                "enabled": lower.ends_with(".jar"),
                "bytes": md.map(|m| m.len()).unwrap_or(0),
                "modified": modified,
            }));
        }
    }
    items.sort_by(|a, b| {
        let ea = a["enabled"].as_bool().unwrap_or(false);
        let eb = b["enabled"].as_bool().unwrap_or(false);
        eb.cmp(&ea).then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    json!({
        "dir": dir.display().to_string(),
        "kind": k.dir,
        "loader": k.loader,
        "exists": dir.is_dir(),
        "mc_version": minecraft_version(cfg),
        "items": items,
    })
}

pub fn toggle(cfg: &ServiceConfig, file: &str) -> Result<Value, String> {
    valid_file(file)?;
    let k = detect(cfg);
    let dir = dir_of(cfg, &k);
    let src = dir.join(file);
    if !src.is_file() {
        return Err(format!("文件不存在：{file}"));
    }
    let (dst_name, enabled) = if file.to_lowercase().ends_with(".disabled") {
        (file[..file.len() - ".disabled".len()].to_string(), true)
    } else {
        (format!("{file}.disabled"), false)
    };
    let dst = dir.join(&dst_name);
    if dst.exists() {
        return Err(format!("目标文件已存在：{dst_name}"));
    }
    std::fs::rename(&src, &dst).map_err(|e| format!("重命名失败：{e}"))?;
    Ok(json!({ "name": dst_name, "enabled": enabled, "restart_required": true }))
}

pub fn delete(cfg: &ServiceConfig, file: &str) -> Result<Value, String> {
    valid_file(file)?;
    let k = detect(cfg);
    let p = dir_of(cfg, &k).join(file);
    if !p.is_file() {
        return Err(format!("文件不存在：{file}"));
    }
    std::fs::remove_file(&p).map_err(|e| format!("删除失败：{e}"))?;
    Ok(json!({ "deleted": file, "restart_required": true }))
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .user_agent("VineNode/0.2 (local server manager)")
        .build()
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn http_err(url: &str, e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("{url} 返回 HTTP {code}"),
        other => format!("请求 {url} 失败：{other}"),
    }
}

fn get_json(url: &str) -> Result<Value, String> {
    let r = agent().get(url).call().map_err(|e| http_err(url, e))?;
    r.into_json::<Value>().map_err(|e| format!("解析响应失败：{e}"))
}

/// 在 Modrinth 搜索插件/模组（按当前服务端类型）。
pub fn search(cfg: &ServiceConfig, query: &str) -> Result<Value, String> {
    let k = detect(cfg);
    let q = query.trim();
    if q.is_empty() {
        return Err("请输入要搜索的名称".into());
    }
    let facets = format!("[[\"project_type:{}\"]]", k.project_type);
    let url = format!(
        "https://api.modrinth.com/v2/search?query={}&limit=10&index=relevance&facets={}",
        enc(q),
        enc(&facets)
    );
    let v = get_json(&url)?;
    let hits: Vec<Value> = v["hits"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|h| {
            json!({
                "project_id": h["project_id"],
                "slug": h["slug"],
                "title": h["title"],
                "description": h["description"],
                "downloads": h["downloads"],
                "icon_url": h["icon_url"],
                "author": h["author"],
            })
        })
        .collect();
    Ok(json!({ "loader": k.loader, "kind": k.dir, "mc_version": minecraft_version(cfg), "hits": hits }))
}

/// 从 Modrinth 安装指定项目：按当前 MC 版本与加载器挑一个文件下载到 plugins/ 或 mods/。
pub fn install_from_modrinth(cfg: &ServiceConfig, project_id: &str) -> Result<Value, String> {
    let pid = project_id.trim();
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("项目 ID 不合法".into());
    }
    let k = detect(cfg);
    let mc = minecraft_version(cfg);
    let wanted_loaders: Vec<&str> = match k.loader {
        "fabric" => vec!["fabric"],
        _ => vec!["paper", "spigot", "bukkit", "purpur"],
    };

    let fetch_versions = |with_mc: bool| -> Result<Vec<Value>, String> {
        let url = match (&mc, with_mc) {
            (Some(v), true) => format!(
                "https://api.modrinth.com/v2/project/{}/version?game_versions={}",
                pid,
                enc(&format!("[\"{v}\"]"))
            ),
            _ => format!("https://api.modrinth.com/v2/project/{}/version", pid),
        };
        Ok(get_json(&url)?.as_array().cloned().unwrap_or_default())
    };

    // 先按当前 MC 版本过滤，找不到再放宽
    let mut versions = fetch_versions(true)?;
    if versions.is_empty() {
        versions = fetch_versions(false)?;
    }
    if versions.is_empty() {
        return Err("这个项目还没有发布任何版本".into());
    }
    // 优先匹配加载器
    let chosen = versions
        .iter()
        .find(|v| {
            v["loaders"]
                .as_array()
                .map(|ls| ls.iter().any(|l| wanted_loaders.contains(&l.as_str().unwrap_or(""))))
                .unwrap_or(false)
        })
        .cloned()
        .unwrap_or_else(|| versions[0].clone());
    let files = chosen["files"].as_array().cloned().unwrap_or_default();
    let file = files
        .iter()
        .find(|f| f["primary"].as_bool().unwrap_or(false))
        .or_else(|| files.first())
        .ok_or("该版本没有可下载的文件")?;
    let url = file["url"].as_str().ok_or("下载地址缺失")?.to_string();
    let filename = file["filename"].as_str().ok_or("文件名缺失")?.to_string();
    let version_number = chosen["version_number"].as_str().unwrap_or("").to_string();
    let installed = install_from_url(cfg, &url, &filename)?;
    Ok(json!({
        "file": installed["file"],
        "bytes": installed["bytes"],
        "version": version_number,
        "loader": chosen["loaders"],
        "game_versions": chosen["game_versions"],
        "restart_required": true,
    }))
}

/// 从任意 https 的 .jar 地址安装到 plugins/ 或 mods/。
pub fn install_from_url(cfg: &ServiceConfig, url: &str, filename: &str) -> Result<Value, String> {
    let u = url.trim();
    if !u.starts_with("https://") {
        return Err("只支持 https 下载地址".into());
    }
    let mut fname = filename.trim().to_string();
    if fname.is_empty() {
        fname = u.split('?').next().unwrap_or(u).rsplit('/').next().unwrap_or("").to_string();
    }
    if !fname.to_lowercase().ends_with(".jar") {
        if fname.is_empty() {
            fname = "addon.jar".into();
        } else {
            fname.push_str(".jar");
        }
    }
    valid_file(&fname)?;
    let k = detect(cfg);
    let dir = dir_of(cfg, &k);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败：{e}"))?;
    let dst = dir.join(&fname);
    if dst.exists() {
        return Err(format!("已存在同名文件 {fname}，请先删除旧文件再安装"));
    }
    let resp = agent().get(u).call().map_err(|e| http_err(u, e))?;
    let tmp = dir.join(format!(".{fname}.vnpart"));
    let mut reader = resp.into_reader();
    let mut out = std::fs::File::create(&tmp).map_err(|e| format!("创建临时文件失败：{e}"))?;
    let n = std::io::copy(&mut reader, &mut out).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("下载失败：{e}")
    })?;
    drop(out);
    if n < 1024 {
        let _ = std::fs::remove_file(&tmp);
        return Err("下载的文件太小，可能不是有效的 jar".into());
    }
    std::fs::rename(&tmp, &dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("保存文件失败：{e}")
    })?;
    Ok(json!({ "file": fname, "bytes": n, "dir": dir.display().to_string(), "restart_required": true }))
}

// keep Read import used on all rustc versions
#[allow(dead_code)]
fn _touch_read<R: Read>(_r: &R) {}