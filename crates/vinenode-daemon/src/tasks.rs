//! 每日定时任务：每天固定时刻重启服务 / 备份世界 / 执行一条控制台命令。
//! 存放在 `data/services/<id>/tasks.json`。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX_TASKS: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyTask {
    pub id: String,
    /// restart | backup | command
    pub kind: String,
    /// HH:MM（24 小时制，本机时间）
    pub time: String,
    #[serde(default)]
    pub command: String,
    /// 仅 restart 任务：提前多少秒在游戏内公告（0 = 到点直接重启）
    #[serde(default)]
    pub announce_secs: u64,
    /// 仅 restart 任务：重启前先做一次热备份
    #[serde(default)]
    pub backup_before_restart: bool,
    /// 每周哪几天执行：1=周一 … 7=周日；空数组 = 每天
    #[serde(default)]
    pub weekdays: Vec<u8>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 上次触发的日期（YYYY-MM-DD），保证一天只触发一次
    #[serde(default)]
    pub last_fired: Option<String>,
}

fn default_true() -> bool {
    true
}

pub fn path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("services").join(id).join("tasks.json")
}

pub fn load(data_dir: &Path, id: &str) -> Vec<DailyTask> {
    std::fs::read_to_string(path(data_dir, id))
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<DailyTask>>(&raw).ok())
        .unwrap_or_default()
}

pub fn save(data_dir: &Path, id: &str, tasks: &[DailyTask]) -> Result<(), String> {
    let p = path(data_dir, id);
    let body = serde_json::to_string_pretty(tasks).map_err(|e| e.to_string())?;
    std::fs::write(&p, body).map_err(|e| format!("写入 {} 失败：{e}", p.display()))
}

pub fn valid_time(t: &str) -> bool {
    let Some((h, m)) = t.trim().split_once(':') else { return false };
    if h.len() != 2 || m.len() != 2 {
        return false;
    }
    match (h.parse::<u32>(), m.parse::<u32>()) {
        (Ok(hh), Ok(mm)) => hh < 24 && mm < 60,
        _ => false,
    }
}

pub fn validate(tasks: &[DailyTask]) -> Result<(), String> {
    if tasks.len() > MAX_TASKS {
        return Err(format!("定时任务最多 {MAX_TASKS} 条"));
    }
    let mut ids = std::collections::HashSet::new();
    for t in tasks {
        if t.id.trim().is_empty() || t.id.len() > 32 || !t.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err("任务 ID 不合法（字母、数字、-、_，最多 32 位）".into());
        }
        if !ids.insert(t.id.clone()) {
            return Err(format!("任务 ID 重复：{}", t.id));
        }
        if !valid_time(&t.time) {
            return Err(format!("时间格式不对（应为 HH:MM，例如 04:00）：{}", t.time));
        }
        if !matches!(t.kind.as_str(), "restart" | "backup" | "command") {
            return Err(format!("未知任务类型：{}", t.kind));
        }
        if t.kind == "command" {
            let c = t.command.trim();
            if c.is_empty() {
                return Err("「执行命令」任务需要填写命令内容".into());
            }
            if c.contains('\n') || c.contains('\r') {
                return Err("命令不能包含换行".into());
            }
        }
        if t.announce_secs > 600 {
            return Err("重启公告提前量最多 600 秒".into());
        }
        if t.weekdays.iter().any(|d| !(1..=7).contains(d)) {
            return Err("星期设置不合法（1=周一 … 7=周日）".into());
        }
    }
    Ok(())
}

/// 保存任务列表：同 ID 的任务保留原来的 `last_fired`（避免改完设置当天又重复触发）。
pub fn set(data_dir: &Path, id: &str, mut tasks: Vec<DailyTask>) -> Result<Vec<DailyTask>, String> {
    validate(&tasks)?;
    let old = load(data_dir, id);
    for t in tasks.iter_mut() {
        t.time = t.time.trim().to_string();
        t.command = t.command.trim().to_string();
        if t.kind != "restart" {
            t.announce_secs = 0;
            t.backup_before_restart = false;
        }
        t.weekdays.sort_unstable();
        t.weekdays.dedup();
        if t.weekdays.len() >= 7 {
            t.weekdays.clear();
        }
        if let Some(o) = old.iter().find(|o| o.id == t.id) {
            // 时间或类型改了就当新任务处理，当天允许再次触发
            if o.time == t.time && o.kind == t.kind {
                t.last_fired = o.last_fired.clone();
            } else {
                t.last_fired = None;
            }
        }
    }
    save(data_dir, id, &tasks)?;
    Ok(tasks)
}