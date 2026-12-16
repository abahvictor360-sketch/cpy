mod clip;
mod discovery;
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = match std::env::var("CPY_DATA_DIR") {
                Ok(d) => PathBuf::from(d),
                Err(_) => app.path().app_data_dir()?,
            };
            std::fs::create_dir_all(&data_dir)?;
            let identity = store::load_or_create_identity(&data_dir)?;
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
            clip::spawn_watcher(state, clip_rx);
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
            set_relay_url
        ])
        .run(tauri::generate_context!())
        .expect("error while running cpy");
}
