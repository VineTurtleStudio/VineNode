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

/// 从单个 jar 文件名猜 Minecraft 版本：paper-1.21.11-133.jar / fabric-server-mc.1.21.11-1.1.4.jar
pub fn version_from_jar_name(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    if !lower.ends_with(".jar") {
        return None;
    }
    let stem = lower.trim_end_matches(".jar");
    for tok in stem.split('-') {
        let t = strip_loader_prefix(tok);
        if looks_like_version(&t) {
            return Some(t);
        }
    }
    None
}

/// 从服务端 jar 文件名猜 Minecraft 版本：paper-1.21.11-133.jar / paper-26.4.1-81.jar / fabric-server-mc.1.21.11-…
pub fn minecraft_version(cfg: &ServiceConfig) -> Option<String> {
    let wd = Path::new(&cfg.workdir);
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(wd) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(v) = version_from_jar_name(&name) {
                candidates.push(v);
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

// ---------- Modrinth update check (sha1 → latest version via /v2/version_files/update) ----------

fn file_sha1(p: &Path) -> Option<String> {
    use sha1::{Digest, Sha1};
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let out = h.finalize();
    let mut s = String::with_capacity(40);
    for b in out {
        s.push_str(&format!("{b:02x}"));
    }
    Some(s)
}

struct UpdCand {
    file: String,
    project_id: String,
    latest_version: String,
    latest_file: String,
    url: String,
    latest_sha1: String,
}

/// 批量查更新：把每个已装 jar 的 sha1 发给 Modrinth，返回有新版且匹配当前加载器/游戏版本的条目。
fn find_updates(cfg: &ServiceConfig) -> Result<Vec<UpdCand>, String> {
    let k = detect(cfg);
    let dir = dir_of(cfg, &k);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mc = minecraft_version(cfg);
    let wanted_loaders: Vec<&str> = match k.loader {
        "fabric" => vec!["fabric"],
        _ => vec!["paper", "spigot", "bukkit", "purpur"],
    };
    let mut hashes: Vec<Value> = Vec::new();
    let mut by_hash: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let lower = name.to_lowercase();
            if !(lower.ends_with(".jar") || lower.ends_with(".jar.disabled")) {
                continue;
            }
            if let Some(h) = file_sha1(&e.path()) {
                hashes.push(Value::String(h.clone()));
                by_hash.insert(h, name);
            }
        }
    }
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    let body = json!({ "hashes": hashes, "algorithm": "sha1" });
    let resp = agent()
        .post("https://api.modrinth.com/v2/version_files/update")
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
        .map_err(|e| http_err("https://api.modrinth.com/v2/version_files/update", e))?;
    let v: Value = resp.into_json().map_err(|e| format!("解析响应失败：{e}"))?;
    let map = v.as_object().cloned().unwrap_or_default();
    let mut out: Vec<UpdCand> = Vec::new();
    for (hash, mut ver) in map {
        let Some(local_file) = by_hash.get(&hash) else { continue };
        let compatible = |v: &Value| -> bool {
            let loaders_ok = v["loaders"]
                .as_array()
                .map(|ls| ls.iter().any(|l| wanted_loaders.contains(&l.as_str().unwrap_or(""))))
                .unwrap_or(false);
            let game_ok = match &mc {
                Some(m) => v["game_versions"].as_array().map(|gs| gs.iter().any(|g| g.as_str() == Some(m.as_str()))).unwrap_or(false),
                None => true,
            };
            loaders_ok && game_ok
        };
        // /version_files/update 给的是项目的最新版（可能是 Velocity/Velocity 等别的平台），
        // 不兼容当前加载器/游戏版本时，再到项目版本列表里按加载器 + 游戏版本筛最新的一版。
        if !compatible(&ver) {
            match latest_compatible(&ver["project_id"].as_str().unwrap_or(""), &wanted_loaders, mc.as_deref()) {
                Some(v2) => ver = v2,
                None => continue,
            }
        }
        let files = ver["files"].as_array().cloned().unwrap_or_default();
        let Some(f) = files.iter().find(|f| f["primary"].as_bool().unwrap_or(false)).or_else(|| files.first()) else { continue };
        let latest_sha1 = f["hashes"]["sha1"].as_str().unwrap_or("").to_string();
        if latest_sha1.eq_ignore_ascii_case(&hash) {
            continue;
        }
        out.push(UpdCand {
            file: local_file.clone(),
            project_id: ver["project_id"].as_str().unwrap_or("").to_string(),
            latest_version: ver["version_number"].as_str().unwrap_or("").to_string(),
            latest_file: f["filename"].as_str().unwrap_or("").to_string(),
            url: f["url"].as_str().unwrap_or("").to_string(),
            latest_sha1,
        });
    }
    out.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(out)
}

/// 在项目版本列表里挑最新一个兼容当前加载器（和已知 MC 版本）的版本。
fn latest_compatible(project_id: &str, wanted_loaders: &[&str], mc: Option<&str>) -> Option<Value> {
    if project_id.is_empty() || !project_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    let loaders_json: Vec<String> = wanted_loaders.iter().map(|l| format!("\"{l}\"")).collect();
    let mut url = format!(
        "https://api.modrinth.com/v2/project/{}/version?loaders={}",
        project_id,
        enc(&format!("[{}]", loaders_json.join(",")))
    );
    if let Some(m) = mc {
        url.push_str(&format!("&game_versions={}", enc(&format!("[\"{m}\"]"))));
    }
    let arr = get_json(&url).ok()?.as_array().cloned().unwrap_or_default();
    arr.into_iter().find(|v| {
        let loaders_ok = v["loaders"]
            .as_array()
            .map(|ls| ls.iter().any(|l| wanted_loaders.contains(&l.as_str().unwrap_or(""))))
            .unwrap_or(false);
        let game_ok = match mc {
            Some(m) => v["game_versions"].as_array().map(|gs| gs.iter().any(|g| g.as_str() == Some(m))).unwrap_or(false),
            None => true,
        };
        loaders_ok && game_ok
    })
}

/// 检查可更新的插件/模组（返回列表，不修改任何文件）。
pub fn check_updates(cfg: &ServiceConfig) -> Result<Value, String> {
    let k = detect(cfg);
    let cands = find_updates(cfg)?;
    let items: Vec<Value> = cands
        .iter()
        .map(|c| {
            json!({
                "file": c.file,
                "project_id": c.project_id,
                "version": c.latest_version,
                "latest_file": c.latest_file,
            })
        })
        .collect();
    Ok(json!({ "loader": k.loader, "kind": k.dir, "mc_version": minecraft_version(cfg), "updates": items }))
}

/// 更新单个插件/模组：下载新版，校验 sha1，删除旧文件，落地新文件。服务运行中也可做，重启后生效。
pub fn update_addon(cfg: &ServiceConfig, file: &str) -> Result<Value, String> {
    valid_file(file)?;
    let k = detect(cfg);
    let dir = dir_of(cfg, &k);
    let src = dir.join(file);
    if !src.is_file() {
        return Err(format!("文件不存在：{file}"));
    }
    let cands = find_updates(cfg)?;
    let c = cands
        .into_iter()
        .find(|x| x.file.eq_ignore_ascii_case(file))
        .ok_or_else(|| "Modrinth 上没有查到该文件对应的新版本（可能不是从 Modrinth 下载的，或已是最新）".to_string())?;
    if !c.url.starts_with("https://") {
        return Err("下载地址不是 https".into());
    }
    let mut new_name = c.latest_file.trim().to_string();
    if !new_name.to_lowercase().ends_with(".jar") {
        new_name = format!("{}.jar", new_name.trim_end_matches(".jar"));
    }
    valid_file(&new_name)?;
    let tmp = dir.join(format!(".{new_name}.vnupd"));
    let resp = agent().get(&c.url).call().map_err(|e| http_err(&c.url, e))?;
    let mut out = std::fs::File::create(&tmp).map_err(|e| format!("创建临时文件失败：{e}"))?;
    std::io::copy(&mut resp.into_reader(), &mut out).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("下载失败：{e}")
    })?;
    drop(out);
    if let Some(got) = file_sha1(&tmp) {
        if !got.eq_ignore_ascii_case(&c.latest_sha1) {
            let _ = std::fs::remove_file(&tmp);
            return Err("下载的文件校验失败（sha1 不一致），已放弃更新".into());
        }
    }
    let dst = dir.join(&new_name);
    // 旧文件若与新文件同名则直接覆盖；不同名时先改名旧文件再落地，失败可回滚
    let backup_old = if !new_name.eq_ignore_ascii_case(file) { Some(dir.join(format!(".{file}.vnold"))) } else { None };
    if let Some(old) = &backup_old {
        std::fs::rename(&src, old).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("移走旧文件失败：{e}")
        })?;
    }
    if let Err(e) = std::fs::rename(&tmp, &dst) {
        if let Some(old) = &backup_old {
            let _ = std::fs::rename(old, &src);
        }
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("保存新文件失败：{e}"));
    }
    if let Some(old) = &backup_old {
        let _ = std::fs::remove_file(old);
    }
    Ok(json!({
        "old_file": file,
        "file": new_name,
        "version": c.latest_version,
        "bytes": dst.metadata().map(|m| m.len()).unwrap_or(0),
        "restart_required": true,
    }))
}

// keep Read import used on all rustc versions
#[allow(dead_code)]
fn _touch_read<R: Read>(_r: &R) {}