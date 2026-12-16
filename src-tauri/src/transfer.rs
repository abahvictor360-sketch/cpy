//! Sending and receiving clipboard items: text, images and files.
//!
//! Text goes inline in the `Clip` message. Images (PNG) and files follow as raw encrypted
//! byte streams, after the receiver accepts the header. The receiver confirms with a second
//! `Reply` once everything is on disk.

use crate::net::{self, Item, Msg, Secure, MAX_PLAIN_CHUNK};
use crate::state::{now_ms, AppState, ClipWrite, Content, HistoryItem};
use crate::store::Peer;
use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

/// Largest image or file set synced automatically when copied.
pub const MAX_TRANSFER: u64 = 100 * 1024 * 1024;
/// Largest file set sent by hand (Send now, or files dropped on the window).
pub const MAX_MANUAL: u64 = 64 * 1024 * 1024 * 1024;
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_millis(150);

/// What a local copy produced, ready to send to each peer.
pub enum Outgoing {
    Text(String),
    /// PNG bytes plus its size label.
    Image { png: Arc<Vec<u8>>, width: usize, height: usize },
    Files(Vec<(PathBuf, u64)>),
}

impl Outgoing {
    fn kind(&self) -> &'static str {
        match self {
            Outgoing::Text(_) => "text",
            Outgoing::Image { .. } => "image",
            Outgoing::Files(_) => "files",
        }
    }

    fn items(&self) -> Vec<Item> {
        match self {
            Outgoing::Text(_) => vec![],
            Outgoing::Image { png, .. } => vec![Item { name: "image.png".into(), size: png.len() as u64 }],
            Outgoing::Files(files) => files
                .iter()
                .map(|(p, size)| Item { name: file_name(p), size: *size })
                .collect(),
        }
    }

    pub fn total(&self) -> u64 {
        self.items().iter().map(|i| i.size).sum()
    }

    pub fn label(&self) -> String {
        match self {
            Outgoing::Text(t) => t.clone(),
            Outgoing::Image { width, height, .. } => format!("Image {width} × {height}"),
            Outgoing::Files(files) => files_label(&files.iter().map(|(p, _)| file_name(p)).collect::<Vec<_>>()),
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into())
}

pub fn files_label(names: &[String]) -> String {
    match names.len() {
        0 => "No files".into(),
        1 => names[0].clone(),
        n => format!("{n} files: {}", names.iter().take(3).cloned().collect::<Vec<_>>().join(", ")),
    }
}

/// Keep only a plain file name: no folders, no characters Windows refuses.
fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches('.').to_string();
    if cleaned.is_empty() || cleaned == ".." {
        "file".into()
    } else {
        cleaned
    }
}

/// Tracks bytes sent to all peers for one item, and throttles UI updates.
pub struct Progress {
    pub id: String,
    done: AtomicU64,
    last: std::sync::Mutex<Instant>,
}

impl Progress {
    pub fn new(id: String) -> Arc<Self> {
        Arc::new(Self { id, done: AtomicU64::new(0), last: std::sync::Mutex::new(Instant::now()) })
    }

    fn add(&self, state: &AppState, n: u64) {
        let done = self.done.fetch_add(n, Ordering::Relaxed) + n;
        let mut last = self.last.lock().unwrap();
        if last.elapsed() >= PROGRESS_EVERY {
            *last = Instant::now();
            drop(last);
            state.update_history(&self.id, |h| h.done = done);
        }
    }
}

/// Send one item to one paired device.
pub async fn send_to_peer(
    state: &Arc<AppState>,
    peer: &Peer,
    id: &str,
    ts: u64,
    out: &Outgoing,
    manual: bool,
    progress: &Progress,
) -> Result<()> {
    let addrs = state.peer_addrs(peer);
    let mut sec = net::connect(state, &addrs, &peer.id).await?;
    let text = match out {
        Outgoing::Text(t) => t.clone(),
        _ => String::new(),
    };
    let items = out.items();
    sec.send(&Msg::Clip { id: id.to_string(), kind: out.kind().into(), text, ts, items, manual }).await?;
    if matches!(out, Outgoing::Text(_)) {
        return Ok(());
    }

    expect_ok(&mut sec, id).await?;
    match out {
        Outgoing::Text(_) => {}
        Outgoing::Image { png, .. } => {
            for chunk in png.chunks(MAX_PLAIN_CHUNK) {
                sec.send_raw(chunk).await?;
                progress.add(state, chunk.len() as u64);
            }
        }
        Outgoing::Files(files) => {
            let mut buf = vec![0u8; MAX_PLAIN_CHUNK];
            for (path, size) in files {
                let mut f = tokio::fs::File::open(path).await?;
                let mut left = *size;
                while left > 0 {
                    let want = left.min(buf.len() as u64) as usize;
                    f.read_exact(&mut buf[..want]).await?;
                    sec.send_raw(&buf[..want]).await?;
                    progress.add(state, want as u64);
                    left -= want as u64;
                }
            }
        }
    }
    sec.flush().await?;
    expect_ok(&mut sec, id).await
}

async fn expect_ok(sec: &mut Secure, id: &str) -> Result<()> {
    match timeout(REPLY_TIMEOUT, sec.recv()).await {
        Ok(Ok(Msg::Reply { id: rid, ok: true, .. })) if rid == id => Ok(()),
        Ok(Ok(Msg::Reply { ok: false, reason, .. })) => bail!("{}", if reason.is_empty() { "refused".into() } else { reason }),
        Ok(Ok(_)) => bail!("unexpected reply"),
        Ok(Err(e)) => Err(e),
        Err(_) => bail!("no reply from device"),
    }
}

/// Handle one incoming message from a paired device.
pub async fn receive(state: &Arc<AppState>, peer: &Peer, sec: &mut Secure, msg: Msg) -> Result<()> {
    let Msg::Clip { id, kind, text, ts, items, manual } = msg else { return Ok(()) };

    if kind == "text" {
        if !state.is_paused() && !text.is_empty() {
            state.write_clipboard(ClipWrite::Text(text.clone()));
            state.push_history(HistoryItem::new(id, "received", &peer.name, &text, ts), Some(Content::Text(text)));
        }
        return Ok(());
    }
    if kind != "image" && kind != "files" {
        sec.send(&Msg::Reply { id, ok: false, reason: format!("unsupported kind {kind}") }).await?;
        return Ok(());
    }

    let total: u64 = items.iter().map(|i| i.size).sum();
    if state.is_paused() {
        sec.send(&Msg::Reply { id, ok: false, reason: "sync is paused on the other device".into() }).await?;
        return Ok(());
    }
    let limit = if manual { MAX_MANUAL } else { MAX_TRANSFER };
    if total > limit || items.is_empty() {
        let reason = if manual { "larger than 64 GB" } else { "larger than 100 MB" };
        sec.send(&Msg::Reply { id, ok: false, reason: reason.into() }).await?;
        return Ok(());
    }

    // Save straight into the chosen folder; clashing names get " (1)", " (2)", ...
    let dir = state.received_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let label = if kind == "image" {
        "Image".to_string()
    } else {
        files_label(&items.iter().map(|i| safe_name(&i.name)).collect::<Vec<_>>())
    };
    state.push_history(HistoryItem::transfer(id.clone(), "received", &peer.name, &kind, label, total, ts), None);
    sec.send(&Msg::Reply { id: id.clone(), ok: true, reason: String::new() }).await?;

    let progress = Progress::new(id.clone());
    let mut created: Vec<PathBuf> = Vec::new();
    let result = async {
        for item in &items {
            let name = if kind == "image" { "Pasted image.png".to_string() } else { safe_name(&item.name) };
            let (path, mut f) = create_unique(&dir, &name).await?;
            created.push(path.clone());
            let mut left = item.size;
            while left > 0 {
                let chunk = sec.recv_raw().await?;
                if chunk.len() as u64 > left {
                    bail!("sender sent more data than announced");
                }
                f.write_all(&chunk).await?;
                left -= chunk.len() as u64;
                progress.add(state, chunk.len() as u64);
            }
            f.flush().await?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let paths = created;

    match result {
        Ok(()) => {
            sec.send(&Msg::Reply { id: id.clone(), ok: true, reason: String::new() }).await?;
            let content = if kind == "image" {
                let p = paths[0].clone();
                let size = image_size(&p);
                state.write_clipboard(ClipWrite::Image(p.clone()));
                state.update_history(&id, |h| {
                    if let Some((w, hgt)) = size {
                        h.text = format!("Image {w} × {hgt}");
                    }
                });
                Content::Image(p)
            } else {
                state.write_clipboard(ClipWrite::Files(paths.clone()));
                Content::Files(paths)
            };
            state.set_content(&id, content);
            state.update_history(&id, |h| {
                h.status = "done".into();
                h.done = h.total;
                h.on_disk = true;
            });
            Ok(())
        }
        Err(e) => {
            state.update_history(&id, |h| h.status = "failed".into());
            for p in &paths {
                let _ = tokio::fs::remove_file(p).await;
            }
            Err(anyhow!("receiving {id} failed: {e:#}"))
        }
    }
}

/// Create a new file named `name` in `dir`, adding " (1)", " (2)"... if taken.
async fn create_unique(dir: &Path, name: &str) -> Result<(PathBuf, tokio::fs::File)> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 0..10_000u32 {
        let candidate = if n == 0 { name.to_string() } else { format!("{stem} ({n}){ext}") };
        let path = dir.join(candidate);
        match tokio::fs::OpenOptions::new().write(true).create_new(true).open(&path).await {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    bail!("too many files named {name}")
}

fn image_size(p: &Path) -> Option<(u32, u32)> {
    image::ImageReader::open(p).ok()?.into_dimensions().ok()
}

/// Send a local copy to every paired device, tracking progress in one history entry.
/// Automatic sends over 100 MB are held back: the entry offers "Send now" instead.
pub fn broadcast(state: &Arc<AppState>, out: Outgoing, content: Content, manual: bool) {
    let peers = state.peers();
    if peers.is_empty() {
        return;
    }
    let id = crate::state::new_id();
    let ts = now_ms();

    if let Outgoing::Text(t) = &out {
        state.push_history(HistoryItem::new(id.clone(), "sent", "this device", t, ts), Some(content));
    } else {
        let total = out.total();
        let mut h =
            HistoryItem::transfer(id.clone(), "sent", "this device", out.kind(), out.label(), total * peers.len() as u64, ts);
        h.on_disk = matches!(out, Outgoing::Files(_));
        if !manual && total > MAX_TRANSFER {
            h.status = "too_large".into();
            h.total = total;
            state.push_history(h, Some(content));
            return;
        }
        state.push_history(h, Some(content));
    }
    start_send(state, id, ts, out, manual, peers);
}

fn start_send(state: &Arc<AppState>, id: String, ts: u64, out: Outgoing, manual: bool, peers: Vec<Peer>) {
    let out = Arc::new(out);
    let progress = Progress::new(id.clone());
    let st = state.clone();
    tauri::async_runtime::spawn(async move {
        let tasks: Vec<_> = peers
            .into_iter()
            .map(|peer| {
                let (st, out, progress, id) = (st.clone(), out.clone(), progress.clone(), id.clone());
                tauri::async_runtime::spawn(async move {
                    let r = send_to_peer(&st, &peer, &id, ts, &out, manual, &progress).await;
                    if let Err(e) = &r {
                        eprintln!("cpy: send to {} failed: {e:#}", peer.name);
                    }
                    r.is_ok()
                })
            })
            .collect();
        let mut any_ok = false;
        for t in tasks {
            any_ok |= t.await.unwrap_or(false);
        }
        if !matches!(*out, Outgoing::Text(_)) {
            st.update_history(&id, |h| {
                h.status = if any_ok { "done" } else { "failed" }.into();
                if any_ok {
                    h.done = h.total;
                }
            });
        }
    });
}

/// Build a file send from paths. Folders are skipped.
pub fn files_outgoing(paths: &[PathBuf]) -> Result<(Outgoing, Vec<PathBuf>), String> {
    let files: Vec<(PathBuf, u64)> = paths
        .iter()
        .filter_map(|p| {
            let m = std::fs::metadata(p).ok()?;
            m.is_file().then(|| (p.clone(), m.len()))
        })
        .collect();
    if files.is_empty() {
        return Err("Only files can be sent, not folders".into());
    }
    let kept = files.iter().map(|(p, _)| p.clone()).collect();
    Ok((Outgoing::Files(files), kept))
}

/// Send files chosen by hand (dropped on the window), any size up to 64 GB.
pub fn send_paths(state: &Arc<AppState>, paths: Vec<PathBuf>) -> Result<(), String> {
    if state.peers().is_empty() {
        return Err("Pair a device first".into());
    }
    let (out, kept) = files_outgoing(&paths)?;
    if out.total() > MAX_MANUAL {
        return Err("These files are larger than 64 GB".into());
    }
    broadcast(state, out, Content::Files(kept), true);
    Ok(())
}

/// Send an item that was held back for being over 100 MB, or retry a failed one.
pub fn send_now(state: &Arc<AppState>, id: &str) -> Result<(), String> {
    let peers = state.peers();
    if peers.is_empty() {
        return Err("Pair a device first".into());
    }
    let out = match state.history_content(id) {
        Some(Content::Files(ps)) => files_outgoing(&ps).map_err(|_| "The files are no longer on this device".to_string())?.0,
        Some(Content::Image(p)) => {
            let png = std::fs::read(&p).map_err(|_| "The image is no longer on this device".to_string())?;
            let (w, h) = image_size(&p).unwrap_or((0, 0));
            Outgoing::Image { png: Arc::new(png), width: w as usize, height: h as usize }
        }
        _ => return Err("Nothing to send for this item".into()),
    };
    if out.total() > MAX_MANUAL {
        return Err("These files are larger than 64 GB".into());
    }
    let total = out.total() * peers.len() as u64;
    state.update_history(id, |h| {
        h.status = "transferring".into();
        h.done = 0;
        h.total = total;
    });
    start_send(state, id.to_string(), now_ms(), out, true, peers);
    Ok(())
}
