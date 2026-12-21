//! Local IPC protocol: one JSON object per line over `\\.\pipe\vinenode`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PIPE_NAME: &str = r"\\.\pipe\vinenode";

fn default_lines() -> usize {
    50
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Request {
    Status,
    Start { id: String },
    Stop { id: String, #[serde(default)] force: bool },
    Restart { id: String },
    Send { id: String, line: String },
    AutoRestart { id: String, enabled: bool },
    Logs {
        id: String,
        #[serde(default = "default_lines")]
        lines: usize,
        /// If set, return lines with `seq > after` instead of the last `lines` lines.
        #[serde(default)]
        after: Option<u64>,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(data: Value) -> Self {
        Self { ok: true, data: Some(data), error: None }
    }
    pub fn err(msg: impl Into<String>) -> Self {
        Self { ok: false, data: None, error: Some(msg.into()) }
    }
}