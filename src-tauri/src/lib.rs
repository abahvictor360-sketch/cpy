mod clip;
mod discovery;
mod net;
mod state;
mod store;

use serde::Serialize;
use state::{AppState, HistoryItem};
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
}

#[tauri::command]
fn get_state(state: St) -> UiState {
    let discovered = state.discovered();
    let peers = state.peers();
    let code = state.pairing_code();
    UiState {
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
    let text = state.history_text(&id).ok_or("Item no longer in history")?;
    state.write_clipboard(text);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = match std::env::var("CPY_DATA_DIR") {
                Ok(d) => PathBuf::from(d),
                Err(_) => app.path().app_data_dir()?,
            };
            std::fs::create_dir_all(&data_dir)?;
            let identity = store::load_or_create_identity(&data_dir)?;
            let (clip_tx, clip_rx) = std::sync::mpsc::channel();
            let state = Arc::new(AppState::new(data_dir, identity, app.handle().clone(), clip_tx));
            app.manage(state.clone());

            let port = tauri::async_runtime::block_on(net::run_server(state.clone()))?;
            state.port.store(port, Ordering::Relaxed);
            let mdns = discovery::start(state.clone(), port)?;
            app.manage(mdns);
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
            copy_history
        ])
        .run(tauri::generate_context!())
        .expect("error while running cpy");
}
