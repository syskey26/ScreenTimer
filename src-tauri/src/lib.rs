mod core;
mod crypto;
mod history;
mod input;
mod model;
mod network;
mod storage;
mod windows;

use crate::core::Core;
use crate::model::{now_millis, DailyStats, SettingsInput, UiState};
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent};
#[cfg(target_os = "macos")]
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_autostart::ManagerExt;

#[tauri::command]
fn get_state(core: State<'_, Arc<Core>>) -> UiState {
    core.ui_state(now_millis())
}

#[tauri::command]
fn get_history(core: State<'_, Arc<Core>>, days: u32) -> Vec<DailyStats> {
    core.get_history(days)
}

#[tauri::command]
fn update_settings(
    app: AppHandle,
    core: State<'_, Arc<Core>>,
    settings: SettingsInput,
) -> Result<UiState, String> {
    settings.validate()?;
    let old_auto_start = core.ui_state(now_millis()).settings.auto_start;
    if old_auto_start != settings.auto_start {
        if settings.auto_start {
            app.autolaunch()
                .enable()
                .map_err(|error| format!("无法启用开机自启：{error}"))?;
        } else {
            app.autolaunch()
                .disable()
                .map_err(|error| format!("无法关闭开机自启：{error}"))?;
        }
    }
    core.update_settings(settings)
}

#[tauri::command]
fn close_reminder(core: State<'_, Arc<Core>>, id: String) -> Result<(), String> {
    core.close_reminder(&id)
}

#[tauri::command]
fn quit_app(app: AppHandle, core: State<'_, Arc<Core>>) {
    core.shutdown();
    app.exit(0);
}

#[tauri::command]
fn show_main_window(app: AppHandle) {
    windows::show_main_window(&app);
}

fn configure_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "显示 ScreenTimer", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "彻底退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    if let Some(tray) = app.tray_by_id("main-tray") {
        tray.set_menu(Some(menu))?;
        tray.on_menu_event(|app, event| match event.id.as_ref() {
            "show" => windows::show_main_window(app),
            "quit" => {
                if let Some(core) = app.try_state::<Arc<Core>>() {
                    core.shutdown();
                }
                app.exit(0);
            }
            _ => {}
        });
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let autostart = tauri_plugin_autostart::Builder::new().args(["--hidden"]);
    #[cfg(target_os = "macos")]
    let autostart = autostart.macos_launcher(MacosLauncher::LaunchAgent);

    tauri::Builder::default()
        .plugin(autostart.build())
        .invoke_handler(tauri::generate_handler![
            get_state,
            get_history,
            update_settings,
            close_reminder,
            quit_app,
            show_main_window
        ])
        .setup(|app| {
            let data_directory = app.path().app_data_dir()?;
            let core = Core::new(&data_directory).map_err(std::io::Error::other)?;
            if core.ui_state(now_millis()).settings.auto_start {
                if let Err(error) = app.autolaunch().enable() {
                    eprintln!("ScreenTimer: 恢复开机自启失败：{error}");
                }
            }
            app.manage(Arc::clone(&core));
            core.start(app.handle().clone())
                .map_err(std::io::Error::other)?;
            configure_tray(app.handle())?;

            if std::env::args().any(|argument| argument == "--hidden") {
                if let Some(window) = app.get_webview_window("main") {
                    window.hide()?;
                }
            }
            if let Some(window) = app.get_webview_window("main") {
                let close_target = window.clone();
                window.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = close_target.hide();
                    }
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building ScreenTimer")
        .run(|app, event| {
            if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit) {
                if let Some(core) = app.try_state::<Arc<Core>>() {
                    core.shutdown();
                }
            }
        });
}
