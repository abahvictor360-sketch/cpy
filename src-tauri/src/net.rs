//! Encrypted device-to-device transport.
//!
//! Every TCP connection starts with one mode byte:
//! - `MODE_NORMAL`: Noise XX handshake. The remote static key must belong to a paired device.
//! - `MODE_PAIR`:   SPAKE2 on the 6-digit code, then Noise XXpsk3 keyed by the SPAKE2 result.
//!   Both sides learn each other's static key and store it.
//!
//! After the handshake, messages are JSON, length-prefixed, and split into Noise frames.

use crate::state::AppState;
use crate::store::Peer;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use snow::{Builder, HandshakeState, TransportState};
use spake2::{Ed25519Group, Identity as SpakeId, Password, Spake2};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use tokio::time::timeout;

pub const PATTERN_XX: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
const PATTERN_PAIR: &str = "Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s";
const SPAKE_ID: &[u8] = b"cpy-pair-v1";

const MODE_NORMAL: u8 = 1;
const MODE_PAIR: u8 = 2;

const NOISE_MAX: usize = 65535;
pub const MAX_PLAIN_CHUNK: usize = 65000;
const MAX_MSG: usize = 32 * 1024 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(6);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Msg {
    Hello { name: String },
    /// A clipboard item. For "image" and "files", `items` lists the byte streams that follow,
    /// in order, after the receiver answers with `Reply { ok: true }`.
    Clip {
        id: String,
        kind: String,
        #[serde(default)]
        text: String,
        ts: u64,
        #[serde(default)]
        items: Vec<Item>,
        /// Sent by hand (Send now, or files dropped on the window): the larger limit applies.
        #[serde(default)]
        manual: bool,
    },
    /// Accept or refuse an incoming item, then confirm it arrived.
    Reply { id: String, ok: bool, #[serde(default)] reason: String },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Item {
    pub name: String,
    pub size: u64,
}

// ---------- streams ----------

/// Any byte stream a session can run over: a LAN TCP socket, or a tunnel through the relay.
pub trait ByteStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ByteStream for T {}
pub type Stream = Box<dyn ByteStream>;

/// The device could not be reached on the LAN or through the relay.
#[derive(Debug)]
pub struct PeerOffline;
impl std::fmt::Display for PeerOffline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the device is offline")
    }
}
impl std::error::Error for PeerOffline {}

// ---------- framing ----------

pub(crate) async fn write_frame(s: &mut Stream, data: &[u8]) -> Result<()> {
    s.write_u16(data.len() as u16).await?;
    s.write_all(data).await?;
    Ok(())
}

pub(crate) async fn read_frame(s: &mut Stream) -> Result<Vec<u8>> {
    let n = s.read_u16().await? as usize;
    let mut b = vec![0u8; n];
    s.read_exact(&mut b).await?;
    Ok(b)
}

pub struct Secure {
    stream: Stream,
    t: TransportState,
}

impl Secure {
    pub fn remote_id(&self) -> String {
        hex::encode(self.t.get_remote_static().unwrap_or_default())
    }

    pub async fn send(&mut self, msg: &Msg) -> Result<()> {
        let body = serde_json::to_vec(msg)?;
        let mut plain = (body.len() as u32).to_be_bytes().to_vec();
        plain.extend_from_slice(&body);
        let mut buf = vec![0u8; NOISE_MAX];
        for chunk in plain.chunks(MAX_PLAIN_CHUNK) {
            let n = self.t.write_message(chunk, &mut buf)?;
            write_frame(&mut self.stream, &buf[..n]).await?;
        }
        self.stream.flush().await?;
        Ok(())
    }

    /// Send raw bytes (part of a file). Split into Noise frames.
    pub async fn send_raw(&mut self, data: &[u8]) -> Result<()> {
        let mut buf = vec![0u8; NOISE_MAX];
        for chunk in data.chunks(MAX_PLAIN_CHUNK) {
            let n = self.t.write_message(chunk, &mut buf)?;
            write_frame(&mut self.stream, &buf[..n]).await?;
        }
        Ok(())
    }

    pub async fn flush(&mut self) -> Result<()> {
        self.stream.flush().await?;
        Ok(())
    }

    /// Receive one raw frame (at most `MAX_PLAIN_CHUNK` bytes).
    pub async fn recv_raw(&mut self) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; NOISE_MAX];
        let frame = timeout(IDLE_TIMEOUT, read_frame(&mut self.stream)).await??;
        let n = self.t.read_message(&frame, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    pub async fn recv(&mut self) -> Result<Msg> {
        let mut buf = vec![0u8; NOISE_MAX];
        let mut plain = Vec::new();
        let mut total: Option<usize> = None;
        loop {
            let frame = read_frame(&mut self.stream).await?;
            let n = self.t.read_message(&frame, &mut buf)?;
            plain.extend_from_slice(&buf[..n]);
            if total.is_none() && plain.len() >= 4 {
                let t = u32::from_be_bytes(plain[..4].try_into()?) as usize;
                if t > MAX_MSG {
                    bail!("message too large: {t} bytes");
                }
                total = Some(t);
            }
            if let Some(t) = total {
                if plain.len() >= 4 + t {
                    return Ok(serde_json::from_slice(&plain[4..4 + t])?);
                }
            }
        }
    }
}

// ---------- handshakes ----------

async fn handshake_initiator(s: &mut Stream, mut hs: HandshakeState) -> Result<TransportState> {
    let mut buf = vec![0u8; NOISE_MAX];
    let n = hs.write_message(&[], &mut buf)?;
    write_frame(s, &buf[..n]).await?;
    let m = read_frame(s).await?;
    hs.read_message(&m, &mut buf)?;
    let n = hs.write_message(&[], &mut buf)?;
    write_frame(s, &buf[..n]).await?;
    Ok(hs.into_transport_mode()?)
}

async fn handshake_responder(s: &mut Stream, mut hs: HandshakeState) -> Result<TransportState> {
    let mut buf = vec![0u8; NOISE_MAX];
    let m = read_frame(s).await?;
    hs.read_message(&m, &mut buf)?;
    let n = hs.write_message(&[], &mut buf)?;
    write_frame(s, &buf[..n]).await?;
    let m = read_frame(s).await?;
    hs.read_message(&m, &mut buf)?;
    Ok(hs.into_transport_mode()?)
}

async fn connect_any(addrs: &[SocketAddr]) -> Result<Stream> {
    // Testing aid: force the relay path even when the LAN works.
    if std::env::var_os("CPY_NO_LAN").is_some() {
        bail!("LAN disabled by CPY_NO_LAN");
    }
    let mut sorted: Vec<SocketAddr> = addrs.to_vec();
    sorted.sort_by_key(|a| !a.is_ipv4());
    sorted.dedup();
    let mut last_err = anyhow!("no address for device");
    for a in sorted {
        match timeout(CONNECT_TIMEOUT, TcpStream::connect(a)).await {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                return Ok(Box::new(s));
            }
            Ok(Err(e)) => last_err = anyhow!("{a}: {e}"),
            Err(_) => last_err = anyhow!("{a}: timed out"),
        }
    }
    Err(last_err)
}

/// Open an authenticated channel to a paired device: directly on the LAN if possible,
/// otherwise through the relay. Fails with `PeerOffline` when neither works.
pub async fn connect_peer(state: &Arc<AppState>, peer: &Peer) -> Result<Secure> {
    let addrs = state.peer_addrs(peer);
    let stream = match connect_any(&addrs).await {
        Ok(s) => s,
        Err(lan_err) => match crate::relay::dial(state, &peer.id).await {
            Ok(s) => s,
            Err(e) if e.downcast_ref::<PeerOffline>().is_some() => return Err(e),
            Err(e) => {
                eprintln!("cpy: relay dial to {} failed: {e:#}", peer.name);
                return Err(anyhow::Error::new(PeerOffline).context(format!("LAN: {lan_err:#}")));
            }
        },
    };
    open_session(state, stream, &peer.id).await
}

async fn open_session(state: &AppState, mut stream: Stream, expected_id: &str) -> Result<Secure> {
    stream.write_u8(MODE_NORMAL).await?;
    let hs = Builder::new(PATTERN_XX.parse()?)
        .local_private_key(&state.identity.private_bytes())
        .build_initiator()?;
    let t = timeout(HANDSHAKE_TIMEOUT, handshake_initiator(&mut stream, hs))
        .await
        .context("handshake timed out")??;
    let sec = Secure { stream, t };
    if sec.remote_id() != expected_id {
        bail!("device answered with an unexpected key");
    }
    Ok(sec)
}

/// Pair with a nearby device using the code it shows. Returns the new peer's name.
pub async fn pair(state: Arc<AppState>, addrs: &[SocketAddr], expected_id: &str, code: &str) -> Result<String> {
    let mut stream = connect_any(addrs).await?;
    stream.write_u8(MODE_PAIR).await?;

    let (sp, outbound) =
        Spake2::<Ed25519Group>::start_symmetric(&Password::new(code.as_bytes()), &SpakeId::new(SPAKE_ID));
    write_frame(&mut stream, &outbound).await?;
    let inbound = timeout(HANDSHAKE_TIMEOUT, read_frame(&mut stream))
        .await
        .context("the other device did not answer. Is its code still showing?")?
        .context("the other device is not showing a pairing code")?;
    let key = sp.finish(&inbound).map_err(|e| anyhow!("pairing failed: {e:?}"))?;

    let hs = Builder::new(PATTERN_PAIR.parse()?)
        .local_private_key(&state.identity.private_bytes())
        .psk(3, &key)
        .build_initiator()?;
    let t = timeout(HANDSHAKE_TIMEOUT, handshake_initiator(&mut stream, hs))
        .await
        .context("handshake timed out")??;
    let mut sec = Secure { stream, t };
    let remote = sec.remote_id();
    if remote != expected_id {
        bail!("device answered with an unexpected key");
    }

    sec.send(&Msg::Hello { name: state.identity.name.clone() }).await?;
    // A wrong code makes the other side drop the connection here.
    let reply = timeout(HANDSHAKE_TIMEOUT, sec.recv())
        .await
        .map_err(|_| anyhow!("wrong code"))?
        .map_err(|_| anyhow!("wrong code"))?;
    let Msg::Hello { name } = reply else { bail!("unexpected reply") };

    state.add_peer(Peer { id: remote, name: name.clone(), last_addrs: addrs.iter().map(|a| a.to_string()).collect() });
    Ok(name)
}

// ---------- server ----------

pub async fn run_server(state: Arc<AppState>) -> Result<u16> {
    let port: u16 = std::env::var("CPY_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(0);
    let listener = TcpListener::bind(("0.0.0.0", port)).await?;
    let port = listener.local_addr()?.port();
    tauri::async_runtime::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((s, addr)) => {
                    let st = state.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = s.set_nodelay(true);
                        if let Err(e) = handle_conn(st, Box::new(s)).await {
                            eprintln!("cpy: connection from {addr}: {e:#}");
                        }
                    });
                }
                Err(e) => {
                    eprintln!("cpy: accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    });
    Ok(port)
}

pub async fn handle_conn(state: Arc<AppState>, mut s: Stream) -> Result<()> {
    let mode = timeout(HANDSHAKE_TIMEOUT, s.read_u8()).await??;
    match mode {
        MODE_NORMAL => handle_normal(state, s).await,
        MODE_PAIR => handle_pair(state, s).await,
        m => bail!("unknown mode {m}"),
    }
}

async fn handle_normal(state: Arc<AppState>, mut s: Stream) -> Result<()> {
    let hs = Builder::new(PATTERN_XX.parse()?)
        .local_private_key(&state.identity.private_bytes())
        .build_responder()?;
    let t = timeout(HANDSHAKE_TIMEOUT, handshake_responder(&mut s, hs)).await??;
    let mut sec = Secure { stream: s, t };
    let remote = sec.remote_id();
    let peer = state.find_peer(&remote).ok_or_else(|| anyhow!("rejected unpaired device"))?;

    loop {
        match timeout(IDLE_TIMEOUT, sec.recv()).await {
            Ok(Ok(msg)) => crate::transfer::receive(&state, &peer, &mut sec, msg).await?,
            _ => return Ok(()),
        }
    }
}

async fn handle_pair(state: Arc<AppState>, mut s: Stream) -> Result<()> {
    // One attempt per code: take it now so a wrong guess burns it.
    let code = state.take_pairing_code().ok_or_else(|| anyhow!("pair request with no active code"))?;
    state.notify();

    let inbound = timeout(HANDSHAKE_TIMEOUT, read_frame(&mut s)).await??;
    let (sp, outbound) =
        Spake2::<Ed25519Group>::start_symmetric(&Password::new(code.as_bytes()), &SpakeId::new(SPAKE_ID));
    write_frame(&mut s, &outbound).await?;
    let key = sp.finish(&inbound).map_err(|e| anyhow!("pairing failed: {e:?}"))?;

    let hs = Builder::new(PATTERN_PAIR.parse()?)
        .local_private_key(&state.identity.private_bytes())
        .psk(3, &key)
        .build_responder()?;
    let t = timeout(HANDSHAKE_TIMEOUT, handshake_responder(&mut s, hs))
        .await?
        .map_err(|e| {
            state.set_pair_result(Some("Pairing failed: wrong code".into()));
            e
        })?;
    let mut sec = Secure { stream: s, t };
    let remote = sec.remote_id();

    let Msg::Hello { name } = timeout(HANDSHAKE_TIMEOUT, sec.recv()).await?? else {
        bail!("expected hello")
    };
    let last_addrs = state.discovered_addrs(&remote).iter().map(|a| a.to_string()).collect();
    state.add_peer(Peer { id: remote, name: name.clone(), last_addrs });
    sec.send(&Msg::Hello { name: state.identity.name.clone() }).await?;
    state.set_pair_result(Some(format!("Paired with {name}")));
    Ok(())
}
