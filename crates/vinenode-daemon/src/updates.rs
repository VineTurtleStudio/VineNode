//! 服务端 / 插件模组更新检测。
//!
//! - Paper：`fill.papermc.io` 查该 MC 版本最新构建，对比 `version_history.json`（或 jar 名）里的当前构建；支持一键下载替换。
//! - 原版 Vanilla：Mojang 版本清单对比最新正式版；jar 名为 server.jar 时可一键替换。
//! - Arclight：按 `.arclight\mod_file\arclight-<mc>-<ver>.jar` 与 GitHub Releases 最新附件比对，只提示、不自动替换。
//! - Fabric / 其他：提示到对应渠道升级。
//! - 插件 / 模组：复用 `addons::check_updates`（Modrinth 按 sha1 核对）。
//!
//! 结果缓存在 `data/services/<id>/updates.json`；定时检测由 `auto_loop` 按 `settings.toml` 的 `update_check_hours` 执行。

use crate::supervisor::{audit, log_daemon};
use chrono::Local;
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use vinenode_core::ServiceConfig;

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout(Duration::from_secs(30)).build()
}

fn http_err(url: &str, e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("{url} 返回 HTTP {code}"),
        other => format!("{url} 请求失败：{other}"),
    }
}

fn get_json(url: &str) -> Result<Value, String> {
    let r = agent().get(url).set("User-Agent", "VineNode").call().map_err(|e| http_err(url, e))?;
    r.into_json::<Value>().map_err(|e| format!("解析 {url} 响应失败：{e}"))
}

fn file_hex(path: &Path, sha1_mode: bool) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let mut out = String::new();
    if sha1_mode {
        use sha1::Digest;
        let d = sha1::Sha1::digest(&buf);
        for b in d {
            out.push_str(&format!("{b:02x}"));
        }
    } else {
        use sha2::Digest;
        let d = sha2::Sha256::digest(&buf);
        for b in d {
            out.push_str(&format!("{b:02x}"));
        }
    }
    Some(out)
}

/// 读文件尾部若干字节（日志可能很大，只关心最后出现的那次版本行）
fn read_tail(path: &Path, max: usize) -> String {
    let Ok(buf) = std::fs::read(path) else {
        return String::new();
    };
    let start = buf.len().saturating_sub(max);
    String::from_utf8_lossy(&buf[start..]).into_owned()
}

fn last_after<'a>(text: &'a str, pat: &str) -> Option<&'a str> {
    let i = text.rfind(pat)?;
    Some(&text[i + pat.len()..])
}

fn looks_like_mc(s: &str) -> bool {
    let mut parts = s.split('.');
    let a = parts.next().unwrap_or("");
    let b = parts.next().unwrap_or("");
    !a.is_empty() && !b.is_empty() && a.chars().all(|c| c.is_ascii_digit()) && b.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
}

fn version_history(workdir: &Path) -> Option<String> {
    let p = workdir.join("version_history.json");
    let text = std::fs::read_to_string(p).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.get("currentVersion").and_then(|x| x.as_str()).map(|s| s.to_string())
}

fn mc_from_logs(workdir: &Path) -> Option<String> {
    let tail = read_tail(&workdir.join("logs").join("latest.log"), 256 * 1024);
    if let Some(rest) = last_after(&tail, "(MC: ") {
        if let Some(end) = rest.find(')') {
            let v = rest[..end].trim();
            if looks_like_mc(v) {
                return Some(v.to_string());
            }
        }
    }
    if let Some(rest) = last_after(&tail, "Starting minecraft server version ") {
        let v: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect();
        if looks_like_mc(&v) {
            return Some(v);
        }
    }
    None
}

fn base_info(cfg: &ServiceConfig) -> Value {
    json!({
        "supported": false,
        "type": "unknown",
        "type_label": "",
        "jar": cfg.launch.jar.clone().unwrap_or_default(),
        "mc_version": null,
        "current": null,
        "current_label": null,
        "latest": null,
        "latest_label": null,
        "update_available": false,
        "can_apply": false,
        "apply_note": null,
        "download_url": null,
        "sha256": null,
        "sha1": null,
        "file_name": null,
        "note": null,
        "error": null,
    })
}

/// 检查服务端本体是否有新版本（只读，不改任何文件）。
pub fn check_server(data_dir: &Path, cfg: &ServiceConfig) -> Value {
    let mut info = base_info(cfg);
    let workdir = PathBuf::from(&cfg.workdir);
    let jar_rel = cfg.launch.jar.clone().unwrap_or_default();
    let jar_path = workdir.join(&jar_rel);
    if jar_rel.is_empty() || !jar_path.is_file() {
        info["error"] = json!(format!("找不到启动 jar：{}", jar_path.display()));
        return info;
    }
    let jar_name = Path::new(&jar_rel).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let lower = jar_name.to_ascii_lowercase();

    // ---- 识别服务端类型 ----
    let arclight_dir = workdir.join(".arclight").join("mod_file");
    let arclight_jar = std::fs::read_dir(&arclight_dir).ok().and_then(|rd| {
        rd.flatten()
            .map(|e| e.path())
            .filter(|p| {
                let n = p.file_name().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                n.starts_with("arclight-") && n.ends_with(".jar")
            })
            .next()
    });
    let vh = version_history(&workdir);

    let kind = if arclight_jar.is_some() {
        "arclight"
    } else if lower.starts_with("paper") || vh.as_deref().map(|v| v.contains(" (MC: ")).unwrap_or(false) {
        "paper"
    } else if lower.contains("fabric") {
        "fabric"
    } else if lower == "server.jar" || lower.starts_with("minecraft_server") || vh.is_some() {
        "vanilla"
    } else {
        "unknown"
    };
    info["type"] = json!(kind);

    match kind {
        "paper" => {
            info["type_label"] = json!("Paper");
            // 当前构建：优先 version_history.json（如 "1.21.11-133-55000b1 (MC: 1.21.11)"），否则 jar 名 paper-<mc>-<build>.jar
            let mut mc: Option<String> = None;
            let mut build: Option<u32> = None;
            if let Some(v) = &vh {
                if let Some(rest) = last_after(v, "(MC: ") {
                    mc = rest.split(')').next().map(|s| s.trim().to_string());
                }
                let first = v.split_whitespace().next().unwrap_or("");
                let parts: Vec<&str> = first.split('-').collect();
                if parts.len() >= 2 {
                    if mc.is_none() && looks_like_mc(parts[0]) {
                        mc = Some(parts[0].to_string());
                    }
                    if let Ok(b) = parts[1].parse::<u32>() {
                        build = Some(b);
                    }
                }
            }
            if mc.is_none() || build.is_none() {
                let stem = lower.trim_start_matches("paper-").trim_end_matches(".jar");
                let parts: Vec<&str> = stem.split('-').collect();
                if parts.len() >= 2 {
                    if mc.is_none() && looks_like_mc(parts[0]) {
                        mc = Some(parts[0].to_string());
                    }
                    if build.is_none() {
                        build = parts[1].parse::<u32>().ok();
                    }
                }
            }
            let mc = mc.or_else(|| mc_from_logs(&workdir));
            let Some(mc) = mc else {
                info["error"] = json!("无法确定 Paper 对应的 Minecraft 版本（version_history.json 缺失且 jar 名不是 paper-<版本>-<构建>.jar）");
                return info;
            };
            info["mc_version"] = json!(mc);
            // 一键更新后、服务尚未重新启动前，version_history.json 里还是旧构建号；
            // 若刚替换的 jar 与 applied.json 记录的 sha256 一致，则按记录的新构建号显示。
            let mut applied_label: Option<String> = None;
            if let Some(a) = applied_info(data_dir, &cfg.id) {
                if a["mc"].as_str() == Some(mc.as_str()) {
                    let same = match a["sha256"].as_str() {
                        Some(s) => file_hex(&jar_path, false).map(|h| h.eq_ignore_ascii_case(s)).unwrap_or(false),
                        None => false,
                    };
                    if same {
                        if let Some(b) = a["build"].as_u64() {
                            build = Some(b as u32);
                        }
                        applied_label = a["label"].as_str().map(|s| s.to_string());
                    }
                }
            }
            if let Some(b) = build {
                info["current"] = json!(b.to_string());
                info["current_label"] = json!(applied_label.unwrap_or_else(|| format!("Paper #{b}")));
            } else {
                info["current_label"] = json!(jar_name);
            }
            let url = format!("https://fill.papermc.io/v3/projects/paper/versions/{mc}/builds");
            let v = match get_json(&url) {
                Ok(v) => v,
                Err(e) => {
                    info["error"] = json!(e);
                    return info;
                }
            };
            let Some(first) = v.as_array().and_then(|a| a.first()) else {
                info["error"] = json!(format!("Paper {mc} 暂时没有可用构建"));
                return info;
            };
            let latest_id = first["id"].as_u64().unwrap_or(0);
            let dl = &first["downloads"]["server:default"];
            let file_name = dl["name"].as_str().unwrap_or("paper.jar").to_string();
            let sha256 = dl["checksums"]["sha256"].as_str().map(|s| s.to_string());
            info["supported"] = json!(true);
            info["latest"] = json!(latest_id.to_string());
            info["latest_label"] = json!(format!("Paper #{latest_id}"));
            info["download_url"] = dl["url"].clone();
            info["file_name"] = json!(file_name);
            let local_sha = if build.is_none() { file_hex(&jar_path, false) } else { None };
            if let Some(s) = &sha256 {
                info["sha256"] = json!(s);
            }
            // 当前构建已知：latest_id > build；未知：比对 jar 的 sha256
            let newer = match (build, &sha256, &local_sha) {
                (Some(b), _, _) => latest_id > b as u64,
                (None, Some(want), Some(have)) => !want.eq_ignore_ascii_case(have),
                _ => false,
            };
            info["update_available"] = json!(newer);
            info["can_apply"] = json!(newer);
            if newer {
                info["apply_note"] = json!("下载新版后校验 SHA-256，替换现有启动 jar（旧 jar 备份到 workdir\\vine-old-jars\\），下次启动生效");
            }
        }
        "vanilla" => {
            info["type_label"] = json!("原版 Vanilla");
            let mut mc = vh.clone().map(|v| v.split_whitespace().next().unwrap_or("").to_string());
            if mc.as_deref().map(|s| !looks_like_mc(s)).unwrap_or(true) {
                mc = mc_from_logs(&workdir);
            }
            if let Some(a) = applied_info(data_dir, &cfg.id) {
                let same = match a["sha1"].as_str() {
                    Some(s) => file_hex(&jar_path, true).map(|h| h.eq_ignore_ascii_case(s)).unwrap_or(false),
                    None => false,
                };
                if same {
                    if let Some(m) = a["mc"].as_str() {
                        mc = Some(m.to_string());
                    }
                }
            }
            if let Some(m) = &mc {
                info["mc_version"] = json!(m);
                info["current_label"] = json!(format!("Minecraft {m}"));
                info["current"] = json!(m);
            }
            let manifest = match get_json("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json") {
                Ok(v) => v,
                Err(e) => {
                    info["error"] = json!(e);
                    return info;
                }
            };
            let latest = manifest["latest"]["release"].as_str().unwrap_or("").to_string();
            if latest.is_empty() {
                info["error"] = json!("Mojang 版本清单里没有最新正式版");
                return info;
            }
            let entry = manifest["versions"].as_array().and_then(|a| a.iter().find(|x| x["id"].as_str() == Some(latest.as_str())).cloned());
            let Some(entry) = entry else {
                info["error"] = json!(format!("Mojang 版本清单里找不到 {latest}"));
                return info;
            };
            let vj = match entry["url"].as_str().map(get_json) {
                Some(Ok(v)) => v,
                Some(Err(e)) => {
                    info["error"] = json!(e);
                    return info;
                }
                None => {
                    info["error"] = json!("版本清单条目缺少详情地址");
                    return info;
                }
            };
            let dl = &vj["downloads"]["server"];
            let dl_url = dl["url"].as_str().map(|s| s.to_string());
            let sha1_want = dl["sha1"].as_str().map(|s| s.to_string());
            let file_name = dl_url.as_deref().and_then(|u| u.rsplit('/').next()).map(|s| s.to_string()).unwrap_or_else(|| "server.jar".into());
            info["supported"] = json!(true);
            info["latest"] = json!(latest);
            info["latest_label"] = json!(format!("Minecraft {latest}"));
            info["download_url"] = json!(dl_url);
            info["file_name"] = json!(file_name);
            if let Some(s) = &sha1_want {
                info["sha1"] = json!(s);
            }
            let newer = match &mc {
                Some(cur) => cur != &latest,
                None => match (&sha1_want, file_hex(&jar_path, true)) {
                    (Some(want), Some(have)) => !want.eq_ignore_ascii_case(&have),
                    _ => false,
                },
            };
            info["update_available"] = json!(newer);
            // 只有启动 jar 就叫 server.jar 时才自动替换，避免覆盖用户自定义命名的 jar
            info["can_apply"] = json!(newer && lower == "server.jar");
            if newer && lower == "server.jar" {
                info["apply_note"] = json!("下载新版 server.jar 并校验 SHA-1，替换现有 jar（旧 jar 备份到 workdir\\vine-old-jars\\），下次启动生效");
            }
        }
        "arclight" => {
            info["type_label"] = json!("Arclight");
            let path = arclight_jar.unwrap();
            let fname = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let rest = fname.trim_start_matches("arclight-").trim_end_matches(".jar");
            let parts: Vec<&str> = rest.split('-').collect();
            let mc_pos = parts.iter().position(|p| looks_like_mc(p));
            let Some(mc_pos) = mc_pos else {
                info["error"] = json!(format!("无法从 {fname} 解析 MC 版本"));
                return info;
            };
            let mc = parts[mc_pos].to_string();
            let cur_ver = parts[mc_pos + 1..].join("-");
            info["mc_version"] = json!(mc);
            info["current"] = json!(cur_ver);
            info["current_label"] = json!(format!("Arclight {cur_ver}"));
            info["supported"] = json!(true);
            match crate::builder::arclight_asset(data_dir, &mc) {
                Ok(Some(asset)) => {
                    let aname = asset["name"].as_str().unwrap_or("").to_string();
                    let variant = asset["variant"].as_str().unwrap_or("");
                    let prefix = format!("arclight-{variant}-{mc}-");
                    let latest_ver = aname.strip_prefix(&prefix).unwrap_or(&aname).trim_end_matches(".jar").to_string();
                    info["latest"] = json!(latest_ver);
                    info["latest_label"] = json!(aname);
                    info["download_url"] = asset["url"].clone();
                    info["file_name"] = json!(aname);
                    let newer = !latest_ver.is_empty() && latest_ver != cur_ver;
                    info["update_available"] = json!(newer);
                    info["can_apply"] = json!(false);
                    if newer {
                        info["apply_note"] = json!("Arclight 需要手动替换：从 GitHub Releases 下载上述附件，替换 .arclight\\mod_file 下的旧 jar（替换前先备份并停服）");
                    }
                }
                Ok(None) => {
                    info["note"] = json!(format!("GitHub Releases 里暂时没有支持 MC {mc} 的 Arclight 构建"));
                }
                Err(e) => {
                    info["error"] = json!(e);
                }
            }
        }
        "fabric" => {
            info["type_label"] = json!("Fabric");
            info["note"] = json!("Fabric 服务端由安装器生成（fabric-server-launch.jar），暂不支持自动检测；如需升级可用「＋ 新建服务」装到新目录，或运行新版 Fabric 安装器");
        }
        _ => {
            info["type_label"] = json!("未知");
            info["note"] = json!(format!("无法识别启动 jar（{jar_name}）对应的服务端类型，暂不支持更新检测"));
        }
    }
    info
}

/// 一键更新服务端（目前支持 Paper 与原版 server.jar）。调用方需先确认服务已停止。
pub fn apply_server_update(data_dir: &Path, cfg: &ServiceConfig) -> Result<Value, String> {
    let info = check_server(data_dir, cfg);
    if info["error"].as_str().map(|s| !s.is_empty()).unwrap_or(false) {
        return Err(format!("检测失败：{}", info["error"].as_str().unwrap_or("")));
    }
    if info["update_available"].as_bool() != Some(true) {
        return Err("当前已经是最新版本，无需更新".into());
    }
    if info["can_apply"].as_bool() != Some(true) {
        return Err(info["apply_note"].as_str().filter(|s| !s.is_empty()).unwrap_or("该服务端类型暂不支持一键更新，请按说明手动更新").to_string());
    }
    let url = info["download_url"].as_str().ok_or("缺少下载地址")?.to_string();
    let workdir = PathBuf::from(&cfg.workdir);
    let jar_rel = cfg.launch.jar.clone().ok_or("服务未配置启动 jar")?;
    let jar_path = workdir.join(&jar_rel);
    let tmp = workdir.join(format!("{jar_rel}.new"));

    // 1. 下载到 .new
    let dl_agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout(Duration::from_secs(600)).build();
    let resp = dl_agent.get(&url).set("User-Agent", "VineNode").call().map_err(|e| http_err(&url, e))?;
    let mut reader = resp.into_reader();
    let mut f = std::fs::File::create(&tmp).map_err(|e| format!("创建临时文件失败：{e}"))?;
    let bytes = std::io::copy(&mut reader, &mut f).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("下载失败：{e}")
    })?;
    drop(f);

    // 2. 校验
    let check = if let Some(want) = info["sha256"].as_str() {
        (Some(want.to_string()), file_hex(&tmp, false))
    } else if let Some(want) = info["sha1"].as_str() {
        (Some(want.to_string()), file_hex(&tmp, true))
    } else {
        (None, None)
    };
    if let (Some(want), Some(have)) = (&check.0, &check.1) {
        if !want.eq_ignore_ascii_case(have) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("下载文件校验失败（期望 {want}，实际 {have}），已放弃替换"));
        }
    }

    // 3. 旧 jar 备份到 workdir\vine-old-jars\
    let bak_dir = workdir.join("vine-old-jars");
    std::fs::create_dir_all(&bak_dir).map_err(|e| format!("创建旧 jar 备份目录失败：{e}"))?;
    let old_name = jar_path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "server.jar".into());
    let mut bak = bak_dir.join(&old_name);
    if bak.exists() {
        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        bak = bak_dir.join(format!("{old_name}.{stamp}"));
    }
    std::fs::copy(&jar_path, &bak).map_err(|e| format!("备份旧 jar 失败：{e}"))?;
    // 4. 替换（Windows 不能覆盖式 rename，先移走旧的）
    let old_tmp = workdir.join(format!("{jar_rel}.old"));
    let _ = std::fs::remove_file(&old_tmp);
    if std::fs::rename(&jar_path, &old_tmp).is_err() {
        // 退回直接覆盖
        std::fs::copy(&tmp, &jar_path).map_err(|e| format!("替换启动 jar 失败：{e}（旧 jar 已备份在 {}）", bak.display()))?;
        let _ = std::fs::remove_file(&tmp);
    } else {
        if let Err(e) = std::fs::rename(&tmp, &jar_path) {
            let _ = std::fs::rename(&old_tmp, &jar_path);
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("替换启动 jar 失败：{e}（已回滚）"));
        }
        let _ = std::fs::remove_file(&old_tmp);
    }
    // 5. 记录「刚替换成哪个版本」：服务端重启前 version_history.json / 日志还是旧的，检测时用 jar 的哈希核对这条记录
    let mut applied = json!({
        "label": info["latest_label"],
        "mc": info["mc_version"],
        "ts": Local::now().timestamp(),
    });
    if let Some(s) = info["sha256"].as_str() {
        applied["sha256"] = json!(s);
    }
    if let Some(s) = info["sha1"].as_str() {
        applied["sha1"] = json!(s);
    }
    if let Some(b) = info["latest"].as_str().and_then(|x| x.parse::<u32>().ok()) {
        applied["build"] = json!(b);
    }
    if let Ok(text) = serde_json::to_string_pretty(&applied) {
        let _ = std::fs::write(applied_path(data_dir, &cfg.id), text);
    }
    Ok(json!({
        "jar": jar_rel,
        "bytes": bytes,
        "backup": bak.display().to_string(),
        "new_label": info["latest_label"],
        "old_label": info["current_label"],
        "download_file": info["file_name"],
    }))
}

// ---------- 综合检测（服务端 + 插件模组）与缓存 ----------

fn applied_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("services").join(id).join("applied.json")
}

fn applied_info(data_dir: &Path, id: &str) -> Option<Value> {
    std::fs::read_to_string(applied_path(data_dir, id)).ok().and_then(|t| serde_json::from_str(&t).ok())
}

pub fn cache_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("services").join(id).join("updates.json")
}

pub fn cached(data_dir: &Path, id: &str) -> Option<Value> {
    std::fs::read_to_string(cache_path(data_dir, id)).ok().and_then(|t| serde_json::from_str(&t).ok())
}

pub fn save_cache(data_dir: &Path, id: &str, v: &Value) {
    let p = cache_path(data_dir, id);
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(v) {
        let _ = std::fs::write(p, text);
    }
}

fn addon_summary(addons: &Value) -> String {
    let Some(arr) = addons["updates"].as_array() else {
        return String::new();
    };
    if arr.is_empty() {
        return String::new();
    }
    let names: Vec<String> = arr.iter().filter_map(|x| x["file"].as_str()).map(|s| s.to_string()).collect();
    let more = if names.len() > 5 { format!(" 等 {} 个", names.len()) } else { String::new() };
    format!("插件 / 模组有 {} 个可更新：{}{more}", names.len(), names.iter().take(5).cloned().collect::<Vec<_>>().join("、"))
}

/// 一次完整检测：服务端 + 插件 / 模组，并写入缓存。
pub fn check_all(data_dir: &Path, cfg: &ServiceConfig) -> Value {
    let server = check_server(data_dir, cfg);
    let addons = match crate::addons::check_updates(cfg) {
        Ok(v) => json!({ "ok": true, "loader": v["loader"], "kind": v["kind"], "mc_version": v["mc_version"], "updates": v["updates"], "error": null }),
        Err(e) => json!({ "ok": false, "updates": [], "error": e }),
    };
    let server_upd = server["update_available"].as_bool() == Some(true);
    let addon_upd = addons["updates"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
    let now = Local::now();
    json!({
        "id": cfg.id,
        "checked_at": now.to_rfc3339(),
        "checked_ts": now.timestamp(),
        "server": server,
        "addons": addons,
        "update_available": server_upd || addon_upd,
    })
}

/// 供通知用的摘要文本
fn summary_text(v: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    let s = &v["server"];
    if s["update_available"].as_bool() == Some(true) {
        parts.push(format!(
            "服务端有新版本：{}（当前 {}）",
            s["latest_label"].as_str().unwrap_or("新版本"),
            s["current_label"].as_str().unwrap_or("未知")
        ));
    }
    let a = addon_summary(&v["addons"]);
    if !a.is_empty() {
        parts.push(a);
    }
    parts.join("\n")
}

fn notify_sig(v: &Value) -> String {
    let s = &v["server"];
    let mut sig = String::new();
    if s["update_available"].as_bool() == Some(true) {
        sig.push_str(s["latest_label"].as_str().unwrap_or(""));
        sig.push('|');
    }
    if let Some(arr) = v["addons"]["updates"].as_array() {
        let mut names: Vec<String> = arr
            .iter()
            .filter_map(|x| x["file"].as_str().map(|f| format!("{f}>{}", x["version"].as_str().unwrap_or(""))))
            .collect();
        names.sort();
        sig.push_str(&names.join(","));
    }
    sig
}

/// 定时更新检测：按 settings.toml 的 `update_check_hours`（0 = 关闭）逐个 MC 服务检测；
/// 发现可更新且和上次通知过的情况不同，就发一条 Webhook 通知。
pub fn auto_loop(data_dir: PathBuf) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        loop {
            let hours = crate::settings::load(&data_dir).update_check_hours;
            if hours > 0 {
                let now = Local::now().timestamp();
                for item in vinenode_core::load_services(&data_dir) {
                    let Ok(cfg) = item else { continue };
                    if cfg.kind != vinenode_core::ServiceKind::McJava {
                        continue;
                    }
                    let prev = cached(&data_dir, &cfg.id);
                    let last = prev.as_ref().and_then(|v| v["checked_ts"].as_i64()).unwrap_or(0);
                    if now - last < (hours as i64) * 3600 {
                        continue;
                    }
                    let mut res = check_all(&data_dir, &cfg);
                    let prev_sig = prev.as_ref().and_then(|v| v["notified_sig"].as_str()).map(|s| s.to_string());
                    if res["update_available"].as_bool() == Some(true) {
                        let sig = notify_sig(&res);
                        if !sig.is_empty() && prev_sig.as_deref() != Some(sig.as_str()) {
                            let text = summary_text(&res);
                            crate::notify::event(&data_dir, &format!("{} 有可用更新", cfg.name), &text);
                            log_daemon(&data_dir, &format!("{}: update check: {}", cfg.id, text.replace('\n', "；")));
                            audit(&data_dir, &cfg.id, &format!("update available: {}", text.replace('\n', "；")));
                            res["notified_sig"] = json!(sig);
                        } else if let Some(p) = prev_sig {
                            res["notified_sig"] = json!(p);
                        }
                    } else {
                        log_daemon(&data_dir, &format!("{}: update check: up to date", cfg.id));
                    }
                    save_cache(&data_dir, &cfg.id, &res);
                }
            }
            std::thread::sleep(Duration::from_secs(300));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_and_mc_parse() {
        let s = "[12:00:00 INFO]: This server is running Paper version 1.21.11-133-abc (MC: 1.21.11)\nDone";
        assert_eq!(last_after(s, "(MC: ").and_then(|r| r.split(')').next()), Some("1.21.11"));
        assert!(looks_like_mc("1.21.11"));
        assert!(!looks_like_mc("Server"));
    }

    #[test]
    fn notify_signature_changes_with_versions() {
        let v1 = json!({"server": {"update_available": true, "latest_label": "Paper #140"}, "addons": {"updates": [{"file": "a.jar", "version": "1.2"}]}});
        let v2 = json!({"server": {"update_available": true, "latest_label": "Paper #141"}, "addons": {"updates": [{"file": "a.jar", "version": "1.2"}]}});
        assert_ne!(notify_sig(&v1), notify_sig(&v2));
        assert_eq!(notify_sig(&v1), notify_sig(&v1));
    }
}