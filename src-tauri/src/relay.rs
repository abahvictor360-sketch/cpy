//! Relay client: reach paired devices that are not on the same network.
//!
//! A control socket stays open to the relay while a relay address is set. Through it the
//! relay tells us when a paired device dials in, and hands over items that were held for
//! us while we were offline. Sessions through the relay run the same Noise handshake as
//! on the LAN, so the relay only ever sees ciphertext.

use crate::net::{PeerOffline, Stream};
use crate::state::AppState;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
const PING_EVERY: Duration = Duration::from_secs(25);
/// Buffer between a relay socket and the session reading and writing it.
const PIPE_BUF: usize = 1024 * 1024;

/// A request to hold a blob for an offline device.
pub struct PutReq {
    pub to: String,
    pub blob: Vec<u8>,
    pub reply: oneshot::Sender<Result<bool, String>>,
}

pub struct Handle {
    url: watch::Sender<String>,
    put: mpsc::UnboundedSender<PutReq>,
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum FromRelay {
    Ok,
    Pong,
    Incoming { from: String, sid: String },
    PutOk { delivered: bool },
    PutErr { reason: String },
    #[serde(other)]
    Other,
}

/// `wss://relay.example.com` or `ws://host:8787` -> the `/ws` endpoint.
fn ws_url(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    let b = if b.starts_with("ws://") || b.starts_with("wss://") {
        b.to_string()
    } else if let Some(rest) = b.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = b.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        format!("wss://{b}")
    };
    if b.ends_with("/ws") {
        b
    } else {
        format!("{b}/ws")
    }
}

/// Start the control loop. It follows changes to the relay address.
pub fn start(state: Arc<AppState>, url: String) {
    let (url_tx, url_rx) = watch::channel(url);
    let (put_tx, put_rx) = mpsc::unbounded_channel();
    let _ = state.relay.set(Handle { url: url_tx, put: put_tx });
    tauri::async_runtime::spawn(control_loop(state, url_rx, put_rx));
}

/// Point the client at a new relay (empty = off).
pub fn set_url(state: &AppState, url: String) {
    if let Some(h) = state.relay.get() {
        let _ = h.url.send(url);
    }
}

fn current_url(state: &AppState) -> String {
    state.relay.get().map(|h| h.url.borrow().clone()).unwrap_or_default()
}

async fn control_loop(
    state: Arc<AppState>,
    mut url_rx: watch::Receiver<String>,
    mut put_rx: mpsc::UnboundedReceiver<PutReq>,
) {
    let mut backoff = Duration::from_secs(2);
    loop {
        let url = url_rx.borrow_and_update().clone();
        if url.trim().is_empty() {
            state.set_relay_status("off");
            // Refuse holds while off, then wait for an address.
            loop {
                tokio::select! {
                    changed = url_rx.changed() => {
                        if changed.is_err() { return; }
                        break;
                    }
                    Some(req) = put_rx.recv() => { let _ = req.reply.send(Err("no relay set".into())); }
                }
            }
            continue;
        }

        state.set_relay_status("connecting");
        let result = run_control(&state, &url, &mut url_rx, &mut put_rx).await;
        match result {
            Ok(()) => {
                backoff = Duration::from_secs(2);
                continue; // address changed
            }
            Err(e) => {
                eprintln!("cpy: relay {url}: {e:#}");
                state.set_relay_status("unreachable");
            }
        }
        // Wait before retrying, unless the address changes.
        tokio::select! {
            _ = tokio::time::sleep(backoff) => {}
            changed = url_rx.changed() => { if changed.is_err() { return; } backoff = Duration::from_secs(2); continue; }
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

/// One control connection. Returns Ok when the address changed, Err when the link dropped.
async fn run_control(
    state: &Arc<AppState>,
    url: &str,
    url_rx: &mut watch::Receiver<String>,
    put_rx: &mut mpsc::UnboundedReceiver<PutReq>,
) -> Result<()> {
    let (ws, _) = timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(ws_url(url)))
        .await
        .context("timed out")??;
    let (mut tx, mut rx) = ws.split();
    tx.send(Message::Text(json!({"t":"hello","id":state.identity.public_key}).to_string().into())).await?;

    let mut waiting_put: std::collections::VecDeque<oneshot::Sender<Result<bool, String>>> = Default::default();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    loop {
        tokio::select! {
            changed = url_rx.changed() => {
                if changed.is_err() { bail!("shutting down"); }
                let _ = tx.close().await;
                return Ok(());
            }
            _ = ping.tick() => {
                tx.send(Message::Text(json!({"t":"ping"}).to_string().into())).await?;
            }
            Some(req) = put_rx.recv() => {
                tx.send(Message::Text(json!({"t":"put","to":req.to}).to_string().into())).await?;
                tx.send(Message::Binary(req.blob.into())).await?;
                waiting_put.push_back(req.reply);
            }
            msg = rx.next() => {
                let msg = match msg {
                    Some(Ok(m)) => m,
                    Some(Err(e)) => return Err(e.into()),
                    None => bail!("relay closed the connection"),
                };
                match msg {
                    Message::Text(t) => match serde_json::from_str::<FromRelay>(&t) {
                        Ok(FromRelay::Ok) => state.set_relay_status("connected"),
                        Ok(FromRelay::Incoming { from, sid }) => {
                            if let Some(peer) = state.find_peer(&from) {
                                let (st, url) = (state.clone(), url.to_string());
                                tauri::async_runtime::spawn(async move {
                                    if let Err(e) = accept(st, &url, &sid).await {
                                        eprintln!("cpy: relay session from {} failed: {e:#}", peer.name);
                                    }
                                });
                            }
                        }
                        Ok(FromRelay::PutOk { delivered }) => {
                            if let Some(r) = waiting_put.pop_front() { let _ = r.send(Ok(delivered)); }
                        }
                        Ok(FromRelay::PutErr { reason }) => {
                            if let Some(r) = waiting_put.pop_front() { let _ = r.send(Err(reason)); }
                        }
                        _ => {}
                    },
                    Message::Binary(b) => {
                        if b.len() > 32 {
                            let from = hex::encode(&b[..32]);
                            let blob = b[32..].to_vec();
                            let st = state.clone();
                            tauri::async_runtime::spawn(async move {
                                if let Err(e) = crate::transfer::deliver_held(&st, &from, &blob).await {
                                    eprintln!("cpy: held item from {from}: {e:#}");
                                }
                            });
                        }
                    }
                    Message::Close(_) => bail!("relay closed the connection"),
                    _ => {}
                }
            }
        }
    }
}

/// Open a data socket, send its first message, and wait for the relay to join it.
async fn open_data(url: &str, first: serde_json::Value) -> Result<Stream> {
    let (mut ws, _) = timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(ws_url(url)))
        .await
        .context("relay timed out")??;
    ws.send(Message::Text(first.to_string().into())).await?;
    loop {
        let m = timeout(ANSWER_TIMEOUT, ws.next()).await.context("relay did not answer")?;
        match m {
            Some(Ok(Message::Text(t))) => {
                let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                match v["t"].as_str() {
                    Some("connected") => break,
                    Some("offline") | Some("gone") => return Err(PeerOffline.into()),
                    _ => bail!("relay: {t}"),
                }
            }
            Some(Ok(_)) => continue,
            Some(Err(e)) => return Err(e.into()),
            None => bail!("relay closed the connection"),
        }
    }

    // Join the WebSocket to an in-memory pipe so the session sees a plain byte stream.
    let (ours, theirs) = tokio::io::duplex(PIPE_BUF);
    let (mut pr, mut pw) = tokio::io::split(theirs);
    let (mut wtx, mut wrx) = ws.split();
    tauri::async_runtime::spawn(async move {
        let up = async {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match pr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if wtx.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = wtx.close().await;
        };
        let down = async {
            while let Some(Ok(m)) = wrx.next().await {
                match m {
                    Message::Binary(b) => {
                        if pw.write_all(&b).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            let _ = pw.shutdown().await;
        };
        tokio::select! { _ = up => {}, _ = down => {} }
    });
    Ok(Box::new(ours))
}

/// Reach a paired device through the relay.
pub async fn dial(state: &Arc<AppState>, to: &str) -> Result<Stream> {
    let url = current_url(state);
    if url.trim().is_empty() {
        bail!("no relay set");
    }
    let sid = hex::encode(rand::random::<[u8; 12]>());
    open_data(&url, json!({"t":"dial","from":state.identity.public_key,"to":to,"sid":sid})).await
}

/// Answer a dial from a paired device and serve the session like a LAN connection.
async fn accept(state: Arc<AppState>, url: &str, sid: &str) -> Result<()> {
    let stream = open_data(url, json!({"t":"accept","sid":sid})).await?;
    crate::net::handle_conn(state, stream).await
}

/// Hold an encrypted item on the relay for an offline device.
/// Ok(true): it was online after all and got it at once; Ok(false): held.
pub async fn put(state: &AppState, to: &str, blob: Vec<u8>) -> Result<bool> {
    let h = state.relay.get().ok_or_else(|| anyhow!("no relay"))?;
    if h.url.borrow().trim().is_empty() {
        bail!("no relay set");
    }
    let (tx, rx) = oneshot::channel();
    h.put.send(PutReq { to: to.to_string(), blob, reply: tx }).map_err(|_| anyhow!("relay stopped"))?;
    match timeout(Duration::from_secs(120), rx).await {
        Ok(Ok(Ok(d))) => Ok(d),
        Ok(Ok(Err(reason))) => bail!("relay refused: {reason}"),
        _ => bail!("relay did not answer"),
    }
}

pub fn enabled(state: &AppState) -> bool {
    !current_url(state).trim().is_empty()
}
