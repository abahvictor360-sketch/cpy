//! Desktop shell: tray icon, keep running when the window is closed, open at login.

use crate::state::AppState;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WindowEvent};
use tauri_plugin_autostart::ManagerExt;

/// Started by "open at login": stay in the tray instead of showing the window.
pub const HIDDEN_ARG: &str = "--hidden";

pub fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

pub fn setup(app: &AppHandle, state: Arc<AppState>) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open cpy", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, "pause", pause_label(&state), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit cpy", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &pause, &sep, &quit])?;

    let pause_item = pause.clone();
    let st = state.clone();
    TrayIconBuilder::with_id("cpy")
        .icon(app.default_window_icon().cloned().expect("app icon"))
        .tooltip("cpy")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, ev| match ev.id.as_ref() {
            "open" => show_window(app),
            "pause" => {
                st.set_paused(!st.is_paused());
                let _ = pause_item.set_text(pause_label(&st));
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;

    // Keep the menu label right when sync is paused from the window.
    let st = state.clone();
    let pause_item = pause.clone();
    std::thread::spawn(move || {
        let mut last = st.is_paused();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(700));
            let now = st.is_paused();
            if now != last {
                last = now;
                let _ = pause_item.set_text(pause_label(&st));
            }
        }
    });

    // Closing the window keeps cpy syncing in the tray.
    if let Some(w) = app.get_webview_window("main") {
        let w2 = w.clone();
        w.on_window_event(move |ev| {
            if let WindowEvent::CloseRequested { api, .. } = ev {
                api.prevent_close();
                let _ = w2.hide();
            }
        });
        if std::env::args().any(|a| a == HIDDEN_ARG) {
            let _ = w.hide();
        }
    }
    Ok(())
}

fn pause_label(state: &AppState) -> &'static str {
    if state.is_paused() {
        "Resume sync"
    } else {
        "Pause sync"
    }
}

pub fn autostart_enabled(app: &AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

pub fn set_autostart(app: &AppHandle, on: bool) -> Result<(), String> {
    let al = app.autolaunch();
    if on { al.enable() } else { al.disable() }.map_err(|e| e.to_string())
}
