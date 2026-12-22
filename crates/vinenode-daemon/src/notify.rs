//! 离线通知：把事件经 Webhook 推到群机器人（企业微信 / 钉钉 / 飞书）。
//!
//! 守护进程自己发，不依赖 VineNode 窗口是否开着；配置存 `data/notify.toml`。
//! 所有发送都在独立线程里做，失败只记 `vined.log`，不会影响服务线程。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyConfig {
    pub enabled: bool,
    /// Webhook 地址（企业微信 / 钉钉 / 飞书 群机器人）
    pub webhook_url: String,
    /// 格式：auto / wecom / dingtalk / feishu
    pub webhook_kind: String,
    /// 玩家进出服也推送
    pub notify_players: bool,
}

impl Default for NotifyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            webhook_url: String::new(),
            webhook_kind: "auto".into(),
            notify_players: false,
        }
    }
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("notify.toml")
}

pub fn load(data_dir: &Path) -> NotifyConfig {
    let mut cfg = std::fs::read_to_string(config_path(data_dir))
        .ok()
        .and_then(|raw| toml::from_str::<NotifyConfig>(&raw).ok())
        .unwrap_or_default();
    // 手动改文件写错或留空的类型统一回落到 auto
    if !matches!(cfg.webhook_kind.as_str(), "auto" | "wecom" | "dingtalk" | "feishu") {
        cfg.webhook_kind = "auto".into();
    }
    cfg
}

pub fn save(data_dir: &Path, cfg: &NotifyConfig) -> Result<(), String> {
    let _ = std::fs::create_dir_all(data_dir);
    let p = config_path(data_dir);
    let body = toml::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(&p, body).map_err(|e| format!("写入 {} 失败: {e}", p.display()))
}

pub fn config_json(data_dir: &Path) -> Value {
    serde_json::to_value(load(data_dir)).unwrap_or(Value::Null)
}

pub fn apply_patch(data_dir: &Path, patch: &Value) -> Result<NotifyConfig, String> {
    let mut cfg = load(data_dir);
    let obj = patch.as_object().ok_or("patch 必须是对象")?;
    for (k, v) in obj {
        match k.as_str() {
            "enabled" => {
                cfg.enabled = v.as_bool().unwrap_or_else(|| v.as_str().map(|x| x == "true" || x == "1").unwrap_or(false))
            }
            "webhook_url" => cfg.webhook_url = v.as_str().map(|x| x.trim().to_string()).unwrap_or_default(),
            "webhook_kind" => {
                let kind = v.as_str().map(|x| x.trim().to_string()).unwrap_or_default();
                if !matches!(kind.as_str(), "auto" | "wecom" | "dingtalk" | "feishu") {
                    return Err("通知格式只能是 auto / wecom / dingtalk / feishu".into());
                }
                cfg.webhook_kind = kind;
            }
            "notify_players" => {
                cfg.notify_players = v.as_bool().unwrap_or_else(|| v.as_str().map(|x| x == "true" || x == "1").unwrap_or(false))
            }
            _ => {}
        }
    }
    if cfg.enabled && !cfg.webhook_url.trim().is_empty() {
        let u = cfg.webhook_url.trim();
        if !(u.starts_with("https://") || u.starts_with("http://")) {
            return Err("Webhook 地址必须以 https:// 或 http:// 开头".into());
        }
    }
    save(data_dir, &cfg)?;
    Ok(cfg)
}

/// 按地址自动判断群机器人类型；识别不了按企业微信格式发（`msgtype`/`text.content`，多数通用机器人也认这个）。
pub fn resolve_kind(cfg: &NotifyConfig) -> &'static str {
    match cfg.webhook_kind.as_str() {
        "wecom" => "wecom",
        "dingtalk" => "dingtalk",
        "feishu" => "feishu",
        _ => {
            let u = cfg.webhook_url.to_lowercase();
            if u.contains("qyapi.weixin.qq.com") {
                "wecom"
            } else if u.contains("oapi.dingtalk.com") {
                "dingtalk"
            } else if u.contains("open.feishu.cn") || u.contains("larksuite.com") {
                "feishu"
            } else {
                "wecom"
            }
        }
    }
}

fn build_body(kind: &str, text: &str) -> Value {
    match kind {
        "feishu" => json!({"msg_type": "text", "content": {"text": text}}),
        _ => json!({"msgtype": "text", "text": {"content": text}}),
    }
}

/// 同步发一条文本，返回 Ok(()) 或可读的错误原因（机器人返回的 errcode / 网络错误）。
pub fn send_sync(cfg: &NotifyConfig, text: &str) -> Result<(), String> {
    let url = cfg.webhook_url.trim();
    if url.is_empty() {
        return Err("还没有填写 Webhook 地址".into());
    }
    let kind = resolve_kind(cfg);
    let body = build_body(kind, text);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout(Duration::from_secs(10))
        .build();
    let resp = match agent.post(url).set("Content-Type", "application/json; charset=utf-8").send_json(body) {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let t = r.into_string().unwrap_or_default();
            return Err(format!("HTTP {code}：{}", t.chars().take(160).collect::<String>()));
        }
        Err(e) => return Err(format!("请求失败：{e}")),
    };
    let text = resp.into_string().unwrap_or_default();
    // 企业微信 / 钉钉：{"errcode":0,"errmsg":"ok"}；飞书：{"code":0,...} 或 {"StatusCode":0,...}
    if let Ok(v) = serde_json::from_str::<Value>(&text) {
        if let Some(code) = v.get("errcode").and_then(|x| x.as_i64()) {
            if code != 0 {
                return Err(format!("机器人返回错误 {code}：{}", v.get("errmsg").and_then(|x| x.as_str()).unwrap_or("")));
            }
            return Ok(());
        }
        if let Some(code) = v.get("code").and_then(|x| x.as_i64()) {
            if code != 0 {
                return Err(format!("机器人返回错误 {code}：{}", v.get("msg").and_then(|x| x.as_str()).unwrap_or("")));
            }
            return Ok(());
        }
    }
    Ok(())
}

/// 后台线程发送，不阻塞调用方；失败写 `vined.log`。
pub fn send_async(data_dir: &Path, cfg: NotifyConfig, text: String) {
    let dir = data_dir.to_path_buf();
    std::thread::spawn(move || {
        if let Err(e) = send_sync(&cfg, &text) {
            crate::supervisor::log_daemon(&dir, &format!("[notify] 推送失败：{e}"));
        }
    });
}

/// 事件通知入口：没开或没填地址直接跳过。
pub fn event(data_dir: &Path, title: &str, body: &str) {
    let cfg = load(data_dir);
    if !cfg.enabled || cfg.webhook_url.trim().is_empty() {
        return;
    }
    let text = if body.is_empty() { format!("【VineNode】{title}") } else { format!("【VineNode】{title}\n{body}") };
    send_async(data_dir, cfg, text);
}

/// 玩家进出服通知：需要单独打开 notify_players。
pub fn player_event(data_dir: &Path, service: &str, player: &str, joined: bool) {
    let cfg = load(data_dir);
    if !cfg.enabled || !cfg.notify_players || cfg.webhook_url.trim().is_empty() {
        return;
    }
    let text = if joined {
        format!("【VineNode】{player} 加入了 {service}")
    } else {
        format!("【VineNode】{player} 退出了 {service}")
    };
    send_async(data_dir, cfg, text);
}