//! cpy relay.
//!
//! Devices that cannot reach each other on the local network meet here. The relay only
//! moves bytes: every connection carries a Noise session between the two devices, and
//! held items are encrypted to the recipient's key. The relay cannot read either.
//!
//! One WebSocket endpoint, `/ws`. The first text message says what the socket is for:
//!
//! - `{"t":"hello","id":<hex key>}`: control socket for a device. The relay answers
//!   `{"t":"ok"}`, then sends held items as binary messages (`32-byte sender key || blob`),
//!   and `{"t":"incoming","from":..,"sid":..}` when another device dials in. The device
//!   may send `{"t":"put","to":..}` followed by one binary message (the blob) to hold an
//!   item for an offline device; the relay answers `put_ok` or `put_err`.
//! - `{"t":"dial","from":..,"to":..,"sid":..}`: data socket. If `to` is online it is told
//!   to open `{"t":"accept","sid":..}`; then the two sockets are joined and binary
//!   messages pass straight through. If `to` is offline the relay answers `offline`.

use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    extract::State,
    response::IntoResponse,
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// Largest held blob (a 10 MB item plus encryption and framing overhead).
const HOLD_MAX_BLOB: usize = 10 * 1024 * 1024 + 256 * 1024;
/// Most held bytes for one recipient.
const HOLD_MAX_PER_DEVICE: usize = 50 * 1024 * 1024;
/// How long held items are kept.
const HOLD_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a dial waits for the other device to accept.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a socket may stay silent before the first message.
const FIRST_MSG_TIMEOUT: Duration = Duration::from_secs(15);

struct Held {
    from: [u8; 32],
    blob: Vec<u8>,
    expires: Instant,
}

#[derive(Default)]
struct Relay {
    /// Online devices: id -> sender into its control socket.
    controls: Mutex<HashMap<String, (u64, mpsc::UnboundedSender<Message>)>>,
    /// Dials waiting for the other side to accept: sid -> where to hand its socket.
    pending: Mutex<HashMap<String, oneshot::Sender<WebSocket>>>,
    /// Items held for offline devices.
    held: Mutex<HashMap<String, VecDeque<Held>>>,
    /// Total held bytes, capped by the global limit.
    held_bytes: AtomicU64,
    max_held_bytes: u64,
    next_conn: AtomicU64,
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum First {
    Hello { id: String },
    Dial { from: String, to: String, sid: String },
    Accept { sid: String },
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Control {
    Put { to: String },
    Ping,
}

fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_sid(sid: &str) -> bool {
    (8..=64).contains(&sid.len()) && sid.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[tokio::main]
async fn main() {
    let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8787);
    let max_held_mb: u64 = std::env::var("CPY_RELAY_MAX_HELD_MB").ok().and_then(|p| p.parse().ok()).unwrap_or(2048);
    let relay = Arc::new(Relay { max_held_bytes: max_held_mb * 1024 * 1024, ..Default::default() });

    // Drop expired held items.
    let sweeper = relay.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(600)).await;
            let now = Instant::now();
            let mut held = sweeper.held.lock().unwrap();
            for q in held.values_mut() {
                q.retain(|h| {
                    let keep = h.expires > now;
                    if !keep {
                        sweeper.held_bytes.fetch_sub(h.blob.len() as u64, Ordering::Relaxed);
                    }
                    keep
                });
            }
            held.retain(|_, q| !q.is_empty());
        }
    });

    let app = Router::new()
        .route("/", get(|| async { "cpy relay ok\n" }))
        .route("/ws", get(ws_handler))
        .with_state(relay);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.expect("bind");
    println!("cpy relay listening on :{port}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("serve");
}

async fn ws_handler(ws: WebSocketUpgrade, State(relay): State<Arc<Relay>>) -> impl IntoResponse {
    ws.max_message_size(HOLD_MAX_BLOB + 64 * 1024)
        .max_frame_size(HOLD_MAX_BLOB + 64 * 1024)
        .on_upgrade(move |socket| handle(socket, relay))
}

async fn handle(mut socket: WebSocket, relay: Arc<Relay>) {
    let first = match tokio::time::timeout(FIRST_MSG_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<First>(&t).ok(),
        _ => None,
    };
    match first {
        Some(First::Hello { id }) if valid_id(&id) => control(socket, relay, id.to_lowercase()).await,
        Some(First::Dial { from, to, sid }) if valid_id(&from) && valid_id(&to) && valid_sid(&sid) => {
            dial(socket, relay, from.to_lowercase(), to.to_lowercase(), sid).await
        }
        Some(First::Accept { sid }) if valid_sid(&sid) => {
            let waiting = relay.pending.lock().unwrap().remove(&sid);
            match waiting {
                Some(tx) => {
                    let _ = tx.send(socket);
                }
                None => {
                    let _ = socket.send(Message::Text(json!({"t":"gone"}).to_string().into())).await;
                }
            }
        }
        _ => {
            let _ = socket.send(Message::Text(json!({"t":"error","reason":"bad first message"}).to_string().into())).await;
        }
    }
}

/// A device's control socket: presence, incoming dials, and held items.
async fn control(socket: WebSocket, relay: Arc<Relay>, id: String) {
    let conn = relay.next_conn.fetch_add(1, Ordering::Relaxed);
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();

    // Register, replacing an older connection of the same device.
    relay.controls.lock().unwrap().insert(id.clone(), (conn, tx.clone()));
    let _ = tx.send(Message::Text(json!({"t":"ok"}).to_string().into()));

    // Deliver what was held while this device was away.
    let queued = relay.held.lock().unwrap().remove(&id);
    if let Some(q) = queued {
        for h in q {
            relay.held_bytes.fetch_sub(h.blob.len() as u64, Ordering::Relaxed);
            if h.expires > Instant::now() {
                let mut msg = h.from.to_vec();
                msg.extend_from_slice(&h.blob);
                let _ = tx.send(Message::Binary(msg.into()));
            }
        }
    }

    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if sink.send(m).await.is_err() {
                break;
            }
        }
    });

    let mut put_to: Option<String> = None;
    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            Message::Text(t) => match serde_json::from_str::<Control>(&t) {
                Ok(Control::Put { to }) if valid_id(&to) => put_to = Some(to.to_lowercase()),
                Ok(Control::Ping) => {
                    let _ = tx.send(Message::Text(json!({"t":"pong"}).to_string().into()));
                }
                _ => {}
            },
            Message::Binary(blob) => {
                let Some(to) = put_to.take() else { continue };
                let reply = hold(&relay, &id, &to, blob.to_vec());
                let _ = tx.send(Message::Text(reply.to_string().into()));
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    // Unregister only if a newer connection has not replaced this one.
    {
        let mut controls = relay.controls.lock().unwrap();
        if controls.get(&id).map(|(c, _)| *c) == Some(conn) {
            controls.remove(&id);
        }
    }
    writer.abort();
}

/// Hold a blob for `to`, or hand it over at once if `to` is online.
fn hold(relay: &Relay, from: &str, to: &str, blob: Vec<u8>) -> serde_json::Value {
    if blob.len() > HOLD_MAX_BLOB {
        return json!({"t":"put_err","reason":"too_large"});
    }
    let mut from_key = [0u8; 32];
    if hex::decode_to_slice(from, &mut from_key).is_err() {
        return json!({"t":"put_err","reason":"bad_id"});
    }
    if let Some((_, tx)) = relay.controls.lock().unwrap().get(to) {
        let mut msg = from_key.to_vec();
        msg.extend_from_slice(&blob);
        if tx.send(Message::Binary(msg.into())).is_ok() {
            return json!({"t":"put_ok","delivered":true});
        }
    }
    let mut held = relay.held.lock().unwrap();
    let q = held.entry(to.to_string()).or_default();
    let queued: usize = q.iter().map(|h| h.blob.len()).sum();
    if queued + blob.len() > HOLD_MAX_PER_DEVICE
        || relay.held_bytes.load(Ordering::Relaxed) + blob.len() as u64 > relay.max_held_bytes
    {
        return json!({"t":"put_err","reason":"full"});
    }
    relay.held_bytes.fetch_add(blob.len() as u64, Ordering::Relaxed);
    q.push_back(Held { from: from_key, blob, expires: Instant::now() + HOLD_TTL });
    json!({"t":"put_ok","delivered":false})
}

/// A data socket asking to reach another device. Joined with that device's accept socket.
async fn dial(mut socket: WebSocket, relay: Arc<Relay>, from: String, to: String, sid: String) {
    let target = relay.controls.lock().unwrap().get(&to).map(|(_, tx)| tx.clone());
    let Some(target) = target else {
        let _ = socket.send(Message::Text(json!({"t":"offline"}).to_string().into())).await;
        return;
    };
    let (tx, rx) = oneshot::channel();
    relay.pending.lock().unwrap().insert(sid.clone(), tx);
    let _ = target.send(Message::Text(json!({"t":"incoming","from":from,"sid":sid}).to_string().into()));

    let other = match tokio::time::timeout(ACCEPT_TIMEOUT, rx).await {
        Ok(Ok(s)) => s,
        _ => {
            relay.pending.lock().unwrap().remove(&sid);
            let _ = socket.send(Message::Text(json!({"t":"offline"}).to_string().into())).await;
            return;
        }
    };
    let _ = socket.send(Message::Text(json!({"t":"connected"}).to_string().into())).await;
    let mut other = other;
    let _ = other.send(Message::Text(json!({"t":"connected"}).to_string().into())).await;
    pipe(socket, other).await;
}

/// Pass binary messages both ways until either side closes.
async fn pipe(a: WebSocket, b: WebSocket) {
    let (mut a_tx, mut a_rx) = a.split();
    let (mut b_tx, mut b_rx) = b.split();
    let ab = async {
        while let Some(Ok(m)) = a_rx.next().await {
            match m {
                Message::Binary(d) => {
                    if b_tx.send(Message::Binary(d)).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = b_tx.close().await;
    };
    let ba = async {
        while let Some(Ok(m)) = b_rx.next().await {
            match m {
                Message::Binary(d) => {
                    if a_tx.send(Message::Binary(d)).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = a_tx.close().await;
    };
    tokio::select! {
        _ = ab => {}
        _ = ba => {}
    }
}
