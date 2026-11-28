use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

const TRAY_ID: &str = "vrccm";
const WINDOW: &str = "main";

/// Add a tray icon so the app can keep watching logs with no window at all.
/// The window is created on demand and destroyed on close, so an idle VRCCM
/// costs only the Rust process rather than a resident webview.
pub fn init(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open VRCCM", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("VRCCM")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => {
                let _ = show(app);
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = show(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Show the main window, building it if it does not exist. Rebuilding is what
/// keeps the idle footprint small: closing destroys the webview entirely.
pub fn show(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(WINDOW) {
        // A window that exists but will not focus is a real problem, but not
        // worth failing the whole action over.
        if let Err(error) = window.show() {
            log::warn!("could not show the window: {error}");
        }
        if let Err(error) = window.unminimize() {
            log::warn!("could not unminimize the window: {error}");
        }
        if let Err(error) = window.set_focus() {
            log::warn!("could not focus the window: {error}");
        }
        return Ok(());
    }
    build(app)?;
    Ok(())
}

/// Create the main window. Called on launch and again whenever the tray asks
/// for a window after the previous one was closed.
pub fn build(app: &AppHandle) -> tauri::Result<()> {
    WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::default())
        .title("VRCCM")
        .inner_size(1280.0, 720.0)
        .min_inner_size(960.0, 640.0)
        .resizable(true)
        .build()?;
    Ok(())
}

/// Put the current world in the tray tooltip, so the background process tells
/// you where you are without the window being open.
pub fn follow_presence(app: &AppHandle) {
    use tauri::Listener;

    let handle = app.clone();
    app.listen("presence", move |event| {
        let label = match serde_json::from_str::<serde_json::Value>(event.payload()) {
            Ok(value) if !value.is_null() => {
                let name = value
                    .get("worldName")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let id = value
                    .get("worldId")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let shown = if name.is_empty() { id } else { name };
                format!("VRCCM — in {shown}")
            }
            _ => "VRCCM — not in VRChat".to_string(),
        };
        if let Some(tray) = handle.tray_by_id(TRAY_ID) {
            if let Err(error) = tray.set_tooltip(Some(&label)) {
                log::warn!("could not set the tray tooltip: {error}");
            }
        }
    });
}
