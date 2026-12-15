//! SnLauncher's windows and tray. The main window is created on demand and destroyed when
//! closed to the tray, so a hidden SnLauncher holds no webview; the guardian's popup is a small
//! always-on-top window of its own.

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_notification::NotificationExt;

pub const MAIN: &str = "main";
pub const GUARD: &str = "guard";

/// Shows the main window, creating it from the configuration when it does not exist.
pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let Some(conf) = app.config().app.windows.iter().find(|w| w.label == MAIN) else {
        return;
    };
    match WebviewWindowBuilder::from_config(app, conf).and_then(|b| b.build()) {
        Ok(w) => {
            // Shown explicitly: a window built during startup has come up hidden once.
            let _ = w.show();
            let _ = w.set_focus();
        }
        Err(e) => eprintln!("main window not created: {e}"),
    }
}

/// Opens (or brings back) the guardian's popup.
pub fn open_guard(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(GUARD) {
        let _ = w.emit("guard-alert", ());
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, GUARD, WebviewUrl::App("index.html#guard".into()))
        .title("SnLauncher - Memoria")
        .inner_size(460.0, 300.0)
        .decorations(false)
        .shadow(true)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .always_on_top(true)
        .skip_taskbar(false)
        .center()
        .focused(true)
        .build();
    match built {
        // Its X (or Alt+F4) closes it without an answer: the alert must not stay pending, or
        // no other popup could ever show.
        Ok(w) => {
            let handle = app.clone();
            w.on_window_event(move |e| {
                if let tauri::WindowEvent::CloseRequested { .. } = e {
                    guard_closed(&handle);
                }
            });
        }
        Err(e) => {
            eprintln!("guard popup not created: {e}");
            guard_closed(app);
        }
    }
}

fn guard_closed(app: &AppHandle) {
    if let Some(svc) = app.try_state::<std::sync::Arc<crate::service::Service>>() {
        svc.guard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed(std::time::Instant::now());
    }
}

/// Closes the popup after an answer (not a close request, so the answer stands).
pub fn close_guard(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(GUARD) {
        let _ = w.destroy();
    }
}

/// A Windows notification; best effort.
pub fn notify(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

/// The tray icon: click to open, menu to open or quit.
pub fn tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Abrir SnLauncher", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Salir", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut b = TrayIconBuilder::with_id("main")
        .tooltip("SnLauncher")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
            "open" => show_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.build(app)?;
    Ok(())
}

use tauri::Emitter;
