//! Shared app state, used by the network server, clipboard watcher and UI commands.

use crate::store::{self, Identity, Peer};
use serde::Serialize;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

const HISTORY_LIMIT: usize = 50;
const PREVIEW_LIMIT: usize = 2000;
pub const PAIRING_TTL: Duration = Duration::from_secs(120);

#[derive(Clone, Serialize)]
pub struct Discovered {
    pub id: String,
    pub name: String,
    pub addrs: Vec<IpAddr>,
    pub port: u16,
    #[serde(skip)]
    pub fullname: String,
}

#[derive(Clone, Serialize)]
pub struct HistoryItem {
    pub id: String,
    pub direction: String,
    pub device: String,
    pub text: String,
    pub truncated: bool,
    pub ts: u64,
}

impl HistoryItem {
    pub fn new(id: String, direction: &str, device: &str, text: &str, ts: u64) -> Self {
        let truncated = text.chars().count() > PREVIEW_LIMIT;
        let text = if truncated { text.chars().take(PREVIEW_LIMIT).collect() } else { text.to_string() };
        Self { id, direction: direction.into(), device: device.into(), text, truncated, ts }
    }
}

pub struct PairingCode {
    pub code: String,
    pub expires: Instant,
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub identity: Identity,
    pub app: AppHandle,
    pub port: AtomicU16,
    peers: Mutex<Vec<Peer>>,
    discovered: Mutex<HashMap<String, Discovered>>,
    pairing: Mutex<Option<PairingCode>>,
    pair_result: Mutex<Option<String>>,
    history: Mutex<Vec<HistoryItem>>,
    /// Full text of history items, for "copy again".
    history_full: Mutex<HashMap<String, String>>,
    paused: AtomicBool,
    clip_tx: Sender<String>,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn new_id() -> String {
    hex::encode(rand::random::<[u8; 8]>())
}

impl AppState {
    pub fn new(data_dir: PathBuf, identity: Identity, app: AppHandle, clip_tx: Sender<String>) -> Self {
        let peers = store::load_peers(&data_dir);
        Self {
            data_dir,
            identity,
            app,
            port: AtomicU16::new(0),
            peers: Mutex::new(peers),
            discovered: Mutex::new(HashMap::new()),
            pairing: Mutex::new(None),
            pair_result: Mutex::new(None),
            history: Mutex::new(Vec::new()),
            history_full: Mutex::new(HashMap::new()),
            paused: AtomicBool::new(false),
            clip_tx,
        }
    }

    /// Tell the UI to refresh.
    pub fn notify(&self) {
        let _ = self.app.emit("state-changed", ());
    }

    // ----- peers -----

    pub fn peers(&self) -> Vec<Peer> {
        self.peers.lock().unwrap().clone()
    }

    pub fn find_peer(&self, id: &str) -> Option<Peer> {
        self.peers.lock().unwrap().iter().find(|p| p.id == id).cloned()
    }

    pub fn add_peer(&self, peer: Peer) {
        {
            let mut peers = self.peers.lock().unwrap();
            peers.retain(|p| p.id != peer.id);
            peers.push(peer);
            store::save_peers(&self.data_dir, &peers);
        }
        self.notify();
    }

    pub fn remove_peer(&self, id: &str) {
        {
            let mut peers = self.peers.lock().unwrap();
            peers.retain(|p| p.id != id);
            store::save_peers(&self.data_dir, &peers);
        }
        self.notify();
    }

    /// Addresses to try for a peer: live mDNS result first, then last known.
    pub fn peer_addrs(&self, peer: &Peer) -> Vec<SocketAddr> {
        let mut out = self.discovered_addrs(&peer.id);
        out.extend(peer.last_addrs.iter().filter_map(|a| a.parse::<SocketAddr>().ok()));
        out
    }

    // ----- discovery -----

    pub fn discovered_addrs(&self, id: &str) -> Vec<SocketAddr> {
        self.discovered
            .lock()
            .unwrap()
            .get(id)
            .map(|d| usable_addrs(&d.addrs, d.port))
            .unwrap_or_default()
    }

    pub fn discovered(&self) -> Vec<Discovered> {
        self.discovered.lock().unwrap().values().cloned().collect()
    }

    pub fn upsert_discovered(&self, d: Discovered) {
        // Keep the stored peer's last-known address current.
        {
            let mut peers = self.peers.lock().unwrap();
            if let Some(p) = peers.iter_mut().find(|p| p.id == d.id) {
                let addrs: Vec<String> = usable_addrs(&d.addrs, d.port).iter().map(|a| a.to_string()).collect();
                if p.last_addrs != addrs || p.name != d.name {
                    p.last_addrs = addrs;
                    p.name = d.name.clone();
                    store::save_peers(&self.data_dir, &peers);
                }
            }
        }
        self.discovered.lock().unwrap().insert(d.id.clone(), d);
        self.notify();
    }

    pub fn remove_discovered_by_fullname(&self, fullname: &str) {
        self.discovered.lock().unwrap().retain(|_, d| d.fullname != fullname);
        self.notify();
    }

    // ----- pairing -----

    pub fn start_pairing(&self) -> String {
        let code = format!("{:06}", rand::random::<u32>() % 1_000_000);
        *self.pairing.lock().unwrap() = Some(PairingCode { code: code.clone(), expires: Instant::now() + PAIRING_TTL });
        *self.pair_result.lock().unwrap() = None;
        self.notify();
        code
    }

    pub fn cancel_pairing(&self) {
        *self.pairing.lock().unwrap() = None;
        self.notify();
    }

    /// Active code, if any and not expired. Seconds left.
    pub fn pairing_code(&self) -> Option<(String, u64)> {
        let mut p = self.pairing.lock().unwrap();
        match p.as_ref() {
            Some(c) if c.expires > Instant::now() => {
                Some((c.code.clone(), (c.expires - Instant::now()).as_secs()))
            }
            Some(_) => {
                *p = None;
                None
            }
            None => None,
        }
    }

    pub fn take_pairing_code(&self) -> Option<String> {
        let mut p = self.pairing.lock().unwrap();
        match p.take() {
            Some(c) if c.expires > Instant::now() => Some(c.code),
            _ => None,
        }
    }

    pub fn set_pair_result(&self, msg: Option<String>) {
        *self.pair_result.lock().unwrap() = msg;
        self.notify();
    }

    pub fn pair_result(&self) -> Option<String> {
        self.pair_result.lock().unwrap().clone()
    }

    // ----- clipboard + history -----

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, v: bool) {
        self.paused.store(v, Ordering::Relaxed);
        self.notify();
    }

    /// Put text on the local clipboard without sending it back out.
    pub fn write_clipboard(&self, text: String) {
        let _ = self.clip_tx.send(text);
    }

    /// Add to history. `full` is kept when the preview was cut short.
    pub fn push_history(&self, item: HistoryItem, full: &str) {
        {
            let mut h = self.history.lock().unwrap();
            let mut full_map = self.history_full.lock().unwrap();
            if item.truncated {
                full_map.insert(item.id.clone(), full.to_string());
            }
            h.insert(0, item);
            while h.len() > HISTORY_LIMIT {
                if let Some(old) = h.pop() {
                    full_map.remove(&old.id);
                }
            }
        }
        self.notify();
    }

    pub fn history(&self) -> Vec<HistoryItem> {
        self.history.lock().unwrap().clone()
    }

    pub fn history_text(&self, id: &str) -> Option<String> {
        if let Some(t) = self.history_full.lock().unwrap().get(id) {
            return Some(t.clone());
        }
        self.history.lock().unwrap().iter().find(|h| h.id == id).map(|h| h.text.clone())
    }
}

/// Skip IPv6 link-local: it needs a scope id that mDNS results don't carry.
fn usable_addrs(ips: &[IpAddr], port: u16) -> Vec<SocketAddr> {
    ips.iter()
        .filter(|ip| match ip {
            IpAddr::V4(v4) => !v4.is_unspecified(),
            IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) != 0xfe80 && !v6.is_unspecified(),
        })
        .map(|ip| SocketAddr::new(*ip, port))
        .collect()
}
