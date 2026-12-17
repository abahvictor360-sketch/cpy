//! Phone glue. Android does not let apps watch the clipboard from the background, so:
//! - what you copy is read when cpy comes to the front (or from the quick tile),
//! - the share sheet sends text, photos and files,
//! - received items are written to the clipboard by the native plugin, and images and
//!   files are saved to Pictures/cpy and Download/cpy.
//!
//! The native side is `CpyPlugin` (Kotlin, in gen/android).

use crate::state::{AppState, ClipWrite, Content};
use crate::transfer::{self, Outgoing};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{Emitter, Manager, Wry};

pub struct Native(PluginHandle<Wry>);

/// Fingerprint of the clipboard we last sent or wrote, so it is never sent twice
/// or echoed back.
static LAST: Mutex<Option<u64>> = Mutex::new(None);
/// Fingerprint of the last item received from another device. Never sent back,
/// even when the user presses Send: the sender already has it.
static RECEIVED: Mutex<Option<u64>> = Mutex::new(None);

pub fn init() -> TauriPlugin<Wry> {
    Builder::new("cpy")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            let handle = api.register_android_plugin("app.cpy.desktop", "CpyPlugin")?;
            #[cfg(target_os = "ios")]
            let handle: PluginHandle<Wry> = {
                let _ = api;
                return Err("cpy is not available on iOS yet".into());
            };
            app.manage(Native(handle));
            Ok(())
        })
        .build()
}

fn native(state: &AppState) -> tauri::State<'_, Native> {
    state.app.state::<Native>()
}

fn call<T: serde::de::DeserializeOwned>(app: &tauri::AppHandle, cmd: &str, args: serde_json::Value) -> Result<T, String> {
    app.state::<Native>().0.run_mobile_plugin::<T>(cmd, args).map_err(|e| e.to_string())
}

fn fingerprint_text(t: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ("text", t).hash(&mut h);
    h.finish()
}

fn fingerprint_bytes(b: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ("bytes", b).hash(&mut h);
    h.finish()
}

#[derive(Deserialize)]
struct NameReply {
    name: String,
}

/// The phone's model name, e.g. "Pixel 8".
pub fn device_name(app: &tauri::AppHandle) -> Option<String> {
    call::<NameReply>(app, "deviceName", json!({})).ok().map(|r| r.name).filter(|n| !n.trim().is_empty())
}

/// Keep the app alive in the background so it can receive (foreground service).
pub fn start_service(app: &tauri::AppHandle) {
    if let Err(e) = call::<serde_json::Value>(app, "startService", json!({})) {
        eprintln!("cpy: could not start background service: {e}");
    }
}

/// Write received items to the phone's clipboard, one at a time.
pub fn spawn_writer(state: Arc<AppState>, rx: Receiver<ClipWrite>) {
    std::thread::spawn(move || {
        while let Ok(w) = rx.recv() {
            let (args, fp) = match &w {
                ClipWrite::Text(t) => (json!({"kind":"text","text":t}), Some(fingerprint_text(t))),
                ClipWrite::Image(p) => {
                    let fp = std::fs::read(p).ok().map(|b| fingerprint_bytes(&b));
                    (json!({"kind":"image","paths":[p]}), fp)
                }
                ClipWrite::Files(ps) => (json!({"kind":"files","paths":ps}), None),
            };
            *LAST.lock().unwrap() = fp;
            *RECEIVED.lock().unwrap() = fp;
            if let Err(e) = native(&state).0.run_mobile_plugin::<serde_json::Value>("writeClip", args) {
                eprintln!("cpy: could not write clipboard: {e}");
            }
        }
    });
}

#[derive(Deserialize)]
struct ClipReply {
    kind: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    path: Option<PathBuf>,
}

/// Read the phone's clipboard and send it if it is new.
/// Returns "sent", "same", "empty", "no_peers", "paused" or "no_focus".
pub fn check_clipboard(state: &Arc<AppState>, force: bool) -> Result<String, String> {
    if state.is_paused() {
        return Ok("paused".into());
    }
    if state.peers().is_empty() {
        return Ok("no_peers".into());
    }
    let r: ClipReply = call(&state.app, "readClip", json!({}))?;
    let (out, content, fp) = match r.kind.as_str() {
        "text" if !r.text.trim().is_empty() => {
            let fp = fingerprint_text(&r.text);
            (Outgoing::Text(r.text.clone()), Content::Text(r.text), fp)
        }
        "image" => {
            let path = r.path.ok_or("no image path")?;
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            let fp = fingerprint_bytes(&bytes);
            let (width, height) = image::ImageReader::new(std::io::Cursor::new(&bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok())
                .unwrap_or((0, 0));
            // Peers expect PNG.
            let png = if bytes.starts_with(b"\x89PNG") {
                bytes
            } else {
                let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
                let mut out = std::io::Cursor::new(Vec::new());
                img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
                out.into_inner()
            };
            (
                Outgoing::Image { png: Arc::new(png), width: width as usize, height: height as usize },
                Content::Image(path),
                fp,
            )
        }
        "no_focus" => return Ok("no_focus".into()),
        _ => return Ok("empty".into()),
    };
    {
        let mut last = LAST.lock().unwrap();
        if (!force && *last == Some(fp)) || *RECEIVED.lock().unwrap() == Some(fp) {
            return Ok("same".into());
        }
        *last = Some(fp);
    }
    transfer::broadcast(state, out, content, false);
    Ok("sent".into())
}

#[derive(Deserialize, Default)]
struct Shared {
    #[serde(default)]
    text: String,
    #[serde(default)]
    paths: Vec<PathBuf>,
    /// A scanned pairing QR (cpy://pair?...), opened by the camera app.
    #[serde(default)]
    link: String,
}

#[derive(serde::Serialize, Clone, Default)]
pub struct SharedResult {
    pub sent: usize,
    /// From a pairing QR: the device to pair with and its code.
    pub pair_id: Option<String>,
    pub pair_code: Option<String>,
    pub pair_name: Option<String>,
}

fn query_param(link: &str, key: &str) -> Option<String> {
    let q = link.split_once('?')?.1;
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| percent_decode(v))
    })
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'+' {
            out.push(b' ');
        } else if b[i] == b'%' && i + 3 <= b.len() {
            match std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()).ok_or(()) {
                Ok(v) => {
                    out.push(v);
                    i += 2;
                }
                Err(_) => out.push(b'%'),
            }
        } else {
            out.push(b[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Send what was shared to cpy from another app, or pass on a scanned pairing QR.
pub fn take_shared(state: &Arc<AppState>) -> Result<SharedResult, String> {
    let s: Shared = call(&state.app, "takeShared", json!({}))?;
    if s.link.starts_with("cpy://pair") {
        return Ok(SharedResult {
            sent: 0,
            pair_id: query_param(&s.link, "id"),
            pair_code: query_param(&s.link, "code"),
            pair_name: query_param(&s.link, "name"),
        });
    }
    if s.text.trim().is_empty() && s.paths.is_empty() {
        return Ok(SharedResult::default());
    }
    if state.peers().is_empty() {
        return Err("Pair a device first".into());
    }
    if !s.paths.is_empty() {
        transfer::send_paths(state, s.paths.clone())?;
        return Ok(SharedResult { sent: s.paths.len(), ..Default::default() });
    }
    *LAST.lock().unwrap() = Some(fingerprint_text(&s.text));
    transfer::broadcast(state, Outgoing::Text(s.text.clone()), Content::Text(s.text), true);
    Ok(SharedResult { sent: 1, ..Default::default() })
}

/// Show a short message (used after a quick-tile send, when the app is not visible).
pub fn toast(state: &AppState, text: &str) {
    let _ = native(state).0.run_mobile_plugin::<serde_json::Value>("toast", json!({"text": text}));
}

/// Return to the app the user was in (after a quick-tile send).
pub fn move_to_back(state: &AppState) {
    let _ = native(state).0.run_mobile_plugin::<serde_json::Value>("moveToBack", json!({}));
}

/// Native events come straight to Rust: "focus" (cpy came to the front; maybe from the
/// quick tile) and "shared" (another app shared something to cpy, or a pairing link).
pub fn start_events(state: Arc<AppState>) {
    let st = state.clone();
    let ch = Channel::<serde_json::Value>::new(move |body| {
        let v: serde_json::Value = match body {
            InvokeResponseBody::Json(s) => serde_json::from_str(&s).unwrap_or_default(),
            InvokeResponseBody::Raw(b) => serde_json::from_slice(&b).unwrap_or_default(),
        };
        let st = st.clone();
        // Never block the caller (it may be the Android main thread).
        std::thread::spawn(move || handle_event(&st, v));
        Ok(())
    });
    if let Err(e) = call::<serde_json::Value>(&state.app, "setEventHandler", json!({ "handler": ch })) {
        eprintln!("cpy: native events unavailable: {e}");
    }
    // Anything shared before we were listening.
    let st = state.clone();
    std::thread::spawn(move || handle_event(&st, json!({"event": "shared"})));
}

fn notice(state: &AppState, kind: &str, text: &str) {
    let _ = state.app.emit("phone-notice", json!({"kind": kind, "text": text}));
}

fn handle_event(state: &Arc<AppState>, v: serde_json::Value) {
    match v["event"].as_str() {
        Some("focus") => {
            let tile = v["tile"].as_bool().unwrap_or(false);
            let r = check_clipboard(state, tile);
            if tile {
                let msg = match r.as_deref() {
                    Ok("sent") | Ok("same") => "Clipboard sent".to_string(),
                    Ok("no_peers") => "Pair a device first".to_string(),
                    Ok("paused") => "Sync is paused".to_string(),
                    Ok(_) => "Nothing to send".to_string(),
                    Err(e) => format!("Could not send: {e}"),
                };
                toast(state, &msg);
                move_to_back(state);
            }
        }
        Some("shared") => match take_shared(state) {
            Ok(r) if r.pair_id.is_some() => {
                let _ = state.app.emit("phone-pair", &r);
            }
            Ok(r) if r.sent > 0 => notice(
                state,
                "ok",
                &if r.sent == 1 { "Sending to your devices".to_string() } else { format!("Sending {} items to your devices", r.sent) },
            ),
            Ok(_) => {}
            Err(e) => notice(state, "err", &e),
        },
        _ => {}
    }
}
