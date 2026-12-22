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
    let vmap = load_verify_map(data_dir, id);
    for it in items.iter_mut() {
        let name = it["file"].as_str().unwrap_or("").to_string();
        if let Some(v) = vmap.get(&name) {
            it["verify"] = v.clone();
        }
    }
    items.sort_by(|a, b| b["file"].as_str().cmp(&a["file"].as_str()));
    json!({ "dir": dir.display().to_string(), "items": items })
}

fn level_name(cfg: &ServiceConfig) -> String {
    PropertiesFile::read(&props_path(cfg))
        .ok()
        .and_then(|f| f.get("level-name"))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "world".into())
        .trim()
        .to_string()
}

fn world_dir(cfg: &ServiceConfig) -> PathBuf {
    Path::new(&cfg.workdir).join(level_name(cfg))
}

/// 主世界 + 下界 + 末地，存在才收。Paper/Spigot 会把下界和末地拆成独立的 `<level>_nether` / `<level>_the_end`。
fn world_dirs(cfg: &ServiceConfig) -> Vec<(String, PathBuf)> {
    let base = Path::new(&cfg.workdir);
    let level = level_name(cfg);
    let mut out = Vec::new();
    for name in [level.clone(), format!("{level}_nether"), format!("{level}_the_end")] {
        let p = base.join(&name);
        if p.is_dir() {
            out.push((name, p));
        }
    }
    out
}

/// 跟着世界一起备份的小文件（重启/回档后玩家权限、白名单不会丢）。
const BACKUP_CONFIG_FILES: &[&str] = &["server.properties", "whitelist.json", "ops.json", "banned-players.json", "banned-ips.json"];
const BACKUP_FORMAT: u32 = 2;
const BACKUP_META: &str = "_vine/meta.json";
/// 备份前要求磁盘至少留这么多空闲，太少就直接放弃，避免写爆磁盘
const MIN_FREE_BYTES: u64 = 200 * 1024 * 1024;

fn add_tree(zip: &mut zip::ZipWriter<std::fs::File>, root: &Path, dir: &Path, prefix: &str, files: &mut u64) -> Result<(), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("读取 {} 失败: {e}", dir.display()))?;
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            add_tree(zip, root, &p, prefix, files).ok();
        } else {
            // session.lock is held by a running server; harmless to skip
            if name == "session.lock" {
                continue;
            }
            let rel = p.strip_prefix(root).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            let entry_name = format!("{prefix}/{rel}");
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file(entry_name, opts).map_err(|e| format!("压缩 {name} 失败: {e}"))?;
            let mut f = std::fs::File::open(&p).map_err(|e| format!("打开 {name} 失败: {e}"))?;
            std::io::copy(&mut f, zip).map_err(|e| format!("写入 {name} 失败: {e}"))?;
            *files += 1;
        }
    }
    Ok(())
}

fn add_file(zip: &mut zip::ZipWriter<std::fs::File>, src: &Path, entry_name: &str) -> Result<(), String> {
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(entry_name.to_string(), opts).map_err(|e| format!("压缩失败: {e}"))?;
    let mut f = std::fs::File::open(src).map_err(|e| format!("打开 {} 失败: {e}", src.display()))?;
    std::io::copy(&mut f, zip).map_err(|e| format!("写入失败: {e}"))?;
    Ok(())
}

/// 打包世界（主世界 + 下界 + 末地）和关键配置。不停服也可以跑；调用方负责（可选）先用 RCON 刷盘。
pub fn create_backup(data_dir: &Path, cfg: &ServiceConfig) -> Result<Value, String> {
    let worlds = world_dirs(cfg);
    if worlds.is_empty() {
        return Err(format!("世界目录不存在：{}", world_dir(cfg).display()));
    }
    let dir = backup_dir(data_dir, &cfg.id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if let Some(free) = crate::metrics::free_bytes(&dir) {
        if free < MIN_FREE_BYTES {
            return Err(format!(
                "磁盘剩余空间不足（{} MB，至少需要 {} MB），已取消备份",
                free / 1024 / 1024,
                MIN_FREE_BYTES / 1024 / 1024
            ));
        }
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let file_name = format!("world-{stamp}.zip");
    let path = dir.join(&file_name);
    let workdir = Path::new(&cfg.workdir);
    let configs: Vec<&str> = BACKUP_CONFIG_FILES.iter().copied().filter(|n| workdir.join(n).is_file()).collect();
    let meta = json!({
        "format": BACKUP_FORMAT,
        "level": level_name(cfg),
        "worlds": worlds.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
        "configs": configs,
        "created_at": chrono::Local::now().to_rfc3339(),
    });
    let result = (|| -> Result<u64, String> {
        let out = std::fs::File::create(&path).map_err(|e| format!("创建 {} 失败: {e}", path.display()))?;
        let mut zip = zip::ZipWriter::new(out);
        let mut files = 0u64;
        for (name, p) in &worlds {
            add_tree(&mut zip, p, p, name, &mut files)?;
        }
        for name in &configs {
            add_file(&mut zip, &workdir.join(name), &format!("_vine/configs/{name}"))?;
            files += 1;
        }
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file(BACKUP_META, opts).map_err(|e| format!("写入清单失败: {e}"))?;
        zip.write_all(meta.to_string().as_bytes()).map_err(|e| format!("写入清单失败: {e}"))?;
        zip.finish().map_err(|e| format!("完成压缩失败: {e}"))?;
        Ok(files)
    })();
    let files = match result {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
    };
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    // 打包完立即自检一遍：解压核对 CRC + 清单里的世界/配置是否齐全
    let check = verify_zip_file(&path, &file_name);
    let verified = check["ok"].as_bool() == Some(true);
    let verify_problems = check["problems"].clone();
    record_verify(data_dir, &cfg.id, &file_name, verified, &verify_problems);
    Ok(json!({
        "file": file_name,
        "bytes": bytes,
        "files": files,
        "worlds": worlds.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
        "configs": configs,
        "verified": verified,
        "verify_problems": verify_problems,
    }))
}

// ---------- 校验记录（data/services/<id>/verify.json） ----------

fn verify_map_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("services").join(id).join("verify.json")
}

/// 读取某服务的备份校验记录：文件名 → { ok, problems, ts, at }
pub fn load_verify_map(data_dir: &Path, id: &str) -> serde_json::Map<String, serde_json::Value> {
    std::fs::read_to_string(verify_map_path(data_dir, id))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// 记下一次校验结果（手动校验、备份后自动校验、定时复检都会写这里），顺手清掉已不存在的备份条目。
pub fn record_verify(data_dir: &Path, id: &str, file: &str, ok: bool, problems: &serde_json::Value) {
    let dir = backup_dir(data_dir, id);
    let mut map = load_verify_map(data_dir, id);
    map.retain(|name, _| dir.join(name).is_file());
    let now = chrono::Local::now();
    map.insert(
        file.to_string(),
        json!({
            "ok": ok,
            "problems": problems.clone(),
            "ts": now.timestamp(),
            "at": now.to_rfc3339(),
        }),
    );
    let path = verify_map_path(data_dir, id);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(&serde_json::Value::Object(map)) {
        let _ = std::fs::write(path, text);
    }
}

fn extract_zip(src: &Path, dest: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(src).map_err(|e| e.to_string())?).map_err(|e| format!("打开备份失败: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("读取备份失败: {e}"))?;
        let name = entry.enclosed_name().map(|p| p.to_path_buf()).ok_or("备份内含有非法路径")?;
        let out_path = dest.join(&name);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
            let _ = out.flush();
        }
    }
    Ok(())
}

fn safe_name(n: &str) -> bool {
    !n.is_empty() && !n.contains('/') && !n.contains('\\') && !n.contains("..") && n != "." && n != ".."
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
    if let Err(e) = extract_zip(&src, &tmp) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }

    // 新版备份（带 _vine/meta.json）：整套世界 + 关键配置一起还原
    let meta_path = tmp.join("_vine").join("meta.json");
    if meta_path.is_file() {
        let meta: Value = std::fs::read_to_string(&meta_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .ok_or("备份清单损坏")?;
        let names: Vec<String> = meta["worlds"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect::<Vec<String>>())
            .unwrap_or_default();
        let worlds: Vec<String> = names.into_iter().filter(|n| safe_name(n) && tmp.join(n).is_dir()).collect();
        if worlds.is_empty() {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err("备份里没有可还原的世界目录".into());
        }
        let configs: Vec<String> = meta["configs"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect::<Vec<String>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|n| BACKUP_CONFIG_FILES.contains(&n.as_str()) && tmp.join("_vine").join("configs").join(n).is_file())
            .collect();

        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new(); // (原位置, 改名后的旧位置)
        // 1) 现有目录/配置改名为 *.before-restore-<stamp>
        let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
        for name in worlds.iter().chain(configs.iter()) {
            let live = workdir.join(name);
            if live.exists() {
                let old = workdir.join(format!("{name}.before-restore-{stamp}"));
                if let Err(e) = std::fs::rename(&live, &old) {
                    for (a, b) in backups.iter().rev() {
                        let _ = std::fs::rename(b, a);
                    }
                    let _ = std::fs::remove_dir_all(&tmp);
                    return Err(format!("移走现有 {name} 失败: {e}"));
                }
                backups.push((live.clone(), old.clone()));
                moved.push((live, old));
            }
        }
        // 2) 新内容就位（世界目录搬过去，配置复制过去）
        for name in &worlds {
            let from = tmp.join(name);
            let to = workdir.join(name);
            if let Err(e) = std::fs::rename(&from, &to) {
                // 回滚已就位的
                for n2 in &worlds {
                    let _ = std::fs::remove_dir_all(workdir.join(n2));
                }
                for (a, b) in backups.iter().rev() {
                    let _ = std::fs::rename(b, a);
                }
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(format!("替换世界目录 {name} 失败: {e}"));
            }
        }
        for name in &configs {
            let from = tmp.join("_vine").join("configs").join(name);
            let to = workdir.join(name);
            if let Err(e) = std::fs::copy(&from, &to) {
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(format!("还原配置 {name} 失败: {e}"));
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
        let main = world_dir(cfg);
        let previous: Vec<String> = moved.iter().map(|(_, b)| b.display().to_string()).collect();
        return Ok(json!({
            "restored": file,
            "world": main.display().to_string(),
            "worlds": worlds,
            "configs": configs,
            "previous_world": previous.first(),
            "previous": previous,
        }));
    }

    // 旧版备份（只有主世界，zip 根就是世界内容）：按原逻辑还原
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
        if let Some(old) = &moved_to {
            let _ = std::fs::rename(old, &world);
        }
        return Err(format!("替换世界目录失败: {e}"));
    }
    Ok(json!({
        "restored": file,
        "world": world.display().to_string(),
        "worlds": [world.file_name().and_then(|n| n.to_str()).unwrap_or("world")],
        "configs": [],
        "previous_world": moved_to.as_ref().map(|p| p.display().to_string()),
        "previous": moved_to.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
    }))
}
pub fn rcon_settings(cfg: &ServiceConfig) -> Option<(u16, String)> {
    let f = PropertiesFile::read(&props_path(cfg)).ok()?;
    if f.get("enable-rcon").as_deref().map(|s| s.trim()) != Some("true") {
        return None;
    }
    let pw = f.get("rcon.password")?.trim().to_string();
    if pw.is_empty() {
        return None;
    }
    let port = f.get("rcon.port").and_then(|s| s.trim().parse::<u16>().ok()).unwrap_or(25575);
    Some((port, pw))
}

/// 热备份：先用 RCON 暂停自动保存并 `save-all flush` 把世界刷到磁盘，再打包，最后 `save-on`。
/// 没开 RCON 或 RCON 连不上时退回普通打包，结果里用 `hot` / `note` 说明，不让备份失败。
pub fn create_backup_hot(data_dir: &Path, cfg: &ServiceConfig) -> Result<Value, String> {
    let rcon = rcon_settings(cfg);
    let mut save_off = false;
    let mut note = String::new();
    if let Some((port, pw)) = &rcon {
        match crate::rcon::exec(*port, pw, "save-off") {
            Ok(_) => {
                save_off = true;
                match crate::rcon::exec(*port, pw, "save-all flush") {
                    Ok(_) => std::thread::sleep(std::time::Duration::from_millis(900)),
                    Err(e) => note = format!("RCON 刷盘失败：{e}"),
                }
            }
            Err(e) => note = format!("RCON 不可用：{e}"),
        }
    }
    let res = create_backup(data_dir, cfg);
    if save_off {
        if let Some((port, pw)) = &rcon {
            let _ = crate::rcon::exec(*port, pw, "save-on");
        }
    }
    match res {
        Ok(mut v) => {
            v["hot"] = json!(save_off && note.is_empty());
            if !note.is_empty() {
                v["note"] = json!(note);
            }
            Ok(v)
        }
        Err(e) => Err(e),
    }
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
    /// 异地副本目录（空 = 不做异地副本）
    #[serde(default)]
    pub offsite_dir: String,
    #[serde(default)]
    pub last_run_at: Option<String>,
}

impl Default for BackupSchedule {
    fn default() -> Self {
        Self { enabled: false, interval_hours: default_interval_hours(), keep: default_keep(), offsite_dir: String::new(), last_run_at: None }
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
        "offsite_dir": s.offsite_dir,
        "last_run_at": s.last_run_at,
    })
}

/// 校验异地目录：空串表示关闭；非空必须是绝对路径（未存在则创建）。
pub fn check_offsite_dir(dir: &str) -> Result<String, String> {
    let d = dir.trim();
    if d.is_empty() {
        return Ok(String::new());
    }
    let p = PathBuf::from(d);
    if !p.is_absolute() {
        return Err("异地备份目录要填绝对路径，例如 D:\\VineNodeBackups".into());
    }
    std::fs::create_dir_all(&p).map_err(|e| format!("创建异地备份目录失败：{e}"))?;
    Ok(p.display().to_string())
}

/// 把刚生成的 zip 复制到异地目录；先写 .part 再改名，避免中断留下半截文件。
pub fn copy_offsite(data_dir: &Path, id: &str, file: &str, offsite_dir: &str) -> Result<String, String> {
    let off = offsite_dir.trim();
    let src = backup_dir(data_dir, id).join(file);
    if !src.is_file() {
        return Err(format!("源备份不存在：{file}"));
    }
    let off_path = PathBuf::from(off);
    std::fs::create_dir_all(&off_path).map_err(|e| format!("创建异地目录失败：{e}"))?;
    let dst = off_path.join(file);
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(&src), std::fs::canonicalize(&off_path)) {
        if a.parent() == Some(b.as_path()) {
            return Ok(dst.display().to_string());
        }
    }
    let tmp = off_path.join(format!("{file}.part"));
    std::fs::copy(&src, &tmp).map_err(|e| format!("复制到异地目录失败：{e}"))?;
    if let Err(e) = std::fs::rename(&tmp, &dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入异地副本失败：{e}"));
    }
    Ok(dst.display().to_string())
}

/// 清理异地目录里多出的旧副本，只动 `world-*.zip`，别的文件不碰。
pub fn prune_offsite(offsite_dir: &str, keep: usize) -> Vec<String> {
    let off = PathBuf::from(offsite_dir.trim());
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&off) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension().and_then(|x| x.to_str()) == Some("zip")
                    && p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with("world-")).unwrap_or(false)
            })
            .collect(),
        Err(_) => return Vec::new(),
    };
    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    let mut removed = Vec::new();
    for p in files.into_iter().skip(keep.max(1)) {
        if std::fs::remove_file(&p).is_ok() {
            removed.push(p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        }
    }
    removed
}

/// 备份成功后按计划复制异地副本并清理旧副本；未设置异地目录返回 Ok(None)。
pub fn sync_offsite(data_dir: &Path, id: &str, file: &str, sched: &BackupSchedule) -> Result<Option<String>, String> {
    if sched.offsite_dir.trim().is_empty() {
        return Ok(None);
    }
    let path = copy_offsite(data_dir, id, file, &sched.offsite_dir)?;
    prune_offsite(&sched.offsite_dir, sched.keep.max(1));
    Ok(Some(path))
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

// ---------- backup verify / offsite list / leftovers ----------

/// 逐条解压核对 CRC 并检查 _vine/meta.json 列出的世界与配置是否都在包里。
fn verify_zip_file(path: &Path, file: &str) -> Value {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return json!({"file": file, "ok": false, "problems": [format!("打开失败：{e}")], "files": 0}),
    };
    let mut zip = match zip::ZipArchive::new(f) {
        Ok(z) => z,
        Err(e) => return json!({"file": file, "ok": false, "problems": [format!("不是有效的 zip：{e}")], "files": 0}),
    };
    let mut problems: Vec<String> = Vec::new();
    let mut names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut uncompressed: u64 = 0;
    for i in 0..zip.len() {
        match zip.by_index(i) {
            Ok(mut e) => {
                let n = e.name().to_string();
                if n.contains("..") || n.starts_with('/') || n.contains(':') {
                    problems.push(format!("可疑路径：{n}"));
                }
                names.insert(n.clone());
                uncompressed += e.size();
                let mut sink = std::io::sink();
                if let Err(err) = std::io::copy(&mut e, &mut sink) {
                    problems.push(format!("{n}：数据损坏（{err}）"));
                }
            }
            Err(e) => problems.push(format!("第 {} 个条目读不出来：{e}", i + 1)),
        }
        if problems.len() >= 5 {
            break;
        }
    }
    let mut meta_ok = false;
    let mut worlds: Vec<String> = Vec::new();
    let mut configs: Vec<String> = Vec::new();
    if names.contains("_vine/meta.json") {
        if let Ok(mut e) = zip.by_name("_vine/meta.json") {
            let mut s = String::new();
            if std::io::Read::read_to_string(&mut e, &mut s).is_ok() {
                if let Ok(v) = serde_json::from_str::<Value>(&s) {
                    meta_ok = true;
                    worlds = v["worlds"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                    configs = v["configs"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                }
            }
        }
        if !meta_ok {
            problems.push("清单 _vine/meta.json 解析失败".into());
        }
    }
    for w in &worlds {
        let prefix = format!("{w}/");
        if !names.iter().any(|n| n.starts_with(&prefix)) {
            problems.push(format!("清单里的世界 {w} 在包里找不到"));
        }
    }
    for c in &configs {
        if !names.contains(&format!("_vine/configs/{c}")) {
            problems.push(format!("清单里的配置文件 {c} 在包里找不到"));
        }
    }
    if !meta_ok && !names.iter().any(|n| n.starts_with("world/")) {
        problems.push("包里既没有清单也没有 world/ 目录".into());
    }
    json!({
        "file": file,
        "ok": problems.is_empty(),
        "problems": problems,
        "files": names.len(),
        "uncompressed_bytes": uncompressed,
        "meta": meta_ok,
        "worlds": worlds,
        "configs": configs,
    })
}

pub fn verify_backup(data_dir: &Path, id: &str, file: &str) -> Result<Value, String> {
    if !safe_name(file) || !file.ends_with(".zip") {
        return Err("备份文件名不合法".into());
    }
    let path = backup_dir(data_dir, id).join(file);
    if !path.is_file() {
        return Err(format!("备份不存在：{file}"));
    }
    let v = verify_zip_file(&path, file);
    record_verify(data_dir, id, file, v["ok"].as_bool() == Some(true), &v["problems"]);
    Ok(v)
}

/// 列出异地副本目录里的世界备份（只认 world-*.zip）。
pub fn list_offsite(data_dir: &Path, id: &str) -> Value {
    let sched = load_schedule(data_dir, id);
    let dir = sched.offsite_dir.trim().to_string();
    if dir.is_empty() {
        return json!({"dir": null, "items": []});
    }
    let mut items: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.extension().and_then(|x| x.to_str()) != Some("zip") || !name.starts_with("world-") {
                continue;
            }
            let md = e.metadata().ok();
            items.push(json!({
                "file": name,
                "bytes": md.as_ref().map(|m| m.len()).unwrap_or(0),
                "modified": md.and_then(|m| m.modified().ok()).map(|t| chrono::DateTime::<chrono::Local>::from(t).to_rfc3339()),
            }));
        }
    }
    items.sort_by(|a, b| b["file"].as_str().cmp(&a["file"].as_str()));
    json!({"dir": dir, "items": items})
}

/// 把异地目录里的某个备份复制回本机备份列表（先校验，坏包不收）。
pub fn import_offsite(data_dir: &Path, id: &str, file: &str) -> Result<Value, String> {
    if !safe_name(file) || !file.ends_with(".zip") || !file.starts_with("world-") {
        return Err("文件名不合法".into());
    }
    let sched = load_schedule(data_dir, id);
    let dir = sched.offsite_dir.trim();
    if dir.is_empty() {
        return Err("还没有设置异地副本目录".into());
    }
    let src = PathBuf::from(dir).join(file);
    if !src.is_file() {
        return Err(format!("异地目录里没有 {file}"));
    }
    let check = verify_zip_file(&src, file);
    if check["ok"].as_bool() != Some(true) {
        let msg = check["problems"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("；")).unwrap_or_default();
        return Err(format!("异地备份校验没通过：{msg}"));
    }
    let dst_dir = backup_dir(data_dir, id);
    std::fs::create_dir_all(&dst_dir).map_err(|e| e.to_string())?;
    let dst = dst_dir.join(file);
    if dst.exists() {
        return Err(format!("本机备份列表里已经有 {file}"));
    }
    let part = dst_dir.join(format!("{file}.part"));
    std::fs::copy(&src, &part).map_err(|e| format!("复制失败：{e}"))?;
    std::fs::rename(&part, &dst).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("复制失败：{e}")
    })?;
    let bytes = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
    Ok(json!({"file": file, "bytes": bytes, "from": dir}))
}

fn is_leftover_name(n: &str) -> bool {
    n.contains(".before-restore-") || n.contains(".reset-")
}

/// 工作目录顶层里恢复/重置世界时留下的旧目录和旧配置（<名>.before-restore-<时间>、<名>.reset-<时间>）。
pub fn list_leftovers(cfg: &ServiceConfig) -> Value {
    let workdir = Path::new(&cfg.workdir);
    let mut items: Vec<Value> = Vec::new();
    let mut total: u64 = 0;
    if let Ok(rd) = std::fs::read_dir(workdir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !is_leftover_name(&name) {
                continue;
            }
            let p = e.path();
            let md = e.metadata().ok();
            let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size = if is_dir { tree_size(&p) } else { md.as_ref().map(|m| m.len()).unwrap_or(0) };
            total += size;
            items.push(json!({
                "name": name,
                "is_dir": is_dir,
                "bytes": size,
                "modified": md.and_then(|m| m.modified().ok()).map(|t| chrono::DateTime::<chrono::Local>::from(t).to_rfc3339()),
            }));
        }
    }
    items.sort_by(|a, b| b["name"].as_str().cmp(&a["name"].as_str()));
    json!({"workdir": cfg.workdir, "items": items, "total_bytes": total})
}

/// 删除指定的旧留底（只允许工作目录顶层的、名字带留底标记的条目）。
pub fn clean_leftovers(cfg: &ServiceConfig, names: &[String]) -> Result<Value, String> {
    let workdir = Path::new(&cfg.workdir);
    let mut removed: Vec<String> = Vec::new();
    let mut freed: u64 = 0;
    let mut failed: Vec<String> = Vec::new();
    for name in names {
        if name.contains('/') || name.contains('\\') || name.contains("..") || !is_leftover_name(name) {
            failed.push(format!("{name}：不是留底条目，已跳过"));
            continue;
        }
        let p = workdir.join(name);
        let md = match std::fs::metadata(&p) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let size = if md.is_dir() { tree_size(&p) } else { md.len() };
        let res = if md.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        match res {
            Ok(_) => {
                freed += size;
                removed.push(name.clone());
            }
            Err(e) => failed.push(format!("{name}：{e}")),
        }
    }
    Ok(json!({"removed": removed, "freed_bytes": freed, "failed": failed}))
}