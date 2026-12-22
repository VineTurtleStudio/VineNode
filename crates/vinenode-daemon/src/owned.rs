//! 孤儿认领：vined 拉起服务后记录根进程的 pid 与创建时间（`owned.json`），
//! 守护异常退出后重新启动时用它判断哪些子进程还活着，并把它们接管为「外部进程」显示。
//!
//! 只认领、不接管输入输出：外部进程的 stdout 管道早已断开，也没法再写它的 stdin，
//! 所以认领后只能看状态 / 内存 / 日志（从日志文件尾部恢复），要控制只能强制结束。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Owned {
    pub pid: u32,
    /// 进程创建时间（Windows FILETIME 原始值），用来排除 PID 被别的进程复用的巧合
    pub created: u64,
    /// 当初拉起时记录的开始时间（RFC3339）
    pub started_at: String,
    pub name: String,
}

pub fn owned_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("services").join(id).join("owned.json")
}

impl Owned {
    pub fn capture(pid: u32, name: &str, started_at: &str) -> Option<Self> {
        let created = crate::metrics::creation_time(pid)?;
        Some(Self { pid, created, started_at: started_at.to_string(), name: name.to_string() })
    }

    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, s);
        }
    }
}

pub fn load(path: &Path) -> Option<Owned> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// 记录存在、进程还活着，且创建时间对得上（就是当初那个进程）。
pub fn live_owned(path: &Path) -> Option<Owned> {
    let o = load(path)?;
    if !crate::metrics::is_alive(o.pid) {
        return None;
    }
    if crate::metrics::creation_time(o.pid) != Some(o.created) {
        return None;
    }
    Some(o)
}