//! Clipboard watcher (local copy -> send) and writer (received -> paste-ready).
//!
//! One thread owns the clipboard. It polls for changes and applies write requests.
//! Text we wrote ourselves becomes `last`, so it is never sent back out (echo guard).

use crate::net::{self, Msg};
use crate::state::{new_id, now_ms, AppState, HistoryItem};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(400);

pub fn spawn_watcher(state: Arc<AppState>, rx: Receiver<String>) {
    std::thread::spawn(move || {
        let mut cb = match arboard::Clipboard::new() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("cpy: clipboard unavailable: {e}");
                return;
            }
        };
        let mut last = cb.get_text().unwrap_or_default();
        loop {
            match rx.recv_timeout(POLL) {
                Ok(text) => {
                    match cb.set_text(text.clone()) {
                        Ok(()) => last = text,
                        Err(e) => eprintln!("cpy: could not write clipboard: {e}"),
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            // Non-text content (images, files) returns Err: ignore until phase 2.
            if let Ok(cur) = cb.get_text() {
                if cur != last {
                    last = cur.clone();
                    if !cur.trim().is_empty() {
                        on_local_copy(&state, cur);
                    }
                }
            }
        }
    });
}

fn on_local_copy(state: &Arc<AppState>, text: String) {
    if state.is_paused() {
        return;
    }
    let peers = state.peers();
    if peers.is_empty() {
        return;
    }
    let id = new_id();
    let ts = now_ms();
    state.push_history(HistoryItem::new(id.clone(), "sent", "this device", &text, ts), &text);

    for peer in peers {
        let st = state.clone();
        let msg = Msg::Clip { id: id.clone(), kind: "text".into(), text: text.clone(), ts };
        tauri::async_runtime::spawn(async move {
            let addrs = st.peer_addrs(&peer);
            let result = async {
                let mut sec = net::connect(&st, &addrs, &peer.id).await?;
                sec.send(&msg).await
            }
            .await;
            if let Err(e) = result {
                eprintln!("cpy: send to {} failed: {e:#}", peer.name);
            }
        });
    }
}
