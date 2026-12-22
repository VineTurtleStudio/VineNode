//! Daemon state: owns one supervisor handle per configured service and
//! translates protocol requests into supervisor commands.

use crate::builder;
use crate::diagnose;
use crate::network;
use crate::protocol::{Request, Response};
use crate::supervisor::{audit, spawn_service, Ctrl, ServiceHandle, ServiceStatus};
use chrono::Local;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use vinenode_core::{load_services, ServiceConfig};

pub struct Daemon {
    pub data_dir: PathBuf,
    services: Mutex<Vec<ServiceHandle>>,
    pub job: builder::JobRef,
    started_at: chrono::DateTime<Local>,
}

impl Daemon {
    pub fn load(data_dir: &Path) -> Self {
        let mut services = Vec::new();
        for item in load_services(data_dir) {
            match item {
                Ok(cfg) => {
                    let handle = spawn_service(cfg.clone(), data_dir);
                    if cfg.autostart.enabled {
                        let tx = handle.tx.clone();
                        tokio::spawn(async move {
                            let (rtx, rrx) = tokio::sync::oneshot::channel();
                            if tx.send(Ctrl::Start(rtx)).await.is_ok() {
                                let _ = rrx.await;
                            }
                        });
                    }
                    services.push(handle);
                }
                Err(e) => eprintln!("[vined] skip invalid service: {e}"),
            }
        }
        // make sure network settings file exists (imports legacy ddns config on first run)
        let _ = network::load_or_init(data_dir);
        // DDNS 定时自动同步（设置里开了 ddns_auto 才真正干活）
        network::ddns_auto_loop(data_dir.to_path_buf());
        // 旧备份定时复检（settings.toml 里开了 backup_recheck_enabled 才干活）
        crate::settings::recheck_loop(data_dir.to_path_buf());
        // 定时更新检测（settings.toml 的 update_check_hours，0 = 关闭）
        crate::updates::auto_loop(data_dir.to_path_buf());
        // 多隧道总管（tunnels.toml 里有隧道才真正干活）
        crate::tunnels::start(data_dir);
        Self { data_dir: data_dir.to_path_buf(), services: Mutex::new(services), job: builder::new_job(), started_at: Local::now() }
    }

    pub fn statuses(&self) -> Vec<ServiceStatus> {
        self.services.lock().unwrap().iter().map(|s| s.snapshot()).collect()
    }

    pub fn has_service(&self, id: &str) -> bool {
        self.find(id).is_some()
    }

    fn find(&self, id: &str) -> Option<ServiceHandle> {
        self.services
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.shared.lock().unwrap().cfg.id == id)
            .cloned()
    }

    fn cfg_of(&self, id: &str) -> Option<ServiceConfig> {
        self.find(id).map(|h| h.shared.lock().unwrap().cfg.clone())
    }

    /// Write `service.toml` for a new service and start supervising it.
    pub fn register_service(&self, cfg: ServiceConfig, start_after: bool) -> Result<ServiceHandle, String> {
        let id = cfg.id.clone();
        if let Some(_) = self.find(&id) {
            return Err(format!("服务 '{id}' 已存在"));
        }
        if !Path::new(&cfg.workdir).is_dir() {
            return Err(format!("工作目录不存在：{}", cfg.workdir));
        }
        let dir = self.data_dir.join("services").join(&id);
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
        let path = dir.join("service.toml");
        let text = cfg.to_toml_string();
        std::fs::write(&path, &text).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
        // re-parse so the live config is exactly what a daemon restart would load
        let cfg: ServiceConfig = toml::from_str(&text).map_err(|e| {
            let _ = std::fs::remove_file(&path);
            format!("service.toml 校验失败：{e}")
        })?;
        let handle = spawn_service(cfg, &self.data_dir);
        self.services.lock().unwrap().push(handle.clone());
        audit(&self.data_dir, &id, "service created");
        if start_after {
            let tx = handle.tx.clone();
            let id2 = id.clone();
            let spawn = async move {
                let (rtx, rrx) = tokio::sync::oneshot::channel();
                if tx.send(Ctrl::Start(rtx)).await.is_ok() {
                    if let Err(e) = rrx.await.unwrap_or_else(|_| Err("supervisor dropped the request".into())) {
                        eprintln!("[vined] start {id2} after create failed: {e}");
                    }
                }
            };
            match tokio::runtime::Handle::try_current() {
                Ok(h) => {
                    h.spawn(spawn);
                }
                Err(_) => eprintln!("[vined] no tokio runtime to auto-start {id}"),
            }
        }
        Ok(handle)
    }

    async fn remove_service(&self, id: &str) -> Result<serde_json::Value, String> {
        let h = self.find(id).ok_or_else(|| format!("unknown service '{id}'"))?;
        if h.is_running() {
            return Err("请先停止服务再移除".into());
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = h.tx.send(Ctrl::Shutdown(tx)).await;
        let _ = rx.await;
        {
            let mut list = self.services.lock().unwrap();
            list.retain(|x| x.shared.lock().unwrap().cfg.id != id);
        }
        let dir = self.data_dir.join("services").join(id);
        let backups = dir.join("backups");
        let keep_backups = backups.is_dir() && backups.read_dir().map(|mut d| d.next().is_some()).unwrap_or(false);
        if keep_backups {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    if e.file_name() == "backups" {
                        continue;
                    }
                    if e.path().is_dir() {
                        let _ = std::fs::remove_dir_all(e.path());
                    } else {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        } else {
            let _ = std::fs::remove_dir_all(&dir);
        }
        audit(&self.data_dir, id, "service removed");
        Ok(json!({"id": id, "kept_backups": keep_backups, "backups_dir": if keep_backups { Some(backups.display().to_string()) } else { None }}))
    }

    async fn ctrl(&self, id: &str, make: impl FnOnce(tokio::sync::oneshot::Sender<Result<(), String>>) -> Ctrl) -> Result<(), String> {
        let h = self.find(id).ok_or_else(|| format!("unknown service '{id}'"))?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        h.tx.send(make(tx)).await.map_err(|_| "supervisor task is gone".to_string())?;
        rx.await.map_err(|_| "supervisor dropped the request".to_string())?
    }

    pub async fn handle(self: &Arc<Self>, req: Request) -> Response {
        match req {
            Request::Status => Response::ok(json!(self.statuses())),
            Request::Start { id } => match self.ctrl(&id, Ctrl::Start).await {
                Ok(()) => Response::ok(json!({"id": id, "action": "start"})),
                Err(e) => Response::err(e),
            },
            Request::Stop { id, force } => match self.ctrl(&id, |r| Ctrl::Stop { force, reply: r }).await {
                Ok(()) => Response::ok(json!({"id": id, "action": if force {"kill"} else {"stop"}})),
                Err(e) => Response::err(e),
            },
            Request::Restart { id } => match self.ctrl(&id, Ctrl::Restart).await {
                Ok(()) => Response::ok(json!({"id": id, "action": "restart"})),
                Err(e) => Response::err(e),
            },
            Request::Send { id, line } => match self.ctrl(&id, |r| Ctrl::Send { line: line.clone(), reply: r }).await {
                Ok(()) => Response::ok(json!({"id": id, "sent": line})),
                Err(e) => Response::err(e),
            },
            Request::AutoRestart { id, enabled } => match self.ctrl(&id, |r| Ctrl::SetAuto { enabled, reply: r }).await {
                Ok(()) => {
                    audit(&self.data_dir, &id, &format!("auto-restart {}", if enabled { "on" } else { "off" }));
                    Response::ok(json!({"id": id, "auto_restart": enabled}))
                }
                Err(e) => Response::err(e),
            },
            Request::Logs { id, lines, after } => match self.find(&id) {
                Some(h) => match after {
                    Some(a) => Response::ok(json!({"id": id, "lines": h.after(a), "next": h.last_seq()})),
                    None => Response::ok(json!({"id": id, "lines": h.tail(lines), "next": h.last_seq()})),
                },
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::Props { id } => match self.cfg_of(&id) {
                Some(cfg) => match crate::config::read_props(&cfg) {
                    Ok(v) => Response::ok(v),
                    Err(e) => Response::err(e),
                },
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::SetProps { id, changes } => match self.cfg_of(&id) {
                Some(cfg) => match crate::config::write_props(&cfg, &changes) {
                    Ok(v) => {
                        audit(&self.data_dir, &id, &format!("server.properties updated: {:?}", v.get("applied")));
                        Response::ok(v)
                    }
                    Err(e) => Response::err(e),
                },
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::ServiceSettings { id } => match self.cfg_of(&id) {
                Some(cfg) => Response::ok(crate::config::read_settings(&cfg)),
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::SetServiceSettings { id, xms, xmx, policy, autostart, java } => match self.find(&id) {
                Some(h) => {
                    let cfg = h.shared.lock().unwrap().cfg.clone();
                    match crate::config::write_settings(&self.data_dir, &cfg, xms, xmx, policy, autostart, java.clone()) {
                        Ok(v) => {
                            // mirror into the live config so the next launch/restart uses it
                            let mut s = h.shared.lock().unwrap();
                            if let Some(x) = &v["xms"].as_str() {
                                s.cfg.launch.xms = Some(x.to_string());
                            }
                            if let Some(x) = &v["xmx"].as_str() {
                                s.cfg.launch.xmx = Some(x.to_string());
                            }
                            if let Some(p) = v["policy"].as_str() {
                                s.cfg.restart.policy = match p {
                                    "always" => vinenode_core::RestartPolicy::Always,
                                    "never" => vinenode_core::RestartPolicy::Never,
                                    _ => vinenode_core::RestartPolicy::OnFailure,
                                };
                            }
                            if let Some(a) = v["autostart"].as_bool() {
                                s.cfg.autostart.enabled = a;
                            }
                            if java.is_some() {
                                s.cfg.launch.java = v["java"].as_str().filter(|x| !x.is_empty()).map(|x| x.to_string());
                            }
                            audit(&self.data_dir, &id, &format!("service settings updated: {v}"));
                            drop(s);
                            Response::ok(v)
                        }
                        Err(e) => Response::err(e),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::Players { id } => match self.cfg_of(&id) {
                Some(cfg) => Response::ok(crate::players::read(&cfg)),
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::PlayerAction { id, action, target, level, reason } => {
                let Some(h) = self.find(&id) else {
                    return Response::err(format!("unknown service '{id}'"));
                };
                let (cfg, status, has_pid) = {
                    let s = h.shared.lock().unwrap();
                    (s.cfg.clone(), s.status.clone(), s.pid.is_some())
                };
                if cfg.kind != vinenode_core::ServiceKind::McJava {
                    return Response::err("玩家管理只支持 Minecraft 服务");
                }
                let res: Result<serde_json::Value, String> = match status.as_str() {
                    "starting" => Err("服务正在启动，等进入「运行中」再操作".into()),
                    "stopping" => Err("服务正在停止，稍后再试".into()),
                    "running" if has_pid => match crate::players::command_for(&action, &target, level, reason.as_deref()) {
                        Ok(line) => match self.ctrl(&id, |r| Ctrl::Send { line: line.clone(), reply: r }).await {
                            Ok(()) => Ok(json!({"via": "console", "command": line})),
                            Err(e) => Err(e),
                        },
                        Err(e) => Err(e),
                    },
                    // 已停止 / 已熔断 / 外部进程：直接改文件，下次启动生效
                    _ => {
                        let c = cfg.clone();
                        let a = action.clone();
                        let t = target.clone();
                        let r = reason.clone();
                        match tokio::task::spawn_blocking(move || crate::players::apply_files(&c, &a, &t, level, r.as_deref())).await {
                            Ok(Ok(())) => Ok(json!({"via": "file"})),
                            Ok(Err(e)) => Err(e),
                            Err(e) => Err(format!("task failed: {e}")),
                        }
                    }
                };
                match res {
                    Ok(v) => {
                        audit(&self.data_dir, &id, &format!("players: {action} {target} via {}", v["via"].as_str().unwrap_or("?")));
                        Response::ok(v)
                    }
                    Err(e) => Response::err(e),
                }
            }
            Request::Backups { id } => match self.cfg_of(&id) {
                Some(_) => Response::ok(crate::config::list_backups(&self.data_dir, &id)),
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::BackupSchedule { id } => match self.find(&id) {
                Some(h) => {
                    let s = h.shared.lock().unwrap();
                    Response::ok(crate::config::schedule_json(&s.backup))
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::SetBackupSchedule { id, enabled, interval_hours, keep, offsite_dir } => {
                if self.find(&id).is_none() {
                    return Response::err(format!("unknown service '{id}'"));
                }
                if interval_hours == 0 || interval_hours > 24 * 7 {
                    return Response::err("备份间隔应为 1–168 小时");
                }
                if keep == 0 || keep > 200 {
                    return Response::err("保留份数应为 1–200");
                }
                let mut sched = crate::config::load_schedule(&self.data_dir, &id);
                if let Some(off) = &offsite_dir {
                    match crate::config::check_offsite_dir(off) {
                        Ok(clean) => sched.offsite_dir = clean,
                        Err(e) => return Response::err(e),
                    }
                }
                let was_enabled = sched.enabled;
                sched.enabled = enabled;
                sched.interval_hours = interval_hours;
                sched.keep = keep;
                // 重新开启时清掉上次时间，让守护尽快先做一份
                if enabled && !was_enabled {
                    sched.last_run_at = None;
                }
                if let Err(e) = crate::config::save_schedule(&self.data_dir, &id, &sched) {
                    return Response::err(e);
                }
                if let Err(e) = self.ctrl(&id, |r| Ctrl::SetBackup { schedule: sched.clone(), reply: r }).await {
                    return Response::err(e);
                }
                audit(
                    &self.data_dir,
                    &id,
                    &format!("backup schedule: enabled={enabled} every {interval_hours}h keep {keep} offsite={}", sched.offsite_dir),
                );
                Response::ok(crate::config::schedule_json(&sched))
            }
            Request::DailyTasks { id } => match self.find(&id) {
                Some(h) => {
                    let tasks = h.shared.lock().unwrap().tasks.clone();
                    Response::ok(json!({"id": id, "tasks": tasks}))
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::SetDailyTasks { id, tasks } => {
                if self.find(&id).is_none() {
                    return Response::err(format!("unknown service '{id}'"));
                }
                match crate::tasks::set(&self.data_dir, &id, tasks) {
                    Ok(saved) => {
                        if let Err(e) = self.ctrl(&id, |r| Ctrl::SetTasks { tasks: saved.clone(), reply: r }).await {
                            return Response::err(e);
                        }
                        audit(&self.data_dir, &id, &format!("daily tasks updated: {} 条", saved.len()));
                        Response::ok(json!({"id": id, "tasks": saved}))
                    }
                    Err(e) => Response::err(e),
                }
            }
            Request::BackupCreate { id } => match self.cfg_of(&id) {
                Some(cfg) => {
                    let data_dir = self.data_dir.clone();
                    let sched = crate::config::load_schedule(&self.data_dir, &id);
                    match tokio::task::spawn_blocking(move || {
                        let offsite_dir = sched.offsite_dir.clone();
                        let keep = sched.keep.max(1);
                        let mut v = crate::config::create_backup_hot(&data_dir, &cfg)?;
                        let file = v["file"].as_str().unwrap_or("").to_string();
                        if !offsite_dir.trim().is_empty() {
                            // 异地副本失败不影响主备份：结果里带 offsite_error 让界面提示
                            match crate::config::copy_offsite(&data_dir, &cfg.id, &file, &offsite_dir) {
                                Ok(p) => {
                                    crate::config::prune_offsite(&offsite_dir, keep);
                                    v["offsite"] = json!(p);
                                }
                                Err(e) => v["offsite_error"] = json!(e),
                            }
                        }
                        match crate::settings::sync_cloud(&data_dir, &cfg.id, &file) {
                            Ok(Some(u)) => v["cloud"] = json!(u),
                            Ok(None) => {}
                            Err(e) => v["cloud_error"] = json!(e),
                        }
                        Ok::<_, String>(v)
                    })
                    .await
                    {
                        Ok(Ok(v)) => Response::ok(v),
                        Ok(Err(e)) => Response::err(e),
                        Err(e) => Response::err(format!("backup task failed: {e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::BackupRestore { id, file } => match self.find(&id) {
                Some(h) => {
                    if h.is_running() {
                        return Response::err("请先停止服务再恢复备份");
                    }
                    let cfg = h.shared.lock().unwrap().cfg.clone();
                    let data_dir = self.data_dir.clone();
                    match tokio::task::spawn_blocking(move || crate::config::restore_backup(&data_dir, &cfg, &file)).await {
                        Ok(Ok(v)) => Response::ok(v),
                        Ok(Err(e)) => Response::err(e),
                        Err(e) => Response::err(format!("restore task failed: {e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::BackupDelete { id, file } => match crate::config::delete_backup(&self.data_dir, &id, &file) {
                Ok(v) => Response::ok(v),
                Err(e) => Response::err(e),
            },
            Request::BackupVerify { id, file } => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || crate::config::verify_backup(&data_dir, &id, &file)).await {
                    Ok(Ok(v)) => Response::ok(v),
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("task failed: {e}")),
                }
            }
            Request::OffsiteList { id } => match self.cfg_of(&id) {
                Some(_) => Response::ok(crate::config::list_offsite(&self.data_dir, &id)),
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::OffsiteImport { id, file } => {
                let data_dir = self.data_dir.clone();
                let sid = id.clone();
                match tokio::task::spawn_blocking(move || crate::config::import_offsite(&data_dir, &sid, &file)).await {
                    Ok(Ok(v)) => {
                        audit(&self.data_dir, &id, &format!("offsite backup imported: {}", v["file"].as_str().unwrap_or("")));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("task failed: {e}")),
                }
            }
            Request::Leftovers { id } => match self.cfg_of(&id) {
                Some(cfg) => Response::ok(crate::config::list_leftovers(&cfg)),
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::LeftoverClean { id, names } => match self.cfg_of(&id) {
                Some(cfg) => match tokio::task::spawn_blocking(move || crate::config::clean_leftovers(&cfg, &names)).await {
                    Ok(Ok(v)) => {
                        audit(&self.data_dir, &id, &format!("leftovers cleaned: {} 项，释放 {} 字节", v["removed"].as_array().map(|a| a.len()).unwrap_or(0), v["freed_bytes"]));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("task failed: {e}")),
                },
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::History { id } => match self.find(&id) {
                Some(h) => {
                    let pts = h.shared.lock().unwrap().history.clone();
                    Response::ok(json!({"id": id, "interval_secs": 10, "keep": 360, "points": pts}))
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::Addons { id } => match self.cfg_of(&id) {
                Some(cfg) => {
                    if cfg.kind != vinenode_core::ServiceKind::McJava {
                        return Response::err("插件/模组管理只支持 Minecraft 服务");
                    }
                    match tokio::task::spawn_blocking(move || crate::addons::list(&cfg)).await {
                        Ok(v) => Response::ok(v),
                        Err(e) => Response::err(format!("task failed: {e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::AddonToggle { id, file } => match self.cfg_of(&id) {
                Some(cfg) => match crate::addons::toggle(&cfg, &file) {
                    Ok(v) => {
                        audit(&self.data_dir, &id, &format!("addon toggle: {file} -> {}", v["name"].as_str().unwrap_or("")));
                        Response::ok(v)
                    }
                    Err(e) => Response::err(e),
                },
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::AddonDelete { id, file } => match self.cfg_of(&id) {
                Some(cfg) => match crate::addons::delete(&cfg, &file) {
                    Ok(v) => {
                        audit(&self.data_dir, &id, &format!("addon delete: {file}"));
                        Response::ok(v)
                    }
                    Err(e) => Response::err(e),
                },
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::AddonSearch { id, query } => match self.cfg_of(&id) {
                Some(cfg) => {
                    if cfg.kind != vinenode_core::ServiceKind::McJava {
                        return Response::err("插件/模组管理只支持 Minecraft 服务");
                    }
                    match tokio::task::spawn_blocking(move || crate::addons::search(&cfg, &query)).await {
                        Ok(Ok(v)) => Response::ok(v),
                        Ok(Err(e)) => Response::err(e),
                        Err(e) => Response::err(format!("task failed: {e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::AddonInstall { id, project_id } => match self.cfg_of(&id) {
                Some(cfg) => {
                    if cfg.kind != vinenode_core::ServiceKind::McJava {
                        return Response::err("插件/模组管理只支持 Minecraft 服务");
                    }
                    let pid = project_id.clone();
                    match tokio::task::spawn_blocking(move || crate::addons::install_from_modrinth(&cfg, &pid)).await {
                        Ok(Ok(v)) => {
                            audit(&self.data_dir, &id, &format!("addon install: {} -> {}", project_id, v["file"].as_str().unwrap_or("")));
                            Response::ok(v)
                        }
                        Ok(Err(e)) => Response::err(e),
                        Err(e) => Response::err(format!("task failed: {e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::AddonInstallUrl { id, url, filename } => match self.cfg_of(&id) {
                Some(cfg) => {
                    if cfg.kind != vinenode_core::ServiceKind::McJava {
                        return Response::err("插件/模组管理只支持 Minecraft 服务");
                    }
                    match tokio::task::spawn_blocking(move || crate::addons::install_from_url(&cfg, &url, &filename)).await {
                        Ok(Ok(v)) => {
                            audit(&self.data_dir, &id, &format!("addon install url: {}", v["file"].as_str().unwrap_or("")));
                            Response::ok(v)
                        }
                        Ok(Err(e)) => Response::err(e),
                        Err(e) => Response::err(format!("task failed: {e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::Worlds { id } => match self.cfg_of(&id) {
                Some(cfg) => match tokio::task::spawn_blocking(move || crate::config::list_worlds(&cfg)).await {
                    Ok(v) => Response::ok(v),
                    Err(e) => Response::err(format!("task failed: {e}")),
                },
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::AddonCheckUpdates { id } => match self.cfg_of(&id) {
                Some(cfg) => {
                    if cfg.kind != vinenode_core::ServiceKind::McJava {
                        return Response::err("插件/模组管理只支持 Minecraft 服务");
                    }
                    match tokio::task::spawn_blocking(move || crate::addons::check_updates(&cfg)).await {
                        Ok(Ok(v)) => Response::ok(v),
                        Ok(Err(e)) => Response::err(e),
                        Err(e) => Response::err(format!("task failed: {e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::AddonUpdate { id, file } => match self.cfg_of(&id) {
                Some(cfg) => {
                    if cfg.kind != vinenode_core::ServiceKind::McJava {
                        return Response::err("插件/模组管理只支持 Minecraft 服务");
                    }
                    match tokio::task::spawn_blocking(move || crate::addons::update_addon(&cfg, &file)).await {
                        Ok(Ok(v)) => {
                            audit(&self.data_dir, &id, &format!("addon update: {} -> {} ({})", v["old_file"].as_str().unwrap_or(""), v["file"].as_str().unwrap_or(""), v["version"].as_str().unwrap_or("")));
                            Response::ok(v)
                        }
                        Ok(Err(e)) => Response::err(e),
                        Err(e) => Response::err(format!("task failed: {e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::WorldReset { id } => {
                let Some(h) = self.find(&id) else {
                    return Response::err(format!("unknown service '{id}'"));
                };
                let (cfg, status) = {
                    let s = h.shared.lock().unwrap();
                    (s.cfg.clone(), s.status.clone())
                };
                if cfg.kind != vinenode_core::ServiceKind::McJava {
                    return Response::err("世界重置只支持 Minecraft 服务");
                }
                if !matches!(status.as_str(), "stopped" | "crashed") {
                    return Response::err("重置世界前请先停止服务（当前状态不是已停止）");
                }
                match tokio::task::spawn_blocking(move || crate::config::reset_world(&cfg)).await {
                    Ok(Ok(v)) => {
                        audit(&self.data_dir, &id, &format!("world reset: {}", v["reset"].as_str().unwrap_or("")));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("task failed: {e}")),
                }
            }
            Request::WorldDelete { id, name } => {
                let Some(h) = self.find(&id) else {
                    return Response::err(format!("unknown service '{id}'"));
                };
                let (cfg, status) = {
                    let s = h.shared.lock().unwrap();
                    (s.cfg.clone(), s.status.clone())
                };
                if cfg.kind != vinenode_core::ServiceKind::McJava {
                    return Response::err("世界管理只支持 Minecraft 服务");
                }
                if !matches!(status.as_str(), "stopped" | "crashed") {
                    return Response::err("删除世界前请先停止服务（当前状态不是已停止）");
                }
                match crate::config::delete_world(&cfg, &name) {
                    Ok(v) => {
                        audit(&self.data_dir, &id, &format!("world delete: {name}"));
                        Response::ok(v)
                    }
                    Err(e) => Response::err(e),
                }
            }
            Request::WorldCreate { id, name, seed } => {
                let Some(h) = self.find(&id) else {
                    return Response::err(format!("unknown service '{id}'"));
                };
                let (cfg, status) = {
                    let s = h.shared.lock().unwrap();
                    (s.cfg.clone(), s.status.clone())
                };
                if cfg.kind != vinenode_core::ServiceKind::McJava {
                    return Response::err("世界管理只支持 Minecraft 服务");
                }
                if !matches!(status.as_str(), "stopped" | "crashed") {
                    return Response::err("新建世界前请先停止服务（当前状态不是已停止）");
                }
                match crate::config::create_world(&cfg, &name, seed.as_deref()) {
                    Ok(v) => {
                        audit(&self.data_dir, &id, &format!("world create: {name}"));
                        Response::ok(v)
                    }
                    Err(e) => Response::err(e),
                }
            }
            Request::ImportScan { dir } => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || builder::import_scan(&data_dir, &dir)).await {
                    Ok(Ok(mut v)) => {
                        // flag workdirs already managed by another service
                        let existing: Vec<(String, String)> = self
                            .services
                            .lock()
                            .unwrap()
                            .iter()
                            .map(|h| {
                                let s = h.shared.lock().unwrap();
                                (s.cfg.id.clone(), s.cfg.workdir.clone())
                            })
                            .collect();
                        let same: Vec<String> = existing
                            .iter()
                            .filter(|(_, w)| w.eq_ignore_ascii_case(v["dir"].as_str().unwrap_or("")))
                            .map(|(id, _)| id.clone())
                            .collect();
                        v["managed_by"] = json!(same);
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("task failed: {e}")),
                }
            }
            Request::ImportService { spec } => match builder::import_service(self, &spec) {
                Ok(v) => {
                    audit(&self.data_dir, v["service_id"].as_str().unwrap_or("?"), &format!("imported from {}", v["dir"].as_str().unwrap_or("")));
                    Response::ok(v)
                }
                Err(e) => Response::err(e),
            },
            Request::RemoveService { id } => match self.remove_service(&id).await {
                Ok(v) => Response::ok(v),
                Err(e) => Response::err(e),
            },
            Request::EnvProbe => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || builder::env_probe(&data_dir)).await {
                    Ok(v) => Response::ok(v),
                    Err(e) => Response::err(format!("env probe failed: {e}")),
                }
            }
            Request::McVersions => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || builder::mc_versions(&data_dir)).await {
                    Ok(Ok(v)) => Response::ok(v),
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("task failed: {e}")),
                }
            }
            Request::McLoaders { mc_version } => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || builder::mc_loaders(&data_dir, &mc_version)).await {
                    Ok(Ok(v)) => Response::ok(v),
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("task failed: {e}")),
                }
            }
            Request::BuilderInstall { spec } => {
                match builder::try_begin(self, &spec) {
                    Ok(()) => {
                        builder::spawn_job(self.clone(), spec);
                        Response::ok(json!({"started": true, "job_id": self.job.lock().unwrap().job_id}))
                    }
                    Err(e) => Response::err(e),
                }
            }
            Request::BuilderStatus => Response::ok(builder::status(&self.job)),
            Request::TunnelsStatus => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || crate::tunnels::status(&data_dir)).await {
                    Ok(v) => Response::ok(v),
                    Err(e) => Response::err(format!("读取隧道状态失败：{e}")),
                }
            }
            Request::TunnelSave { tunnel } => {
                let data_dir = self.data_dir.clone();
                let res = tokio::task::spawn_blocking(move || crate::tunnels::save_tunnel(&data_dir, tunnel)).await;
                match res {
                    Ok(Ok(v)) => {
                        let id = v["tunnel"]["id"].as_str().unwrap_or("").to_string();
                        audit(&self.data_dir, "network", &format!("tunnel saved: {id}"));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("保存隧道失败：{e}")),
                }
            }
            Request::TunnelDelete { id } => {
                let data_dir = self.data_dir.clone();
                let sid = id.clone();
                match tokio::task::spawn_blocking(move || crate::tunnels::delete_tunnel(&data_dir, &sid)).await {
                    Ok(Ok(v)) => {
                        audit(&self.data_dir, "network", &format!("tunnel deleted: {id}"));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("删除隧道失败：{e}")),
                }
            }
            Request::TunnelToggle { id, enabled } => {
                let data_dir = self.data_dir.clone();
                let sid = id.clone();
                match tokio::task::spawn_blocking(move || crate::tunnels::toggle_tunnel(&data_dir, &sid, enabled)).await {
                    Ok(Ok(v)) => {
                        audit(&self.data_dir, "network", &format!("tunnel {id}: enabled={enabled}"));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("切换隧道失败：{e}")),
                }
            }
            Request::SrvAutoSet { enabled } => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || crate::tunnels::set_srv_auto(&data_dir, enabled)).await {
                    Ok(Ok(v)) => {
                        audit(&self.data_dir, "network", &format!("srv auto: enabled={enabled}"));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("设置 SRV 自动调度失败：{e}")),
                }
            }
            Request::SrvAutoSync => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || crate::tunnels::srv_sync_now(&data_dir)).await {
                    Ok(Ok(v)) => {
                        let msg = v["message"].as_str().unwrap_or("").to_string();
                        audit(&self.data_dir, "network", &format!("srv sync now: {msg}"));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("同步 SRV 失败：{e}")),
                }
            }            Request::NetworkConfig => Response::ok(network::config_json(&self.data_dir)),
            Request::SetNetworkConfig { patch } => match network::apply_patch(&self.data_dir, &patch) {
                Ok(cfg) => {
                    audit(&self.data_dir, "network", "network settings updated");
                    Response::ok(serde_json::to_value(cfg).unwrap_or(json!({})))
                }
                Err(e) => Response::err(e),
            },
            Request::NetworkStatus => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || network::status(&data_dir)).await {
                    Ok(v) => Response::ok(v),
                    Err(e) => Response::err(format!("network status failed: {e}")),
                }
            }
            Request::NetworkApplyDns => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || network::apply_dns(&data_dir)).await {
                    Ok(Ok(v)) => {
                        audit(&self.data_dir, "network", &format!("dns apply: {}", v["message"].as_str().unwrap_or("")));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("dns apply failed: {e}")),
                }
            }
            Request::AdoptService { id, pid } => {
                let Some(h) = self.find(&id) else {
                    return Response::err(format!("unknown service '{id}'"));
                };
                let (port, cur_pid) = {
                    let s = h.shared.lock().unwrap();
                    (s.cfg.health.port, s.pid)
                };
                if let Some(cur) = cur_pid {
                    return Response::err(format!("服务 '{id}' 已在跟踪 pid {cur}，无需认领"));
                }
                if !crate::metrics::is_alive(pid) {
                    return Response::err(format!("进程 {pid} 不存在或已经退出"));
                }
                // 配置了端口的服务，要求这个 PID 确实就是该端口的监听者，避免认领错进程
                if let Some(p) = port {
                    let owner = pid;
                    let actual = tokio::task::spawn_blocking(move || crate::metrics::listener_pid(p)).await.unwrap_or(None);
                    if actual != Some(owner) {
                        let who = actual.map(|x| format!("当前监听端口 {p} 的进程是 pid {x}")).unwrap_or_else(|| format!("端口 {p} 当前没有进程在监听"));
                        return Response::err(format!("pid {pid} 不是端口 {p} 的监听进程（{who}），已取消认领"));
                    }
                }
                match self.ctrl(&id, |r| Ctrl::Adopt { pid, reply: r }).await {
                    Ok(()) => Response::ok(json!({"id": id, "pid": pid, "adopted": true})),
                    Err(e) => Response::err(e),
                }
            }
            Request::ReleaseAdopt { id } => match self.ctrl(&id, |r| Ctrl::ReleaseAdopt(r)).await {
                Ok(()) => Response::ok(json!({"id": id, "released": true})),
                Err(e) => Response::err(e),
            },
            Request::DaemonInfo => {
                let started = self.started_at;
                let uptime = (chrono::Local::now() - started).num_seconds().max(0) as u64;
                let services = self.statuses();
                let running = services.iter().filter(|s| s.status == "running" || s.status == "external").count();
                Response::ok(json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "pid": std::process::id(),
                    "started_at": started.to_rfc3339(),
                    "uptime_secs": uptime,
                    "data_dir": self.data_dir.display().to_string(),
                    "pipe": crate::protocol::pipe_name(),
                    "services": services.len(),
                    "running": running,
                    "disk_free_bytes": crate::metrics::disk_space(&self.data_dir).map(|(a, _)| a),
                    "disk_total_bytes": crate::metrics::disk_space(&self.data_dir).map(|(_, t)| t),
                }))
            }
            Request::DdnsSync => {
                let data_dir = self.data_dir.clone();
                match tokio::task::spawn_blocking(move || network::ddns_sync(&data_dir)).await {
                    Ok(Ok(v)) => {
                        audit(&self.data_dir, "network", &format!("ddns sync: {v}"));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("ddns sync failed: {e}")),
                }
            }
            Request::DiagnoseExport => {
                let data_dir = self.data_dir.clone();
                let services = json!(self.statuses());
                let started = self.started_at;
                let uptime = (chrono::Local::now() - started).num_seconds().max(0) as u64;
                let info = json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "pid": std::process::id(),
                    "started_at": started.to_rfc3339(),
                    "uptime_secs": uptime,
                    "data_dir": self.data_dir.display().to_string(),
                    "pipe": crate::protocol::pipe_name(),
                });
                match tokio::task::spawn_blocking(move || diagnose::export(&data_dir, services, info)).await {
                    Ok(Ok(v)) => {
                        audit(&self.data_dir, "system", &format!("diagnose export: {}", v["file"].as_str().unwrap_or("")));
                        Response::ok(v)
                    }
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("导出诊断包失败: {e}")),
                }
            }
            Request::NotifyConfig => Response::ok(crate::notify::config_json(&self.data_dir)),
            Request::SetNotifyConfig { patch } => match crate::notify::apply_patch(&self.data_dir, &patch) {
                Ok(cfg) => {
                    audit(&self.data_dir, "notify", &format!("notify settings updated: enabled={} kind={} players={}", cfg.enabled, cfg.webhook_kind, cfg.notify_players));
                    Response::ok(serde_json::to_value(cfg).unwrap_or(json!({})))
                }
                Err(e) => Response::err(e),
            },
            Request::NotifyTest { text } => {
                let data_dir = self.data_dir.clone();
                let msg = text.unwrap_or_default();
                match tokio::task::spawn_blocking(move || {
                    let mut cfg = crate::notify::load(&data_dir);
                    if cfg.webhook_url.trim().is_empty() {
                        return Err("请先填写并保存 Webhook 地址".to_string());
                    }
                    cfg.enabled = true;
                    let body = if msg.trim().is_empty() { "这是一条测试通知：看到这条消息说明推送配置成功。".to_string() } else { msg };
                    crate::notify::send_sync(&cfg, &format!("【VineNode】测试通知\n{body}"))
                })
                .await
                {
                    Ok(Ok(())) => {
                        audit(&self.data_dir, "notify", "test notification sent");
                        Response::ok(json!({"sent": true}))
                    }
                    Ok(Err(e)) => Response::err(format!("发送失败：{e}")),
                    Err(e) => Response::err(format!("发送失败：{e}")),
                }
            }
            Request::GlobalSettings => Response::ok(crate::settings::config_json(&self.data_dir)),
            Request::UpdateCached { id } => match self.cfg_of(&id) {
                Some(_) => Response::ok(json!({ "id": id, "cached": crate::updates::cached(&self.data_dir, &id) })),
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::UpdateCheck { id } => match self.cfg_of(&id) {
                Some(cfg) => {
                    let data_dir = self.data_dir.clone();
                    let sid = id.clone();
                    match tokio::task::spawn_blocking(move || crate::updates::check_all(&data_dir, &cfg)).await {
                        Ok(v) => {
                            let srv = if v["server"]["update_available"].as_bool() == Some(true) { "server-update" } else { "server-ok" };
                            let addons = v["addons"]["updates"].as_array().map(|a| a.len()).unwrap_or(0);
                            audit(&self.data_dir, &sid, &format!("update check: {srv} addons={addons}"));
                            let _ = crate::updates::save_cache(&self.data_dir, &sid, &v);
                            Response::ok(v)
                        }
                        Err(e) => Response::err(format!("检测失败：{e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::UpdateApply { id } => match self.find(&id) {
                Some(h) => {
                    if h.is_running() {
                        return Response::err("请先停止服务再更新服务端 jar（替换文件需要没有进程占用）");
                    }
                    let cfg = h.shared.lock().unwrap().cfg.clone();
                    let data_dir = self.data_dir.clone();
                    let sid = id.clone();
                    match tokio::task::spawn_blocking(move || crate::updates::apply_server_update(&data_dir, &cfg)).await {
                        Ok(Ok(v)) => {
                            audit(
                                &self.data_dir,
                                &sid,
                                &format!("server update applied: {} -> {} (backup {})", v["old_label"], v["new_label"], v["backup"]),
                            );
                            // 更新后刷新缓存，避免界面还显示旧的「可更新」
                            let _ = tokio::task::spawn_blocking({
                                let data_dir = self.data_dir.clone();
                                let sid = sid.clone();
                                move || {
                                    if let Some(cfg) = vinenode_core::load_services(&data_dir).into_iter().filter_map(|x| x.ok()).find(|c| c.id == sid) {
                                        let v = crate::updates::check_all(&data_dir, &cfg);
                                        let _ = crate::updates::save_cache(&data_dir, &sid, &v);
                                    }
                                }
                            })
                            .await;
                            Response::ok(v)
                        }
                        Ok(Err(e)) => Response::err(e),
                        Err(e) => Response::err(format!("更新失败：{e}")),
                    }
                }
                None => Response::err(format!("unknown service '{id}'")),
            },
            Request::SetGlobalSettings { patch } => match crate::settings::apply_patch(&self.data_dir, &patch) {
                Ok(s) => {
                    audit(
                        &self.data_dir,
                        "system",
                        &format!(
                            "global settings updated: recheck={} {}d cloud={} update_hours={}",
                            s.backup_recheck_enabled, s.backup_recheck_days, s.cloud_enabled, s.update_check_hours
                        ),
                    );
                    Response::ok(crate::settings::config_json(&self.data_dir))
                }
                Err(e) => Response::err(e),
            },
            Request::CloudTest { patch } => {
                let data_dir = self.data_dir.clone();
                let p = patch.unwrap_or(serde_json::Value::Null);
                match tokio::task::spawn_blocking(move || crate::settings::test_cloud(&data_dir, &p)).await {
                    Ok(Ok(msg)) => Response::ok(json!({"message": msg})),
                    Ok(Err(e)) => Response::err(e),
                    Err(e) => Response::err(format!("测试失败：{e}")),
                }
            }
            Request::Shutdown => {
                let list: Vec<ServiceHandle> = self.services.lock().unwrap().clone();
                let mut waits = Vec::new();
                for s in &list {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    if s.tx.send(Ctrl::Shutdown(tx)).await.is_ok() {
                        waits.push(rx);
                    }
                }
                // Give every service the chance to save and exit on its own (stop command + stop_timeout).
                let longest = list
                    .iter()
                    .map(|s| s.shared.lock().unwrap().cfg.control.stop_timeout_secs)
                    .max()
                    .unwrap_or(0) as u64;
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(longest + 20);
                for rx in waits {
                    let _ = tokio::time::timeout_at(deadline, rx).await;
                }
                let stopped: Vec<String> = self
                    .services
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|s| {
                        let st = s.shared.lock().unwrap();
                        format!("{}={}", st.cfg.id, st.status)
                    })
                    .collect();
                audit(&self.data_dir, "daemon", "shutdown");
                tokio::spawn(async {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    std::process::exit(0);
                });
                Response::ok(json!({"shutdown": true, "at": Local::now().to_rfc3339(), "services": stopped}))
            }
        }
    }
}