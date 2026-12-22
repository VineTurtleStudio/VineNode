//! Config page + world backups for a single service.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use vinenode_core::schema::{self, FieldKind};
use vinenode_core::{PropertiesFile, RestartPolicy, ServiceConfig};

// ---------- server.properties ----------

pub fn props_path(cfg: &ServiceConfig) -> PathBuf {
    Path::new(&cfg.workdir).join("server.properties")
}

pub fn read_props(cfg: &ServiceConfig) -> Result<Value, String> {
    let path = props_path(cfg);
    let file = PropertiesFile::read(&path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    let mut entries = Vec::new();
    for (k, v) in file.pairs() {
        match schema::meta_for(&k) {
            Some(m) => entries.push(json!({
                "key": k, "value": v, "label": m.label, "group": m.group, "kind": m.kind,
                "desc": m.desc, "restart": m.restart, "known": true
            })),
            None => entries.push(json!({
                "key": k, "value": v, "label": k, "group": "其他", "kind": {"type": "str"},
                "desc": "", "restart": false, "known": false
            })),
        }
    }
    Ok(json!({
        "path": path.display().to_string(),
        "groups": schema::group_order(),
        "entries": entries
    }))
}

fn validate_value(key: &str, value: &str) -> Result<(), String> {
    if value.contains('\n') || value.contains('\r') {
        return Err(format!("{key}: 值不能包含换行"));
    }
    if let Some(meta) = schema::meta_for(key) {
        match &meta.kind {
            FieldKind::Bool => {
                if value != "true" && value != "false" {
                    return Err(format!("{} 只能是 true / false", meta.label));
                }
            }
            FieldKind::Int => {
                if value.trim().parse::<i64>().is_err() {
                    return Err(format!("{} 必须是整数", meta.label));
                }
            }
            FieldKind::Enum(opts) => {
                if !opts.iter().any(|o| *o == value) {
                    return Err(format!("{} 只能取 {}", meta.label, opts.join(" / ")));
                }
            }
            FieldKind::Str => {}
        }
    }
    Ok(())
}

/// Apply `changes` to `server.properties`. Only changed keys are written; a backup is made first.
pub fn write_props(cfg: &ServiceConfig, changes: &BTreeMap<String, String>) -> Result<Value, String> {
    let path = props_path(cfg);
    let mut file = PropertiesFile::read(&path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    let mut applied = Vec::new();
    for (k, v) in changes {
        if k.trim().is_empty() || k.contains('=') || k.contains('\n') || k.contains('\r') {
            return Err(format!("非法键名：{k:?}"));
        }
        validate_value(k, v)?;
        if file.get(k).as_deref() != Some(v.as_str()) {
            file.set(k, v);
            applied.push(k.clone());
        }
    }
    let backup = file.save().map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(json!({
        "applied": applied,
        "backup": backup.map(|p| p.display().to_string())
    }))
}

// ---------- service.toml settings (JVM memory / restart policy / autostart) ----------

fn parse_mb(s: &str) -> Option<u64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let (num, mult) = match t.chars().last()? {
        'g' | 'G' => (&t[..t.len() - 1], 1024),
        'm' | 'M' => (&t[..t.len() - 1], 1),
        _ => (t, 1),
    };
    let n: u64 = num.parse().ok()?;
    Some(n * mult)
}

pub fn read_settings(cfg: &ServiceConfig) -> Value {
    json!({
        "id": cfg.id,
        "name": cfg.name,
        "kind": cfg.kind.as_str(),
        "workdir": cfg.workdir,
        "xms": cfg.launch.xms,
        "xmx": cfg.launch.xmx,
        "policy": cfg.restart.policy,
        "max_failures": cfg.restart.max_failures,
        "backoff": cfg.restart.backoff,
        "port": cfg.health.port,
        "startup_pattern": cfg.health.startup_pattern,
        "autostart": cfg.autostart.enabled,
        "java": cfg.launch.java,
        "log_file": "",
    })
}

pub fn service_toml_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("services").join(id).join("service.toml")
}

/// Update a subset of service.toml in place (keeps comments/layout via toml_edit) and
/// return the new values so the caller can mirror them into the live config.
pub fn write_settings(
    data_dir: &Path,
    cfg: &ServiceConfig,
    xms: Option<String>,
    xmx: Option<String>,
    policy: Option<String>,
    autostart: Option<bool>,
    java: Option<String>,
) -> Result<Value, String> {
    let path = service_toml_path(data_dir, &cfg.id);
    let raw = std::fs::read_to_string(&path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    let mut doc: toml_edit::DocumentMut = raw.parse().map_err(|e| format!("解析 service.toml 失败: {e}"))?;

    if let Some(v) = &xms {
        if parse_mb(v).is_none() {
            return Err("Xms 格式应为 512M / 2G 这类写法".into());
        }
    }
    if let Some(v) = &xmx {
        if parse_mb(v).is_none() {
            return Err("Xmx 格式应为 512M / 2G 这类写法".into());
        }
    }
    let new_xms = xms.clone().or_else(|| cfg.launch.xms.clone());
    let new_xmx = xmx.clone().or_else(|| cfg.launch.xmx.clone());
    if let (Some(a), Some(b)) = (new_xms.as_deref().and_then(parse_mb), new_xmx.as_deref().and_then(parse_mb)) {
        if a > b {
            return Err("Xms 不能大于 Xmx".into());
        }
    }

    if xms.is_some() || xmx.is_some() {
        let launch = doc
            .as_table_mut()
            .entry("launch")
            .or_insert(toml_edit::table())
            .as_table_mut()
            .ok_or("service.toml 的 launch 不是表")?;
        if let Some(v) = &xms {
            launch["xms"] = toml_edit::value(v.clone());
        }
        if let Some(v) = &xmx {
            launch["xmx"] = toml_edit::value(v.clone());
        }
    }

    let new_java: Option<String> = match &java {
        Some(v) if !v.trim().is_empty() => {
            let p = v.trim();
            if !Path::new(p).is_file() {
                return Err(format!("找不到 Java 可执行文件：{p}"));
            }
            Some(p.to_string())
        }
        Some(_) => None,
        None => cfg.launch.java.clone(),
    };
    if let Some(jv) = &java {
        let launch = doc
            .as_table_mut()
            .entry("launch")
            .or_insert(toml_edit::table())
            .as_table_mut()
            .ok_or("service.toml 的 launch 不是表")?;
        if jv.trim().is_empty() {
            launch.remove("java");
        } else {
            launch["java"] = toml_edit::value(jv.trim().to_string());
        }
    }

    if let Some(p) = &policy {
        if !matches!(p.as_str(), "always" | "on-failure" | "never") {
            return Err("重启策略只能是 always / on-failure / never".into());
        }
        let restart = doc
            .as_table_mut()
            .entry("restart")
            .or_insert(toml_edit::table())
            .as_table_mut()
            .ok_or("service.toml 的 restart 不是表")?;
        restart["policy"] = toml_edit::value(p.clone());
    }

    if let Some(a) = autostart {
        let auto = doc
            .as_table_mut()
            .entry("autostart")
            .or_insert(toml_edit::table())
            .as_table_mut()
            .ok_or("service.toml 的 autostart 不是表")?;
        auto["enabled"] = toml_edit::value(a);
    }

    std::fs::write(&path, doc.to_string()).map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    Ok(json!({
        "xms": new_xms,
        "xmx": new_xmx,
        "policy": policy.map(|p| p.to_string()).unwrap_or_else(|| match cfg.restart.policy { RestartPolicy::Always => "always".into(), RestartPolicy::OnFailure => "on-failure".into(), RestartPolicy::Never => "never".into() }),
        "autostart": autostart.unwrap_or(cfg.autostart.enabled),
        "java": new_java,
    }))
}

// ---------- world backups ----------

pub fn backup_dir(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("services").join(id).join("backups")
}

pub fn list_backups(data_dir: &Path, id: &str) -> Value {
    let dir = backup_dir(data_dir, id);
    let mut items: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("zip") {
                continue;
            }
            let md = e.metadata().ok();
            items.push(json!({
                "file": e.file_name().to_string_lossy(),
                "bytes": md.as_ref().map(|m| m.len()).unwrap_or(0),
                "modified": md.and_then(|m| m.modified().ok()).map(|t| chrono::DateTime::<chrono::Local>::from(t).to_rfc3339()),
            }));
        }
    }
    items.sort_by(|a, b| b["file"].as_str().cmp(&a["file"].as_str()));
    json!({ "dir": dir.display().to_string(), "items": items })
}

fn world_dir(cfg: &ServiceConfig) -> PathBuf {
    let name = PropertiesFile::read(&props_path(cfg))
        .ok()
        .and_then(|f| f.get("level-name"))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "world".into());
    Path::new(&cfg.workdir).join(name.trim())
}

fn add_tree(zip: &mut zip::ZipWriter<std::fs::File>, root: &Path, dir: &Path, files: &mut u64) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("读取 {} 失败: {e}", dir.display()))?;
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            add_tree(zip, root, &p, files).ok();
        } else {
            // session.lock is held by a running server; harmless to skip
            if name == "session.lock" {
                continue;
            }
            let rel = p.strip_prefix(root).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file(rel, opts).map_err(|e| format!("压缩 {name} 失败: {e}"))?;
            let mut f = std::fs::File::open(&p).map_err(|e| format!("打开 {name} 失败: {e}"))?;
            std::io::copy(&mut f, zip).map_err(|e| format!("写入 {name} 失败: {e}"))?;
            *files += 1;
        }
    }
    Ok(())
}

pub fn create_backup(data_dir: &Path, cfg: &ServiceConfig) -> Result<Value, String> {
    let world = world_dir(cfg);
    if !world.is_dir() {
        return Err(format!("世界目录不存在：{}", world.display()));
    }
    let dir = backup_dir(data_dir, &cfg.id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let file_name = format!("world-{stamp}.zip");
    let path = dir.join(&file_name);
    let out = std::fs::File::create(&path).map_err(|e| format!("创建 {} 失败: {e}", path.display()))?;
    let mut zip = zip::ZipWriter::new(out);
    let mut files = 0u64;
    add_tree(&mut zip, &world, &world, &mut files)?;
    zip.finish().map_err(|e| format!("完成压缩失败: {e}"))?;
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok(json!({ "file": file_name, "bytes": bytes, "files": files }))
}

pub fn restore_backup(data_dir: &Path, cfg: &ServiceConfig, file: &str) -> Result<Value, String> {
    if file.contains('/') || file.contains('\\') || file.contains("..") || !file.ends_with(".zip") {
        return Err("备份文件名不合法".into());
    }
    let dir = backup_dir(data_dir, &cfg.id);
    let src = dir.join(file);
    if !src.is_file() {
        return Err(format!("备份不存在：{file}"));
    }
    let workdir = Path::new(&cfg.workdir);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let tmp = workdir.join(format!(".vn-restore-{stamp}"));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&src).map_err(|e| e.to_string())?).map_err(|e| format!("打开备份失败: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("读取备份失败: {e}"))?;
        let name = entry.enclosed_name().map(|p| p.to_path_buf()).ok_or("备份内含有非法路径")?;
        let dest = tmp.join(&name);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            let _ = out.flush();
        }
    }
    let world = world_dir(cfg);
    let mut moved_to = None;
    if world.exists() {
        let old = world.with_file_name(format!(
            "{}.before-restore-{stamp}",
            world.file_name().and_then(|n| n.to_str()).unwrap_or("world")
        ));
        std::fs::rename(&world, &old).map_err(|e| format!("移走现有世界失败: {e}"))?;
        moved_to = Some(old);
    }
    if let Err(e) = std::fs::rename(&tmp, &world) {
        // try to put the old world back
        if let Some(old) = &moved_to {
            let _ = std::fs::rename(old, &world);
        }
        return Err(format!("替换世界目录失败: {e}"));
    }
    Ok(json!({
        "restored": file,
        "world": world.display().to_string(),
        "previous_world": moved_to.map(|p| p.display().to_string())
    }))
}

pub fn delete_backup(data_dir: &Path, id: &str, file: &str) -> Result<Value, String> {
    if file.contains('/') || file.contains('\\') || file.contains("..") || !file.ends_with(".zip") {
        return Err("备份文件名不合法".into());
    }
    let path = backup_dir(data_dir, id).join(file);
    if !path.is_file() {
        return Err(format!("备份不存在：{file}"));
    }
    std::fs::remove_file(&path).map_err(|e| format!("删除失败: {e}"))?;
    Ok(json!({ "deleted": file }))
}
// ---------- scheduled backups (data/services/<id>/backup.json) ----------

fn default_interval_hours() -> u64 {
    6
}
fn default_keep() -> usize {
    10
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BackupSchedule {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_interval_hours")]
    pub interval_hours: u64,
    #[serde(default = "default_keep")]
    pub keep: usize,
    #[serde(default)]
    pub last_run_at: Option<String>,
}

impl Default for BackupSchedule {
    fn default() -> Self {
        Self { enabled: false, interval_hours: default_interval_hours(), keep: default_keep(), last_run_at: None }
    }
}

pub fn schedule_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("services").join(id).join("backup.json")
}

pub fn load_schedule(data_dir: &Path, id: &str) -> BackupSchedule {
    std::fs::read_to_string(schedule_path(data_dir, id))
        .ok()
        .and_then(|t| serde_json::from_str::<BackupSchedule>(&t).ok())
        .unwrap_or_default()
}

pub fn save_schedule(data_dir: &Path, id: &str, sched: &BackupSchedule) -> Result<(), String> {
    let path = schedule_path(data_dir, id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(sched).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("写入 {} 失败: {e}", path.display()))
}

/// 只更新 last_run_at，其余字段保持文件里的现值。
pub fn touch_last_run(data_dir: &Path, id: &str, stamp: &str) {
    let mut s = load_schedule(data_dir, id);
    s.last_run_at = Some(stamp.to_string());
    let _ = save_schedule(data_dir, id, &s);
}

pub fn schedule_json(s: &BackupSchedule) -> Value {
    json!({
        "enabled": s.enabled,
        "interval_hours": s.interval_hours,
        "keep": s.keep,
        "last_run_at": s.last_run_at,
    })
}

/// 只保留最新的 `keep` 份备份（文件名带时间戳，按名字倒序即新到旧），返回被删掉的文件名。
pub fn prune_backups(data_dir: &Path, id: &str, keep: usize) -> Vec<String> {
    let dir = backup_dir(data_dir, id);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("zip"))
                .collect()
        })
        .unwrap_or_default();
    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    let mut removed = Vec::new();
    for p in files.into_iter().skip(keep.max(1)) {
        if std::fs::remove_file(&p).is_ok() {
            removed.push(p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        }
    }
    removed
}

// ---------- worlds ----------

fn tree_size(p: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() {
                total += tree_size(&path);
            } else if let Ok(md) = e.metadata() {
                total += md.len();
            }
        }
    }
    total
}

/// 列出工作目录里所有带 level.dat 的世界目录（主世界 + 下界/末地维度），带占用大小。
pub fn list_worlds(cfg: &ServiceConfig) -> Value {
    let wd = Path::new(&cfg.workdir);
    let main = world_dir(cfg);
    let main_name = main.file_name().and_then(|n| n.to_str()).unwrap_or("world").to_string();
    let mut items: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(wd) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let level = p.join("level.dat");
            if !level.is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let modified = level
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string());
            items.push(json!({
                "name": name,
                "is_main": name == main_name,
                "bytes": tree_size(&p),
                "modified": modified,
            }));
        }
    }
    items.sort_by(|a, b| b["is_main"].as_bool().cmp(&a["is_main"].as_bool()).then_with(|| a["name"].as_str().cmp(&b["name"].as_str())));
    json!({
        "workdir": wd.display().to_string(),
        "main": main_name,
        "items": items,
    })
}

/// 重置主世界：把主世界目录（以及 Paper 的 `<名>_nether` / `<名>_the_end`）改名到
/// `<名>.reset-<时间>` 并尝试删除；删不掉（被占用）也会留着改名后的目录并告知。
/// 调用方必须保证服务未在运行。
pub fn reset_world(cfg: &ServiceConfig) -> Result<Value, String> {
    let main = world_dir(cfg);
    if !main.is_dir() {
        return Err(format!("主世界目录不存在：{}", main.display()));
    }
    let wd = Path::new(&cfg.workdir);
    let name = main.file_name().and_then(|n| n.to_str()).unwrap_or("world").to_string();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let mut targets = vec![main.clone()];
    for suffix in ["_nether", "_the_end"] {
        let sib = wd.join(format!("{name}{suffix}"));
        if sib.is_dir() {
            targets.push(sib);
        }
    }
    let mut renamed = Vec::new();
    let mut leftover = Vec::new();
    for t in targets {
        let base = t.file_name().and_then(|n| n.to_str()).unwrap_or("world").to_string();
        let dst = wd.join(format!("{base}.reset-{stamp}"));
        match std::fs::rename(&t, &dst) {
            Ok(()) => {
                renamed.push(dst.display().to_string());
                if std::fs::remove_dir_all(&dst).is_err() {
                    leftover.push(dst.display().to_string());
                }
            }
            Err(e) => return Err(format!("移走 {} 失败：{e}（是否有服务端进程还占着存档？）", t.display())),
        }
    }
    Ok(json!({
        "reset": name,
        "removed": renamed.iter().filter(|p| !leftover.contains(p)).count(),
        "leftover": leftover,
    }))
}

fn valid_world_name(name: &str) -> Result<(), String> {
    let n = name.trim();
    if n.is_empty() || n.len() > 32 {
        return Err("世界名长度应为 1–32 个字符".into());
    }
    if !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err("世界名只能用字母、数字、- 和 _".into());
    }
    Ok(())
}

/// 删除一个非主世界（含它的 `_nether` / `_the_end` 维度目录）。调用方保证服务未运行。
pub fn delete_world(cfg: &ServiceConfig, name: &str) -> Result<Value, String> {
    let n = name.trim();
    valid_world_name(n)?;
    let wd = Path::new(&cfg.workdir);
    let main = world_dir(cfg);
    let main_name = main.file_name().and_then(|x| x.to_str()).unwrap_or("world").to_string();
    if n == main_name {
        return Err("主世界不能直接删除，请用「重置主世界」".into());
    }
    let dir = wd.join(n);
    if !dir.join("level.dat").is_file() {
        return Err(format!("没有找到世界 '{n}'（目录里缺少 level.dat）"));
    }
    let mut targets = vec![dir];
    for suffix in ["_nether", "_the_end"] {
        let sib = wd.join(format!("{n}{suffix}"));
        if sib.is_dir() {
            targets.push(sib);
        }
    }
    let mut removed = Vec::new();
    for t in targets {
        std::fs::remove_dir_all(&t).map_err(|e| format!("删除 {} 失败：{e}（是否有进程占用？）", t.display()))?;
        removed.push(t.display().to_string());
    }
    Ok(json!({ "deleted": n, "removed": removed }))
}

/// 新建一个世界：不会立即生成，而是把 `level-name` 切到新名字（可选设置 `level-seed`），
/// 下次启动服务端时由服务端自己生成。原世界目录保留不动。调用方保证服务未运行。
pub fn create_world(cfg: &ServiceConfig, name: &str, seed: Option<&str>) -> Result<Value, String> {
    let n = name.trim();
    valid_world_name(n)?;
    let wd = Path::new(&cfg.workdir);
    if wd.join(n).exists() {
        return Err(format!("目录里已经有 '{n}' 了，换一个名字"));
    }
    let mut changes = BTreeMap::new();
    changes.insert("level-name".to_string(), n.to_string());
    let seed_clean = seed.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if let Some(seed) = &seed_clean {
        if seed.len() > 64 || !seed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
            return Err("种子只能包含字母、数字和 - _ .（留空则随机）".into());
        }
        changes.insert("level-seed".to_string(), seed.clone());
    }
    let res = write_props(cfg, &changes)?;
    Ok(json!({ "level_name": n, "seed": seed_clean, "applied": res["applied"], "note": "下次启动服务端时会生成新世界" }))
}
