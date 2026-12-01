use tauri::{AppHandle, Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder};

const REMINDER_WIDTH: f64 = 380.0;
const REMINDER_HEIGHT: f64 = 560.0;
const REMINDER_MARGIN: f64 = 20.0;

pub fn sync_reminder_window(app: &AppHandle, should_show: bool) {
    let existing = app.get_webview_window("reminder");
    match (should_show, existing) {
        (true, None) => {
            if let Err(error) = create_reminder_window(app) {
                eprintln!("ScreenTimer: 无法创建提醒窗口：{error}");
            }
        }
        (false, Some(window)) => {
            if let Err(error) = window.close() {
                eprintln!("ScreenTimer: 无法关闭提醒窗口：{error}");
            }
        }
        _ => {}
    }
}

fn create_reminder_window(app: &AppHandle) -> tauri::Result<()> {
    let window = WebviewWindowBuilder::new(
        app,
        "reminder",
        WebviewUrl::App("index.html?window=reminder".into()),
    )
    .title("ScreenTimer · 休息一下")
    .inner_size(REMINDER_WIDTH, REMINDER_HEIGHT)
    .resizable(false)
    .maximizable(false)
    .minimizable(false)
    .decorations(false)
    .transparent(true)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    .focusable(false)
    .visible(true)
    .build()?;

    if let Some(monitor) = app.primary_monitor()? {
        let scale = monitor.scale_factor();
        let position = monitor.position();
        let size = monitor.size();
        let x =
            position.x + size.width as i32 - ((REMINDER_WIDTH + REMINDER_MARGIN) * scale) as i32;
        let y = position.y + (REMINDER_MARGIN * scale) as i32;
        window.set_position(PhysicalPosition::new(x, y))?;
    }
    Ok(())
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
