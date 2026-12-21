//! Daemon state: owns one supervisor handle per configured service and
//! translates protocol requests into supervisor commands.

use crate::protocol::{Request, Response};
use crate::supervisor::{audit, spawn_service, Ctrl, ServiceHandle, ServiceStatus};
use chrono::Local;
use serde_json::json;
use std::path::{Path, PathBuf};
use vinenode_core::load_services;

pub struct Daemon {
    pub data_dir: PathBuf,
    pub services: Vec<ServiceHandle>,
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
        Self { data_dir: data_dir.to_path_buf(), services }
    }

    pub fn statuses(&self) -> Vec<ServiceStatus> {
        self.services.iter().map(|s| s.snapshot()).collect()
    }

    fn find(&self, id: &str) -> Option<&ServiceHandle> {
        self.services.iter().find(|s| s.shared.lock().unwrap().cfg.id == id)
    }

    async fn ctrl(&self, id: &str, make: impl FnOnce(tokio::sync::oneshot::Sender<Result<(), String>>) -> Ctrl) -> Result<(), String> {
        let h = self.find(id).ok_or_else(|| format!("unknown service '{id}'"))?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        h.tx.send(make(tx)).await.map_err(|_| "supervisor task is gone".to_string())?;
        rx.await.map_err(|_| "supervisor dropped the request".to_string())?
    }

    pub async fn handle(&self, req: Request) -> Response {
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
            Request::Shutdown => {
                for s in &self.services {
                    let _ = s.tx.send(Ctrl::Shutdown).await;
                }
                // let supervisors kill children before the process exits
                tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                tokio::spawn(async {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    std::process::exit(0);
                });
                Response::ok(json!({"shutdown": true, "at": Local::now().to_rfc3339()}))
            }
        }
    }
}