//! Local IPC protocol: one JSON object per line over `\\.\pipe\vinenode`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PIPE_NAME: &str = r"\\.\pipe\vinenode";

/// 管道名，测试或多实例场景可用 `VINENODE_PIPE` 覆盖（默认仍是 `\\.\pipe\vinenode`）。
pub fn pipe_name() -> String {
    std::env::var("VINENODE_PIPE").unwrap_or_else(|_| PIPE_NAME.to_string())
}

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
    /// Read server.properties with labels/groups/field kinds.
    Props { id: String },
    /// Write changed server.properties keys.
    SetProps { id: String, changes: std::collections::BTreeMap<String, String> },
    /// Read service.toml settings shown on the config page.
    ServiceSettings { id: String },
    SetServiceSettings {
        id: String,
        #[serde(default)]
        xms: Option<String>,
        #[serde(default)]
        xmx: Option<String>,
        #[serde(default)]
        policy: Option<String>,
        #[serde(default)]
        autostart: Option<bool>,
        /// Java executable path (empty string = let vined auto-pick)
        #[serde(default)]
        java: Option<String>,
    },
    Backups { id: String },
    /// Automatic world-backup schedule (backup.json).
    BackupSchedule { id: String },
    SetBackupSchedule {
        id: String,
        enabled: bool,
        interval_hours: u64,
        keep: usize,
        /// 异地副本目录（空 = 关闭；不传时保留原值）
        #[serde(default)]
        offsite_dir: Option<String>,
    },
    BackupCreate { id: String },
    BackupRestore { id: String, file: String },
    BackupDelete { id: String, file: String },
    /// 校验备份 zip 的完整性（逐条解压核对 CRC，检查 _vine/meta.json 列出的世界/配置是否齐全）
    BackupVerify { id: String, file: String },
    /// 列出异地副本目录里的 world-*.zip
    OffsiteList { id: String },
    /// 把异地副本目录里的某个 zip 复制回本机备份列表（先校验再复制）
    OffsiteImport { id: String, file: String },
    /// 工作目录里的旧留底（*.before-restore-*、*.reset-*）
    Leftovers { id: String },
    LeftoverClean { id: String, names: Vec<String> },
    /// 最近 1 小时的内存 / TPS 采样点
    History { id: String },
    /// Daily scheduled tasks (daily restart / backup / console command) stored in tasks.json.
    DailyTasks { id: String },
    SetDailyTasks { id: String, tasks: Vec<crate::tasks::DailyTask> },
    /// Minecraft plugins / mods: list, enable/disable, delete, Modrinth search and install.
    Addons { id: String },
    AddonToggle { id: String, file: String },
    AddonDelete { id: String, file: String },
    AddonSearch { id: String, query: String },
    AddonInstall { id: String, project_id: String },
    AddonInstallUrl { id: String, url: String, filename: String },
    /// Ask Modrinth (by sha1) whether installed plugins/mods have a newer compatible version; update one in place.
    AddonCheckUpdates { id: String },
    AddonUpdate { id: String, file: String },
    /// World directories with sizes; reset the main world (service must be stopped).
    Worlds { id: String },
    WorldReset { id: String },
    /// Delete a non-main world (service must be stopped).
    WorldDelete { id: String, name: String },
    /// Create a new world by switching `level-name` / `level-seed` (generated on next start).
    WorldCreate { id: String, name: String, #[serde(default)] seed: Option<String> },
    /// Scan an existing server directory to import it as a managed service.
    ImportScan { dir: String },
    ImportService { spec: Value },
    /// Read whitelist / ops / banned players / banned IPs (Minecraft services).
    Players { id: String },
    /// Player management: whitelist-add | whitelist-remove | op | deop | ban | pardon | ban-ip | unban-ip.
    PlayerAction {
        id: String,
        action: String,
        target: String,
        #[serde(default)]
        level: Option<u8>,
        #[serde(default)]
        reason: Option<String>,
    },
    /// Remove a service from the daemon (must be stopped first).
    RemoveService { id: String },
    /// Probe local runtimes (java / node) and common install folders.
    EnvProbe,
    /// Minecraft version list from Mojang manifest (cached, offline-fallback).
    McVersions,
    /// Which server loaders support the given Minecraft version.
    McLoaders { mc_version: String },
    /// Start a background install job ("from scratch" wizard). `spec.kind` = mc | vinechat | filebridge | custom.
    BuilderInstall { spec: Value },
    BuilderStatus,
    /// 多隧道（多洞）：状态、保存 / 删除 / 启停（data/tunnels.toml）
    TunnelsStatus,
    TunnelSave { tunnel: Value },
    TunnelDelete { id: String },
    TunnelToggle { id: String, enabled: bool },
    /// 多洞 SRV 自动调度：开关（写 network.toml 的 srv_auto）与立即同步
    SrvAutoSet { enabled: bool },
    SrvAutoSync,
    NetworkConfig,
    SetNetworkConfig { patch: Value },
    NetworkStatus,
    NetworkApplyDns,
    DdnsSync,
    /// Offline push notification (webhook) settings stored in notify.toml.
    NotifyConfig,
    SetNotifyConfig { patch: Value },
    /// Send a test message to the configured webhook (blocking, returns ok / error).
    NotifyTest { #[serde(default)] text: Option<String> },
    /// 导出诊断包到 data/diag/xxx.zip
    DiagnoseExport,
    /// 服务端 / 插件模组更新检测：立即检测并写缓存
    UpdateCheck { id: String },
    /// 读取上次检测缓存
    UpdateCached { id: String },
    /// 一键替换服务端 jar（需先停服；Paper / 原版）
    UpdateApply { id: String },
    /// 全局设置（data/settings.toml）：旧备份复检、WebDAV 云备份等
    GlobalSettings,
    SetGlobalSettings { patch: Value },
    /// 测试 WebDAV 连接（patch 里的字段先覆盖当前设置，方便保存前测）
    CloudTest { #[serde(default)] patch: Option<Value> },
    /// Adopt a process that is already running outside VineNode (old daemon / watchdog / started by hand).
    /// The daemon only watches it (status / memory / logs); its stdio is not reattach-able.
    AdoptService { id: String, pid: u32 },
    /// Stop watching an adopted process without killing it.
    ReleaseAdopt { id: String },
    /// Daemon health/version info for the GUI status pill.
    DaemonInfo,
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