#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use vinenode_daemon::ipc;
use vinenode_daemon::protocol::{Request, Response};

/// Single entry point for the UI: forwards a protocol request to `vined` over the local named pipe.
#[tauri::command]
async fn vn(req: Request) -> Response {
    match ipc::call(&req).await {
        Ok(r) => r,
        Err(e) => Response::err(e),
    }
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
        .invoke_handler(tauri::generate_handler![vn])
        .setup(|app| {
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