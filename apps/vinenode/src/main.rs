#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use vinenode_daemon::ipc;
use vinenode_daemon::protocol::{Request, Response};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Start `vined.exe daemon` from the same folder as the GUI if it isn't running yet.
fn spawn_daemon() -> bool {
    let Some(exe) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("vined.exe"))) else {
        return false;
    };
    if !exe.is_file() {
        return false;
    }
    std::process::Command::new(&exe)
        .arg("daemon")
        .current_dir(exe.parent().unwrap_or_else(|| std::path::Path::new(".")))
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// Bring the daemon up (at most once every few seconds) and wait until the pipe answers.
fn ensure_daemon_blocking() -> bool {
    static LAST_TRY: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let prev = LAST_TRY.load(Ordering::Relaxed);
    if now.saturating_sub(prev) < 8 {
        std::thread::sleep(Duration::from_millis(600));
        return true;
    }
    LAST_TRY.store(now, Ordering::Relaxed);
    if !spawn_daemon() {
        return false;
    }
    for _ in 0..14 {
        std::thread::sleep(Duration::from_millis(300));
        if tauri::async_runtime::block_on(ipc::call(&Request::Status)).is_ok() {
            return true;
        }
    }
    false
}

/// Single entry point for the UI: forwards a protocol request to `vined` over the local named pipe.
#[tauri::command]
async fn vn(req: Request) -> Response {
    match ipc::call(&req).await {
        Ok(r) => r,
        Err(e) => {
            // Transport failure: the daemon may not be running yet (e.g. launched manually before the logon task).
            if tauri::async_runtime::spawn_blocking(ensure_daemon_blocking).await.unwrap_or(false) {
                if let Ok(r) = ipc::call(&req).await {
                    return r;
                }
            }
            Response::err(e)
        }
    }
}

/// Probe whether something is listening on 127.0.0.1:<port>.
/// Used by the UI to warn before starting a service whose port is already taken
/// (e.g. by an instance started outside VineNode), and to flag stopped services
/// whose port still has a listener.
#[tauri::command]
async fn port_busy(port: u16) -> bool {
    tauri::async_runtime::spawn_blocking(move || {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(350)).is_ok()
    })
    .await
    .unwrap_or(false)
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// WebView2 profile lives in `data\webview` next to the exe, not in %LOCALAPPDATA%.
fn portable_webview_profile() -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("data").join("webview");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![vn, port_busy])
        .setup(|app| {
            // If the daemon isn't already running, start it alongside the console.
            tauri::async_runtime::spawn(async move {
                if ipc::call(&Request::Status).await.is_err() {
                    let _ = tauri::async_runtime::spawn_blocking(ensure_daemon_blocking).await;
                }
            });

            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("VineNode")
                .inner_size(1180.0, 760.0)
                .min_inner_size(920.0, 600.0)
                .data_directory(portable_webview_profile())
                .build()?;

            let show_i = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "退出控制台（服务继续运行）", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_i, &quit_i])?;
            TrayIconBuilder::with_id("vinenode-tray")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("VineNode")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => show_main(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let tauri::tray::TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        button_state: tauri::tray::MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window only hides it; services keep running under vined.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running VineNode");
}