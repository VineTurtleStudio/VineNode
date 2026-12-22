//! 诊断包导出：把守护日志、服务配置（敏感字段脱敏）与退出诊断打成一个 zip，方便远程排查。
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

/// 每个日志文件最多保留的尾部字节数
const MAX_LOG_TAIL: usize = 512 * 1024;

fn add(zip: &mut zip::ZipWriter<std::fs::File>, entry: &str, data: &[u8]) -> Result<(), String> {
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(entry.to_string(), opts).map_err(|e| format!("压缩 {entry} 失败: {e}"))?;
    zip.write_all(data).map_err(|e| format!("写入 {entry} 失败: {e}"))
}

fn tail_bytes(path: &Path, max: usize) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let len = meta.len() as usize;
    let buf = std::fs::read(path).ok()?;
    if len <= max {
        return Some(String::from_utf8_lossy(&buf).into_owned());
    }
    let start = len - max;
    let mut s = String::from_utf8_lossy(&buf[start..]).into_owned();
    if let Some(pos) = s.find('\n') {
        s = s[pos + 1..].to_string();
    }
    Some(format!("...（仅保留末尾 {} KB）\n{s}", max / 1024))
}

/// 把 TOML 里指定键（整行 `key = ...`）的值替换成 "***"
fn redact_toml(text: &str, keys: &[&str]) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let t = line.trim_start();
        let hit = keys.iter().any(|k| {
            t.strip_prefix(k)
                .map(|rest| rest.trim_start().starts_with('='))
                .unwrap_or(false)
        });
        if hit {
            if let Some((k, _)) = t.split_once('=') {
                out.push_str(&format!("{} = \"***\"\n", k.trim()));
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// 生成诊断包，返回 { file, path, bytes, files }
pub fn export(data_dir: &Path, services: Value, info: Value) -> Result<Value, String> {
    let dir = data_dir.join("diag");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let name = format!("vinenode-diag-{stamp}.zip");
    let path = dir.join(&name);
    let file = std::fs::File::create(&path).map_err(|e| format!("创建 {} 失败: {e}", path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let mut files: u64 = 0;

    let summary = json!({
        "exported_at": chrono::Local::now().to_rfc3339(),
        "version": env!("CARGO_PKG_VERSION"),
        "daemon": info,
        "services": services,
    });
    add(&mut zip, "info.json", serde_json::to_string_pretty(&summary).unwrap_or_default().as_bytes())?;
    files += 1;

    // 守护自身日志
    for log_name in ["vined.log", "audit.log"] {
        if let Some(text) = tail_bytes(&data_dir.join(log_name), MAX_LOG_TAIL) {
            add(&mut zip, &format!("logs/{log_name}"), text.as_bytes())?;
            files += 1;
        }
    }

    // 各服务：配置、备份计划、定时任务、认领记录与守护侧日志
    if let Ok(rd) = std::fs::read_dir(data_dir.join("services")) {
        let mut ids: Vec<String> = rd
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        ids.sort();
        for id in ids {
            for f in ["tunnels.toml", "tunnels-stats.json", "service.toml", "backup.json", "tasks.json", "owned.json", "updates.json", "applied.json", "verify.json"] {
                let p = data_dir.join("services").join(&id).join(f);
                if let Ok(text) = std::fs::read_to_string(&p) {
                    add(&mut zip, &format!("services/{id}/{f}"), text.as_bytes())?;
                    files += 1;
                }
            }
            if let Some(text) = tail_bytes(&data_dir.join("logs").join(format!("{id}.log")), MAX_LOG_TAIL) {
                add(&mut zip, &format!("logs/{id}.log"), text.as_bytes())?;
                files += 1;
            }
        }
    }

    // 敏感配置脱敏后附带
    if let Ok(text) = std::fs::read_to_string(data_dir.join("network.toml")) {
        add(&mut zip, "network.toml", redact_toml(&text, &["api_token", "token", "secret"]).as_bytes())?;
        files += 1;
    }
    if let Ok(text) = std::fs::read_to_string(data_dir.join("settings.toml")) {
        add(&mut zip, "settings.toml", redact_toml(&text, &["cloud_password"]).as_bytes())?;
        files += 1;
    }
    if let Ok(text) = std::fs::read_to_string(data_dir.join("notify.toml")) {
        add(&mut zip, "notify.toml", redact_toml(&text, &["webhook_url"]).as_bytes())?;
        files += 1;
    }
    // 最近 5 份崩溃/退出诊断
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut js: Vec<_> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
            .collect();
        js.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, p) in js.into_iter().take(5) {
            if let (Some(n), Ok(text)) = (p.file_name().and_then(|s| s.to_str()), std::fs::read_to_string(&p)) {
                add(&mut zip, &format!("crashes/{n}"), text.as_bytes())?;
                files += 1;
            }
        }
    }

    add(
        &mut zip,
        "README.txt",
        "VineNode 诊断包\n包含：守护与服务状态、日志尾部、服务配置（令牌与 Webhook 已脱敏）、最近退出诊断。\n可直接发给协助排查的人，无需再手工收集日志。\n"
            .as_bytes(),
    )?;
    files += 1;

    zip.finish().map_err(|e| format!("完成压缩失败: {e}"))?;
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok(json!({ "file": name, "path": path.display().to_string(), "bytes": bytes, "files": files }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_only_target_keys() {
        let src = "[net]\napi_token = \"abc123\"\ndomain = \"x.top\"\n";
        let out = redact_toml(src, &["api_token"]);
        assert!(out.contains("api_token = \"***\""));
        assert!(out.contains("domain = \"x.top\""));
    }
}