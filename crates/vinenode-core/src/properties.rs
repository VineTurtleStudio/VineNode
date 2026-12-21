//! Read and edit `server.properties` without disturbing unrelated keys.
//!
//! Rules:
//! - other keys keep their original order and formatting;
//! - comments and unknown keys are kept as-is;
//! - the file is written without a UTF-8 BOM (Minecraft's parser chokes on it);
//! - a backup `server.properties.bak-<timestamp>` is written before saving.

use chrono::Local;
use std::path::{Path, PathBuf};

pub struct PropertiesFile {
    pub path: PathBuf,
    lines: Vec<String>,
}

impl PropertiesFile {
    pub fn read(path: &Path) -> std::io::Result<Self> {
        let raw = std::fs::read(path)?;
        let text = String::from_utf8_lossy(&raw).trim_start_matches('\u{feff}').to_string();
        let lines = text
            .split('\n')
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect();
        Ok(Self { path: path.to_path_buf(), lines })
    }

    /// All `key=value` pairs in file order (comments skipped, first occurrence wins per key).
    pub fn pairs(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for line in &self.lines {
            let t = line.trim_start();
            if t.is_empty() || t.starts_with('#') || t.starts_with('!') {
                continue;
            }
            if let Some((k, v)) = t.split_once('=') {
                let key = k.trim().to_string();
                if !key.is_empty() && !out.iter().any(|(ek, _)| ek == &key) {
                    out.push((key, v.to_string()));
                }
            }
        }
        out
    }

    pub fn get(&self, key: &str) -> Option<String> {
        let prefix = format!("{key}=");
        for line in self.lines.iter().rev() {
            let t = line.trim_start();
            if t.starts_with('#') || t.starts_with('!') {
                continue;
            }
            if let Some(rest) = t.strip_prefix(&prefix) {
                return Some(rest.to_string());
            }
        }
        None
    }

    /// Set `key=value`. Existing key is replaced in place; otherwise appended at the end.
    pub fn set(&mut self, key: &str, value: &str) {
        let prefix = format!("{key}=");
        let mut replaced = false;
        for line in self.lines.iter_mut() {
            let t = line.trim_start();
            if t.starts_with('#') || t.starts_with('!') {
                continue;
            }
            if t.starts_with(&prefix) {
                *line = format!("{key}={value}");
                replaced = true;
            }
        }
        if !replaced {
            // drop trailing empty lines, append, then a final newline
            while self.lines.last().is_some_and(|l| l.is_empty()) {
                self.lines.pop();
            }
            self.lines.push(format!("{key}={value}"));
            self.lines.push(String::new());
        }
    }

    /// Write back. Returns the backup path, or `None` if nothing changed.
    pub fn save(&self) -> std::io::Result<Option<PathBuf>> {
        let new_text = self.lines.join("\r\n");
        let old_text = std::fs::read_to_string(&self.path).unwrap_or_default();
        let old_text = old_text.trim_start_matches('\u{feff}').to_string();
        if old_text.replace("\r\n", "\n") == new_text.replace("\r\n", "\n") {
            return Ok(None);
        }
        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        let backup = self.path.with_file_name(format!(
            "{}.bak-{stamp}",
            self.path.file_name().and_then(|n| n.to_str()).unwrap_or("server.properties")
        ));
        std::fs::copy(&self.path, &backup)?;
        std::fs::write(&self.path, new_text.as_bytes())?;
        Ok(Some(backup))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_in_place_without_bom() {
        let dir = std::env::temp_dir().join(format!("vinenode-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("server.properties");
        std::fs::write(&p, "#Minecraft server properties\r\n#comment\r\nmotd=Hello\r\npause-when-empty-seconds=60\r\nunknown-key=keep\r\n").unwrap();
        let mut f = PropertiesFile::read(&p).unwrap();
        assert_eq!(f.get("pause-when-empty-seconds").as_deref(), Some("60"));
        f.set("pause-when-empty-seconds", "0");
        f.set("new-key", "1");
        let bak = f.save().unwrap();
        assert!(bak.is_some());
        let raw = std::fs::read(&p).unwrap();
        assert_ne!(raw[0], 0xEF, "no BOM");
        let text = String::from_utf8(raw).unwrap();
        assert!(text.contains("motd=Hello"));
        assert!(text.contains("unknown-key=keep"));
        assert!(text.contains("pause-when-empty-seconds=0"));
        assert!(text.contains("new-key=1"));
        // second save with no change writes nothing
        assert!(f.save().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}