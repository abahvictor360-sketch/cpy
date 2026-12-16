//! Shared app state, used by the network server, clipboard watcher and UI commands.

use crate::store::{self, Identity, Peer};
use serde::{Deserialize, Serialize};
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

/// What a history entry holds, for "copy again" and "show in folder".
#[derive(Clone, Serialize, Deserialize)]
pub enum Content {
    Text(String),
    Image(PathBuf),
    Files(Vec<PathBuf>),
}

/// What to put on the local clipboard (without sending it back out).
pub enum ClipWrite {
    Text(String),
    Image(PathBuf),
    Files(Vec<PathBuf>),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct HistoryItem {
    pub id: String,
    pub direction: String,
    pub device: String,
    /// "text" | "image" | "files"
    pub kind: String,
    /// Text preview, or a label such as "2 files: a.mp4, b.png".
    pub text: String,
    pub truncated: bool,
    pub ts: u64,
    /// "done" | "transferring" | "failed" | "too_large"
    pub status: String,
    pub done: u64,
    pub total: u64,
    /// True when the item lives on disk and can be shown in a folder.
    pub on_disk: bool,
}

impl HistoryItem {
    pub fn new(id: String, direction: &str, device: &str, text: &str, ts: u64) -> Self {
        let truncated = text.chars().count() > PREVIEW_LIMIT;
        let text = if truncated { text.chars().take(PREVIEW_LIMIT).collect() } else { text.to_string() };
        Self {
            id,
            direction: direction.into(),
            device: device.into(),
            kind: "text".into(),
            text,
            truncated,
            ts,
            status: "done".into(),
            done: 0,
            total: 0,
            on_disk: false,
        }
    }

    pub fn transfer(id: String, direction: &str, device: &str, kind: &str, label: String, total: u64, ts: u64) -> Self {
        Self {
            id,
            direction: direction.into(),
            device: device.into(),
            kind: kind.into(),
            text: label,
            truncated: false,
            ts,
            status: "transferring".into(),
            done: 0,
            total,
            on_disk: false,
        }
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
    /// Full content of history items, for "copy again".
    history_full: Mutex<HashMap<String, Content>>,
    paused: AtomicBool,
    clip_tx: Sender<ClipWrite>,
    /// Where received images and files are saved (user setting, or the default).
    received_dir: Mutex<PathBuf>,
    default_received_dir: PathBuf,
    /// Relay client handle, set once at startup.
    pub relay: std::sync::OnceLock<crate::relay::Handle>,
    relay_status: Mutex<String>,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn new_id() -> String {
    hex::encode(rand::random::<[u8; 8]>())
}

impl AppState {
    pub fn new(
        data_dir: PathBuf,
        received_dir: PathBuf,
        identity: Identity,
        app: AppHandle,
        clip_tx: Sender<ClipWrite>,
    ) -> Self {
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
            received_dir: Mutex::new(received_dir.clone()),
            default_received_dir: received_dir,
            relay: std::sync::OnceLock::new(),
            relay_status: Mutex::new("off".into()),
        }
    }

    pub fn received_dir(&self) -> PathBuf {
        self.received_dir.lock().unwrap().clone()
    }

    pub fn is_default_received_dir(&self) -> bool {
        *self.received_dir.lock().unwrap() == self.default_received_dir
    }

    /// Change where received files go. None restores the default.
    pub fn set_received_dir(&self, dir: Option<PathBuf>) {
        let mut settings = store::load_settings(&self.data_dir);
        settings.received_dir = dir.clone();
        store::save_settings(&self.data_dir, &settings);
        *self.received_dir.lock().unwrap() = dir.unwrap_or_else(|| self.default_received_dir.clone());
        self.notify();
    }

    /// Apply the saved folder at startup, if it still exists.
    pub fn load_received_dir(&self) {
        if let Some(d) = store::load_settings(&self.data_dir).received_dir {
            if d.is_dir() {
                *self.received_dir.lock().unwrap() = d;
            }
        }
    }

    pub fn relay_status(&self) -> String {
        self.relay_status.lock().unwrap().clone()
    }

    pub fn set_relay_status(&self, s: &str) {
        let changed = {
            let mut cur = self.relay_status.lock().unwrap();
            let changed = *cur != s;
            *cur = s.to_string();
            changed
        };
        if changed {
            self.notify();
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

    /// Put content on the local clipboard without sending it back out.
    pub fn write_clipboard(&self, w: ClipWrite) {
        let _ = self.clip_tx.send(w);
    }

    /// Add to history. `content` is kept for "copy again".
    pub fn push_history(&self, item: HistoryItem, content: Option<Content>) {
        {
            let mut h = self.history.lock().unwrap();
            let mut full = self.history_full.lock().unwrap();
            if let Some(c) = content {
                full.insert(item.id.clone(), c);
            }
            h.insert(0, item);
            while h.len() > HISTORY_LIMIT {
                if let Some(old) = h.pop() {
                    // Sent images are temp copies in the data dir: remove them with their entry.
                    if let Some(Content::Image(p)) = full.remove(&old.id) {
                        if p.starts_with(&self.data_dir) {
                            let _ = std::fs::remove_file(p);
                        }
                    }
                }
            }
        }
        self.save_history();
        self.notify();
    }

    /// Change a history entry in place. Returns false if it is gone.
    pub fn update_history(&self, id: &str, f: impl FnOnce(&mut HistoryItem)) -> bool {
        let found = {
            let mut h = self.history.lock().unwrap();
            match h.iter_mut().find(|x| x.id == id) {
                Some(item) => {
                    let before = item.status.clone();
                    f(item);
                    Some(before != item.status)
                }
                None => None,
            }
        };
        if let Some(status_changed) = found {
            // Progress ticks are not saved; finished states are.
            if status_changed {
                self.save_history();
            }
            self.notify();
        }
        found.is_some()
    }

    pub fn set_content(&self, id: &str, c: Content) {
        self.history_full.lock().unwrap().insert(id.to_string(), c);
        self.save_history();
    }

    /// Keep Recent across restarts (history.json in the app data folder).
    pub fn save_history(&self) {
        #[derive(Serialize)]
        struct Saved<'a> {
            items: &'a [HistoryItem],
            content: &'a HashMap<String, Content>,
        }
        let h = self.history.lock().unwrap();
        let full = self.history_full.lock().unwrap();
        if let Ok(json) = serde_json::to_vec(&Saved { items: &h, content: &full }) {
            let tmp = self.data_dir.join("history.json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, self.data_dir.join("history.json"));
            }
        }
    }

    pub fn load_history(&self) {
        #[derive(Deserialize)]
        struct Saved {
            items: Vec<HistoryItem>,
            content: HashMap<String, Content>,
        }
        let Ok(bytes) = std::fs::read(self.data_dir.join("history.json")) else { return };
        let Ok(mut saved) = serde_json::from_slice::<Saved>(&bytes) else { return };
        for item in &mut saved.items {
            // Transfers cut off by quitting did not finish.
            if item.status == "transferring" {
                item.status = "failed".into();
            }
        }
        saved.items.truncate(HISTORY_LIMIT);
        saved.content.retain(|id, _| saved.items.iter().any(|i| &i.id == id));
        *self.history.lock().unwrap() = saved.items;
        *self.history_full.lock().unwrap() = saved.content;
    }

    /// Forget Recent (sent-image copies in the data folder are deleted too).
    pub fn clear_history(&self) {
        {
            let mut h = self.history.lock().unwrap();
            let mut full = self.history_full.lock().unwrap();
            for (_, c) in full.drain() {
                if let Content::Image(p) = c {
                    if p.starts_with(&self.data_dir) {
                        let _ = std::fs::remove_file(p);
                    }
                }
            }
            h.clear();
        }
        self.save_history();
        self.notify();
    }

    pub fn history(&self) -> Vec<HistoryItem> {
        self.history.lock().unwrap().clone()
    }

    pub fn history_content(&self, id: &str) -> Option<Content> {
        if let Some(c) = self.history_full.lock().unwrap().get(id) {
            return Some(c.clone());
        }
        self.history
            .lock()
            .unwrap()
            .iter()
            .find(|h| h.id == id && h.kind == "text")
            .map(|h| Content::Text(h.text.clone()))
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
