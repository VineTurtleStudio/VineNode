//! Service definition model (`data/services/<id>/service.toml`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceKind {
    /// Minecraft Java server launched directly as `java -Xms.. -Xmx.. -jar ...`.
    McJava,
    /// Any long-running executable (VineChat, FileBridge, SakuraLauncher, ...).
    Process,
}

impl ServiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ServiceKind::McJava => "mc-java",
            ServiceKind::Process => "process",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    Always,
    #[default]
    OnFailure,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalMode {
    #[default]
    Pipe,
    Pty,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Launch {
    /// mc-java: path to java.exe, relative to workdir unless absolute.
    #[serde(default)]
    pub java: Option<String>,
    /// mc-java: server jar, relative to workdir.
    #[serde(default)]
    pub jar: Option<String>,
    #[serde(default)]
    pub xms: Option<String>,
    #[serde(default)]
    pub xmx: Option<String>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// process: executable, relative to workdir unless absolute.
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Restart {
    #[serde(default)]
    pub policy: RestartPolicy,
    /// Seconds to wait before each successive restart attempt.
    #[serde(default = "default_backoff")]
    pub backoff: Vec<u64>,
    /// Consecutive failures before the circuit breaker trips.
    #[serde(default = "default_max_failures")]
    pub max_failures: u32,
    /// A run at least this long resets the failure counter.
    #[serde(default = "default_stable_secs")]
    pub stable_secs: u64,
}

impl Default for Restart {
    fn default() -> Self {
        Self {
            policy: RestartPolicy::OnFailure,
            backoff: default_backoff(),
            max_failures: default_max_failures(),
            stable_secs: default_stable_secs(),
        }
    }
}

fn default_backoff() -> Vec<u64> {
    vec![5, 10, 20, 60]
}
fn default_max_failures() -> u32 {
    5
}
fn default_stable_secs() -> u64 {
    60
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Health {
    #[serde(default)]
    pub port: Option<u16>,
    /// Log substring that means the service is up (e.g. `Done (`).
    #[serde(default)]
    pub startup_pattern: Option<String>,
    #[serde(default = "default_startup_timeout")]
    pub startup_timeout_secs: u64,
}

fn default_startup_timeout() -> u64 {
    120
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Control {
    /// Line written to stdin for a graceful stop (MC: `stop`).
    #[serde(default)]
    pub stop_command: Option<String>,
    #[serde(default = "default_stop_timeout")]
    pub stop_timeout_secs: u64,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            stop_command: None,
            stop_timeout_secs: default_stop_timeout(),
        }
    }
}

fn default_stop_timeout() -> u64 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Autostart {
    #[serde(default)]
    pub enabled: bool,
    /// `logon` or `boot`. Kept as a plain string; the UI/installer interprets it.
    #[serde(default = "default_trigger")]
    pub trigger: String,
}

impl Default for Autostart {
    fn default() -> Self {
        Self { enabled: false, trigger: default_trigger() }
    }
}

fn default_trigger() -> String {
    "logon".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceConfig {
    pub id: String,
    pub name: String,
    pub kind: ServiceKind,
    pub workdir: String,
    #[serde(default)]
    pub launch: Launch,
    #[serde(default)]
    pub restart: Restart,
    #[serde(default)]
    pub health: Health,
    #[serde(default)]
    pub control: Control,
    #[serde(default)]
    pub autostart: Autostart,
    #[serde(default)]
    pub terminal: TerminalMode,
}

impl ServiceConfig {
    /// Command line for a `process` service: (program, args).
    pub fn program_command(&self) -> Result<(String, Vec<String>), String> {
        let program = self
            .launch
            .program
            .clone()
            .ok_or_else(|| format!("service '{}': launch.program is empty", self.id))?;
        Ok((program, self.launch.args.clone()))
    }

    /// Command line for an `mc-java` service: (java, args).
    pub fn mc_command(&self) -> Result<(String, Vec<String>), String> {
        let java = self
            .launch
            .java
            .clone()
            .unwrap_or_else(|| "java/bin/java.exe".to_string());
        let jar = self
            .launch
            .jar
            .clone()
            .ok_or_else(|| format!("service '{}': launch.jar is empty", self.id))?;
        let mut args = Vec::new();
        if let Some(xms) = &self.launch.xms {
            args.push(format!("-Xms{xms}"));
        }
        if let Some(xmx) = &self.launch.xmx {
            args.push(format!("-Xmx{xmx}"));
        }
        args.extend(self.launch.extra_args.iter().cloned());
        args.push("-jar".into());
        args.push(jar);
        args.push("nogui".into());
        Ok((java, args))
    }

    /// Effective stop line: explicit `control.stop_command`, or `stop` for mc-java.
    pub fn stop_line(&self) -> Option<String> {
        match (&self.control.stop_command, self.kind) {
            (Some(s), _) => Some(s.clone()),
            (None, ServiceKind::McJava) => Some("stop".into()),
            (None, ServiceKind::Process) => None,
        }
    }
}

/// Where the daemon keeps its own files (`data/` next to the exe, or `VINENODE_DATA`).
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("VINENODE_DATA") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("data")))
        .unwrap_or_else(|| PathBuf::from("data"))
}

/// Load every `data/services/<id>/service.toml`, sorted by id.
pub fn load_services(data: &Path) -> Vec<Result<ServiceConfig, String>> {
    let dir = data.join("services");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path().join("service.toml"))
                .filter(|p| p.is_file())
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
        .into_iter()
        .map(|p| {
            let raw = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            let mut cfg: ServiceConfig =
                toml::from_str(&raw).map_err(|e| format!("{}: {e}", p.display()))?;
            if cfg.id.trim().is_empty() {
                cfg.id = p
                    .parent()
                    .and_then(|d| d.file_name())
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
            }
            Ok(cfg)
        })
        .collect()
}