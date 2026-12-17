#[cfg(desktop)]
mod clip;
#[cfg(desktop)]
mod desktop;
mod discovery;
#[cfg(mobile)]
mod mobile;
mod net;
mod relay;
mod state;
mod store;
mod transfer;

use serde::Serialize;
use state::{AppState, ClipWrite, Content, HistoryItem};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{Manager, State};

type St<'a> = State<'a, Arc<AppState>>;

#[derive(Serialize)]
struct UiPeer {
    id: String,
    name: String,
    online: bool,
}

#[derive(Serialize)]
struct UiState {
    name: String,
    id: String,
    port: u16,
    paused: bool,
    pairing_code: Option<String>,
    pairing_seconds: Option<u64>,
    pair_result: Option<String>,
    peers: Vec<UiPeer>,
    nearby: Vec<UiPeer>,
    history: Vec<HistoryItem>,
    received_dir: String,
    received_dir_is_default: bool,
    relay_url: String,
    /// "off" | "connecting" | "connected" | "unreachable"
    relay_status: String,
    /// "desktop" | "android" | "ios"
    platform: &'static str,
    /// Desktop: open at login.
    autostart: bool,
}

#[tauri::command]
fn get_state(state: St) -> UiState {
    let discovered = state.discovered();
    let peers = state.peers();
    let code = state.pairing_code();
    UiState {
        received_dir: state.received_dir().display().to_string(),
        relay_url: store::load_settings(&state.data_dir).relay_url.unwrap_or_default(),
        relay_status: state.relay_status(),
        #[cfg(desktop)]
        autostart: desktop::autostart_enabled(&state.app),
        #[cfg(mobile)]
        autostart: false,
        platform: if cfg!(target_os = "android") {
            "android"
        } else if cfg!(target_os = "ios") {
            "ios"
        } else {
            "desktop"
        },
        received_dir_is_default: state.is_default_received_dir(),
        name: state.identity.name.clone(),
        id: state.identity.public_key.clone(),
        port: state.port.load(Ordering::Relaxed),
        paused: state.is_paused(),
        pairing_code: code.as_ref().map(|c| c.0.clone()),
        pairing_seconds: code.map(|c| c.1),
        pair_result: state.pair_result(),
        peers: peers
            .iter()
            .map(|p| UiPeer { id: p.id.clone(), name: p.name.clone(), online: discovered.iter().any(|d| d.id == p.id) })
            .collect(),
        nearby: discovered
            .iter()
            .filter(|d| !peers.iter().any(|p| p.id == d.id))
            .map(|d| UiPeer { id: d.id.clone(), name: d.name.clone(), online: true })
            .collect(),
        history: state.history(),
    }
}

#[tauri::command]
fn start_pairing(state: St) -> String {
    state.start_pairing()
}

#[tauri::command]
fn cancel_pairing(state: St) {
    state.cancel_pairing();
}

#[tauri::command]
async fn pair_with(state: St<'_>, id: String, code: String) -> Result<String, String> {
    let code: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if code.len() != 6 {
        return Err("Enter the 6-digit code shown on the other device".into());
    }
    let st = state.inner().clone();
    let addrs = st.discovered_addrs(&id);
    if addrs.is_empty() {
        return Err("That device is no longer visible on the network".into());
    }
    net::pair(st, &addrs, &id, &code).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn remove_peer(state: St, id: String) {
    state.remove_peer(&id);
}

#[tauri::command]
fn set_paused(state: St, paused: bool) {
    state.set_paused(paused);
}

#[tauri::command]
fn copy_history(state: St, id: String) -> Result<(), String> {
    let w = match state.history_content(&id).ok_or("Item no longer in history")? {
        Content::Text(t) => ClipWrite::Text(t),
        Content::Image(p) if p.exists() => ClipWrite::Image(p),
        Content::Files(ps) if ps.iter().all(|p| p.exists()) => ClipWrite::Files(ps),
        _ => return Err("The file is no longer on this device".into()),
    };
    state.write_clipboard(w);
    Ok(())
}

/// Save received files in this folder. An empty path restores the default.
#[tauri::command]
fn set_received_dir(state: St, path: String) -> Result<(), String> {
    if path.is_empty() {
        state.set_received_dir(None);
        return Ok(());
    }
    let dir = PathBuf::from(path);
    if !dir.is_dir() {
        return Err("That folder does not exist".into());
    }
    // Make sure we can write there before accepting it.
    let probe = dir.join(".cpy-write-test");
    std::fs::write(&probe, b"").map_err(|_| "cpy cannot save files in that folder".to_string())?;
    let _ = std::fs::remove_file(probe);
    state.set_received_dir(Some(dir));
    Ok(())
}

/// Use this relay server (empty = none). Accepts wss://host, https://host or a bare host.
#[tauri::command]
fn set_relay_url(state: St, url: String) -> Result<(), String> {
    let url = url.trim().to_string();
    if !url.is_empty() {
        let ok = ["wss://", "ws://", "https://", "http://"].iter().any(|p| url.starts_with(p))
            || !url.contains("://");
        if !ok || url.contains(char::is_whitespace) {
            return Err("Enter an address like wss://relay.example.com".into());
        }
    }
    let mut settings = store::load_settings(&state.data_dir);
    settings.relay_url = if url.is_empty() { None } else { Some(url.clone()) };
    store::save_settings(&state.data_dir, &settings);
    relay::set_url(&state, url);
    state.notify();
    Ok(())
}

/// Open the folder where received files are saved.
#[tauri::command]
fn open_received_dir(state: St) -> Result<(), String> {
    let dir = state.received_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(&dir).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&dir).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(&dir).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// Send an item held back for being over 100 MB, or retry a failed one.
#[tauri::command]
fn send_now(state: St, id: String) -> Result<(), String> {
    transfer::send_now(&state, &id)
}

/// Send files dropped on the window to every paired device.
#[tauri::command]
fn send_paths(state: St, paths: Vec<String>) -> Result<(), String> {
    transfer::send_paths(&state, paths.into_iter().map(PathBuf::from).collect())
}

/// Open the folder holding a history item's files, with the first one selected.
#[tauri::command]
fn reveal(state: St, id: String) -> Result<(), String> {
    let path = match state.history_content(&id) {
        Some(Content::Image(p)) => p,
        Some(Content::Files(ps)) if !ps.is_empty() => ps[0].clone(),
        _ => return Err("Nothing to show for this item".into()),
    };
    if !path.exists() {
        return Err("The file is no longer on this device".into());
    }
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg("-R").arg(&path).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(&path)).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// Desktop: open at login (in the tray).
#[tauri::command]
fn set_autostart(state: St, on: bool) -> Result<(), String> {
    #[cfg(desktop)]
    {
        desktop::set_autostart(&state.app, on)?;
        state.notify();
        return Ok(());
    }
    #[cfg(mobile)]
    {
        let _ = (state, on);
        Err("Not available on phones".into())
    }
}

#[tauri::command]
fn clear_history(state: St) {
    state.clear_history();
}

/// Phone: read the clipboard and send it if new (called when cpy comes to the front).
/// `tile`: opened from the quick tile, so report and step back to the previous app.
#[tauri::command]
async fn check_clipboard(state: St<'_>, force: bool, tile: bool) -> Result<String, String> {
    #[cfg(mobile)]
    {
        let st = state.inner().clone();
        let r = tauri::async_runtime::spawn_blocking(move || {
            let r = mobile::check_clipboard(&st, force || tile);
            if tile {
                let msg = match r.as_deref() {
                    Ok("sent") | Ok("same") => "Clipboard sent".to_string(),
                    Ok("no_peers") => "Pair a device first".to_string(),
                    Ok("paused") => "Sync is paused".to_string(),
                    Ok(_) => "Nothing to send".to_string(),
                    Err(e) => format!("Could not send: {e}"),
                };
                mobile::toast(&st, &msg);
                mobile::move_to_back(&st);
            }
            r
        })
        .await
        .map_err(|e| e.to_string())?;
        return r;
    }
    #[cfg(desktop)]
    {
        let _ = (state, force, tile);
        Ok("empty".into())
    }
}

/// Phone: send what another app shared to cpy, or hand back a scanned pairing QR.
#[tauri::command]
async fn take_shared(state: St<'_>) -> Result<serde_json::Value, String> {
    #[cfg(mobile)]
    {
        let st = state.inner().clone();
        let r = tauri::async_runtime::spawn_blocking(move || mobile::take_shared(&st))
            .await
            .map_err(|e| e.to_string())??;
        return serde_json::to_value(r).map_err(|e| e.to_string());
    }
    #[cfg(desktop)]
    {
        let _ = state;
        Ok(serde_json::json!({ "sent": 0 }))
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    // One cpy per computer: a second launch shows the running one. Test instances with
    // their own CPY_DATA_DIR are allowed to run side by side.
    #[cfg(desktop)]
    let builder = if std::env::var_os("CPY_DATA_DIR").is_none() {
        builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| desktop::show_window(app)))
    } else {
        builder
    };
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_autostart::init(
        tauri_plugin_autostart::MacosLauncher::LaunchAgent,
        Some(vec![desktop::HIDDEN_ARG]),
    ));
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init());
    let builder = builder.plugin(tauri_plugin_dialog::init());
    #[cfg(mobile)]
    let builder = builder.plugin(mobile::init()).plugin(tauri_plugin_barcode_scanner::init());
    builder
        .setup(|app| {
            let data_dir = match std::env::var("CPY_DATA_DIR") {
                Ok(d) => PathBuf::from(d),
                Err(_) => app.path().app_data_dir()?,
            };
            std::fs::create_dir_all(&data_dir)?;
            #[cfg(mobile)]
            if std::env::var_os("CPY_NAME").is_none() {
                if let Some(n) = mobile::device_name(app.handle()) {
                    std::env::set_var("CPY_NAME", n);
                }
            }
            let identity = store::load_or_create_identity(&data_dir)?;
            // Phones: received items land in the app cache first; the native side then
            // saves them to Pictures/cpy or Download/cpy.
            #[cfg(mobile)]
            let received_dir = app.path().app_cache_dir()?.join("received");
            #[cfg(desktop)]
            let received_dir = match std::env::var("CPY_RECEIVED_DIR") {
                Ok(d) => PathBuf::from(d),
                Err(_) => app
                    .path()
                    .download_dir()
                    .map(|d| d.join("cpy"))
                    .unwrap_or_else(|_| data_dir.join("received")),
            };
            let (clip_tx, clip_rx) = std::sync::mpsc::channel();
            let state =
                Arc::new(AppState::new(data_dir, received_dir, identity, app.handle().clone(), clip_tx));
            state.load_received_dir();
            state.load_history();
            app.manage(state.clone());

            let port = tauri::async_runtime::block_on(net::run_server(state.clone()))?;
            state.port.store(port, Ordering::Relaxed);
            let mdns = discovery::start(state.clone(), port)?;
            app.manage(mdns);
            let relay_url = std::env::var("CPY_RELAY")
                .ok()
                .or_else(|| store::load_settings(&state.data_dir).relay_url)
                .unwrap_or_default();
            relay::start(state.clone(), relay_url);
            #[cfg(desktop)]
            {
                desktop::setup(app.handle(), state.clone())?;
                clip::spawn_watcher(state, clip_rx);
            }
            #[cfg(mobile)]
            {
                mobile::start_events(state.clone());
                mobile::spawn_writer(state, clip_rx);
                mobile::start_service(app.handle());
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            start_pairing,
            cancel_pairing,
            pair_with,
            remove_peer,
            set_paused,
            copy_history,
            reveal,
            send_now,
            send_paths,
            set_received_dir,
            open_received_dir,
            set_relay_url,
            check_clipboard,
            take_shared,
            set_autostart,
            clear_history
        ])
        .run(tauri::generate_context!())
        .expect("error while running cpy");
}
