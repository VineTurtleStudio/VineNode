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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Health {
    #[serde(default)]
    pub port: Option<u16>,
    /// Log substring that means the service is up (e.g. `Done (`).
    #[serde(default)]
    pub startup_pattern: Option<String>,
    #[serde(default = "default_startup_timeout")]
    pub startup_timeout_secs: u64,
    /// 运行中端口连续不可达超过这么多秒就当作卡死处理（结束进程并按重启策略接手）；0 = 不检测
    #[serde(default = "default_hang_secs")]
    pub hang_secs: u64,
}

fn default_hang_secs() -> u64 {
    120
}

impl Default for Health {
    fn default() -> Self {
        Self { port: None, startup_pattern: None, startup_timeout_secs: default_startup_timeout(), hang_secs: default_hang_secs() }
    }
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

    /// Serialise back to `service.toml` text (hand-written so paths use TOML literal
    /// strings and the layout matches the examples/README).
    pub fn to_toml_string(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!("id = {}\n", toml_str(&self.id)));
        s.push_str(&format!("name = {}\n", toml_str(&self.name)));
        s.push_str(&format!("kind = \"{}\"\n", self.kind.as_str()));
        s.push_str(&format!("workdir = {}\n", toml_str(&self.workdir)));

        s.push_str("\n[launch]\n");
        if let Some(v) = &self.launch.java {
            s.push_str(&format!("java = {}\n", toml_str(v)));
        }
        if let Some(v) = &self.launch.jar {
            s.push_str(&format!("jar = {}\n", toml_str(v)));
        }
        if let Some(v) = &self.launch.xms {
            s.push_str(&format!("xms = \"{v}\"\n"));
        }
        if let Some(v) = &self.launch.xmx {
            s.push_str(&format!("xmx = \"{v}\"\n"));
        }
        if !self.launch.extra_args.is_empty() {
            s.push_str(&format!("extra_args = {}\n", toml_str_array(&self.launch.extra_args)));
        }
        if let Some(v) = &self.launch.program {
            s.push_str(&format!("program = {}\n", toml_str(v)));
        }
        if !self.launch.args.is_empty() {
            s.push_str(&format!("args = {}\n", toml_str_array(&self.launch.args)));
        }
        if !self.launch.env.is_empty() {
            let kv: Vec<String> = self.launch.env.iter().map(|(k, v)| format!("{k} = {}", toml_str(v))).collect();
            s.push_str(&format!("env = {{ {} }}\n", kv.join(", ")));
        }

        s.push_str("\n[restart]\n");
        s.push_str(&format!(
            "policy = \"{}\"\n",
            match self.restart.policy {
                RestartPolicy::Always => "always",
                RestartPolicy::OnFailure => "on-failure",
                RestartPolicy::Never => "never",
            }
        ));
        s.push_str(&format!("backoff = [{}]\n", self.restart.backoff.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")));
        s.push_str(&format!("max_failures = {}\n", self.restart.max_failures));
        s.push_str(&format!("stable_secs = {}\n", self.restart.stable_secs));

        if self.health.port.is_some() || self.health.startup_pattern.as_ref().is_some_and(|p| !p.is_empty()) {
            s.push_str("\n[health]\n");
            if let Some(p) = self.health.port {
                s.push_str(&format!("port = {p}\n"));
            }
            if let Some(pat) = &self.health.startup_pattern {
                if !pat.is_empty() {
                    s.push_str(&format!("startup_pattern = {}\n", toml_str(pat)));
                }
            }
            if self.health.startup_timeout_secs != default_startup_timeout() {
                s.push_str(&format!("startup_timeout_secs = {}\n", self.health.startup_timeout_secs));
            }
            if self.health.hang_secs != default_hang_secs() {
                s.push_str(&format!("hang_secs = {}\n", self.health.hang_secs));
            }
        }

        if self.control.stop_command.as_ref().is_some_and(|c| !c.is_empty()) || self.control.stop_timeout_secs != default_stop_timeout() {
            s.push_str("\n[control]\n");
            if let Some(cmd) = &self.control.stop_command {
                if !cmd.is_empty() {
                    s.push_str(&format!("stop_command = {}\n", toml_str(cmd)));
                }
            }
            if self.control.stop_timeout_secs != default_stop_timeout() {
                s.push_str(&format!("stop_timeout_secs = {}\n", self.control.stop_timeout_secs));
            }
        }

        s.push_str("\n[autostart]\n");
        s.push_str(&format!("enabled = {}\n", self.autostart.enabled));
        s.push_str(&format!("trigger = \"{}\"\n", self.autostart.trigger));
        s
    }
}

fn toml_str(s: &str) -> String {
    if !s.contains('\'') && !s.contains('\n') && !s.contains('\r') {
        format!("'{s}'")
    } else {
        format!("{:?}", s)
    }
}

fn toml_str_array(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|i| toml_str(i)).collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_roundtrip() {
        let mut cfg = ServiceConfig {
            id: "demo".into(),
            name: "Demo Server".into(),
            kind: ServiceKind::Process,
            workdir: r"C:\VineTurtleStudio\Demo".into(),
            launch: Launch {
                program: Some(r"C:\Env\node\node.exe".into()),
                args: vec!["server.js".into(), "--port".into(), "8787".into()],
                env: BTreeMap::from([("A".to_string(), "b".to_string())]),
                ..Default::default()
            },
            restart: Restart::default(),
            health: Health { port: Some(8787), startup_pattern: None, startup_timeout_secs: 120, hang_secs: 120 },
            control: Control::default(),
            autostart: Autostart { enabled: true, trigger: "logon".into() },
            terminal: TerminalMode::Pipe,
        };
        let text = cfg.to_toml_string();
        let back: ServiceConfig = toml::from_str(&text).expect("parse back");
        assert_eq!(back.id, cfg.id);
        assert_eq!(back.launch.args, cfg.launch.args);
        assert_eq!(back.health.port, Some(8787));
        assert!(back.autostart.enabled);
        assert_eq!(back.control.stop_command, None);
        cfg.kind = ServiceKind::McJava;
        cfg.launch = Launch { java: Some(r"java\bin\java.exe".into()), jar: Some("server.jar".into()), xms: Some("2G".into()), xmx: Some("6G".into()), ..Default::default() };
        cfg.control.stop_command = Some("stop".into());
        cfg.control.stop_timeout_secs = 60;
        let back2: ServiceConfig = toml::from_str(&cfg.to_toml_string()).expect("parse mc back");
        assert_eq!(back2.kind, ServiceKind::McJava);
        assert_eq!(back2.launch.xmx.as_deref(), Some("6G"));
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