//! Clipboard watcher (local copy -> send) and writer (received -> paste-ready).
//!
//! One thread owns the clipboard. It polls for changes and applies write requests.
//! After we write, the new clipboard state is recorded as "seen", so it is never
//! sent back out (echo guard).
//!
//! Change detection: on Windows the clipboard sequence number; elsewhere a fingerprint
//! of the text, file list and image.

use crate::state::{new_id, AppState, ClipWrite, Content};
use crate::transfer::{self, Outgoing};
use arboard::{Clipboard, ImageData};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(400);

pub fn spawn_watcher(state: Arc<AppState>, rx: Receiver<ClipWrite>) {
    // Testing aid: two instances on one machine share one clipboard and would echo
    // each other forever. With CPY_NO_CLIPBOARD set, this instance only receives
    // (files are still saved) and never reads or writes the clipboard.
    if std::env::var_os("CPY_NO_CLIPBOARD").is_some() {
        std::thread::spawn(move || while rx.recv().is_ok() {});
        return;
    }
    std::thread::spawn(move || {
        let mut cb = match Clipboard::new() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("cpy: clipboard unavailable: {e}");
                return;
            }
        };
        let mut seen = stamp(&mut cb);
        // Text last sent or received. Some setups (clipboard managers, an Android
        // emulator mirroring its clipboard) write the same text back; never resend it.
        let mut last_text: Option<String> = None;
        loop {
            match rx.recv_timeout(POLL) {
                Ok(w) => {
                    if let ClipWrite::Text(t) = &w {
                        last_text = Some(t.clone());
                    }
                    if let Err(e) = apply(&mut cb, w) {
                        eprintln!("cpy: could not write clipboard: {e:#}");
                    }
                    // Give the OS a moment to publish all formats before stamping.
                    std::thread::sleep(Duration::from_millis(60));
                    seen = stamp(&mut cb);
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = stamp(&mut cb);
            if now != seen {
                seen = now;
                if !state.is_paused() && !state.peers().is_empty() {
                    if let Some((out, content)) = read_local(&mut cb, &state) {
                        if let Outgoing::Text(t) = &out {
                            if last_text.as_deref() == Some(t.as_str()) {
                                continue;
                            }
                            last_text = Some(t.clone());
                        }
                        transfer::broadcast(&state, out, content, false);
                    }
                }
            }
        }
    });
}

/// A value that changes whenever the clipboard does.
#[cfg(windows)]
fn stamp(_cb: &mut Clipboard) -> u64 {
    clipboard_win::raw::seq_num().map(|n| n.get() as u64).unwrap_or(0)
}

#[cfg(not(windows))]
fn stamp(cb: &mut Clipboard) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    cb.get().file_list().ok().hash(&mut h);
    cb.get_text().ok().hash(&mut h);
    if let Ok(img) = cb.get_image() {
        (img.width, img.height).hash(&mut h);
        img.bytes.iter().step_by(4099).collect::<Vec<_>>().hash(&mut h);
    }
    h.finish()
}

/// Read what was just copied. Priority: files, then text, then image
/// (Office apps put a picture next to copied text; the text is what people want).
fn read_local(cb: &mut Clipboard, state: &AppState) -> Option<(Outgoing, Content)> {
    if let Ok(list) = cb.get().file_list() {
        let files: Vec<(PathBuf, u64)> = list
            .into_iter()
            .filter_map(|p| {
                let m = std::fs::metadata(&p).ok()?;
                m.is_file().then(|| (p, m.len()))
            })
            .collect();
        if !files.is_empty() {
            let paths = files.iter().map(|(p, _)| p.clone()).collect();
            return Some((Outgoing::Files(files), Content::Files(paths)));
        }
    }
    if let Ok(text) = cb.get_text() {
        if !text.trim().is_empty() {
            return Some((Outgoing::Text(text.clone()), Content::Text(text)));
        }
    }
    if let Ok(img) = cb.get_image() {
        let (width, height) = (img.width, img.height);
        let png = match encode_png(&img) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("cpy: could not encode image: {e:#}");
                return None;
            }
        };
        // Keep a copy so "copy again" works for sent images.
        let dir = state.data_dir.join("sent");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("{}.png", new_id()));
        let _ = std::fs::write(&path, &png);
        return Some((Outgoing::Image { png: Arc::new(png), width, height }, Content::Image(path)));
    }
    None
}

fn encode_png(img: &ImageData) -> anyhow::Result<Vec<u8>> {
    let buf = image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.to_vec())
        .ok_or_else(|| anyhow::anyhow!("image buffer size mismatch"))?;
    let mut out = std::io::Cursor::new(Vec::new());
    buf.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

fn decode_png(path: &Path) -> anyhow::Result<ImageData<'static>> {
    let img = image::ImageReader::open(path)?.with_guessed_format()?.decode()?.into_rgba8();
    let (w, h) = img.dimensions();
    Ok(ImageData { width: w as usize, height: h as usize, bytes: img.into_raw().into() })
}

fn apply(cb: &mut Clipboard, w: ClipWrite) -> anyhow::Result<()> {
    // Setting a file list does not empty the clipboard on Windows, so an older image
    // would stay next to it and paste into image apps. Start clean every time.
    let _ = cb.clear();
    match w {
        ClipWrite::Text(t) => cb.set_text(t)?,
        ClipWrite::Image(p) => cb.set_image(decode_png(&p)?)?,
        ClipWrite::Files(paths) => cb.set().file_list(&paths)?,
    }
    Ok(())
}
