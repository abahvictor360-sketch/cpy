# cpy: shared clipboard across devices

Copy text, an image or a video on one device. Paste it on the other.

## Scope decisions

- Platforms: Windows, macOS, Android, iOS.
- Network: direct on the same Wi-Fi first, internet relay as fallback.
- Content: text, images, files. Video up to ~100 MB, sent as a file.

## Platform limits that shape the design

| Platform | Read clipboard automatically | Write clipboard on receive |
|---|---|---|
| Windows | Yes, change listener | Yes (text, image, file list) |
| macOS | Yes, poll `NSPasteboard.changeCount` | Yes (text, image, file URL) |
| Android 10+ | No, only while app is in front | Yes |
| iOS | No, and a paste prompt shows on read | Only while app is in front |

So desktops sync silently. Phones send through:
- the system **Share sheet** ("Share to cpy"),
- a **quick tile** (Android) / **widget or Shortcut** (iOS),
- a **Send clipboard** button when the app is open.

Phones receive through a notification. Tapping it copies the item (text, image) or saves it (video to gallery or Files).

## Stack

- **App:** Tauri 2. One codebase for all four platforms. Rust core plus a web UI (React + TypeScript).
- **Rust core:** networking, crypto, pairing, transfer, history. Shared by every platform.
- **Native glue:** desktop clipboard via Rust crates (`clipboard-rs` for watching, file lists). Android share target and tile in Kotlin. iOS share extension in Swift.
- **Relay:** small Rust (or Node) WebSocket server on a VPS. Vercel can't hold long-lived sockets.

## Architecture

```
Device A                                     Device B
clipboard watcher ─► core ─► transport ─────► core ─► clipboard writer
                          │  1. LAN direct (mDNS + TCP/TLS)
                          └─ 2. Relay (WebSocket, end-to-end encrypted)
```

1. **Discovery:** each device advertises `_cpy._tcp` over mDNS on the LAN.
2. **Pairing:** one device shows a QR code or 6-digit code. The other scans or types it. They swap long-term public keys (X25519). Only paired devices are trusted.
3. **Encryption:** every payload is end-to-end encrypted (Noise protocol). The relay only sees ciphertext.
4. **Transport choice:** try the LAN peer first. If it can't be reached within ~1 s, use the relay.
5. **Messages:** `ClipItem { id, kind: text|image|file, mime, size, sha256, name? }`. Small items go inline. Files stream in 256 KB chunks with progress and resume.
6. **Echo guard:** remember the hash of the last item received. Don't send it back when the clipboard watcher sees it.
7. **Relay for big files:** stream chunks through the socket while both devices are online. If the target is offline, hold the encrypted blob for up to 24 h, then delete it.

## Receiving video on desktop

Save the file to Downloads/cpy, or the folder the user picked in settings. Put it on the clipboard as a file (Windows `CF_HDROP`, macOS file URL). Then Ctrl+V / Cmd+V in Explorer, Finder, chat apps or editors pastes the video.

## App UI

- Tray / menu-bar icon: status (LAN, relay, offline), pause sync.
- Window: paired devices, pair new device (QR), recent history (last 50), settings.
- Settings: what to sync (text, images, files), max file size, start at login, relay on/off.

## Build phases

1. **Core + desktop text on LAN.** Tauri app on Windows and Mac, mDNS, QR pairing, encrypted text sync.
2. **Images and files on desktop.** PNG clipboard, file lists, chunked transfer, progress, chosen save folder. Auto-sync up to 100 MB; bigger items sent by hand (Send now, drag onto window) up to 64 GB. Done in v0.2.0.
3. **Relay.** WebSocket server, deploy on VPS, automatic fallback, offline hold. Built: `relay/` (Rust, Docker), LAN first then relay, items up to 10 MB held 24 h sealed to the recipient (Noise X). Hosting not chosen yet.
4. **Android.** Share target, quick tile, notifications, receive to clipboard or gallery. Done in v0.3.0: also a Send clipboard button, clipboard read when cpy comes to the front, and pairing by scanning the QR code.
5. **iOS.** Share extension, Shortcut action, notifications, receive in foreground. Needs a Mac with Xcode; not started.
6. **Polish.** History, start at login, installers (MSI, DMG), signed builds, auto-update. Windows done in v0.3.0: tray, open at login, saved history, signed auto-update from GitHub releases. Still open: Mac DMG, code-signing certificates.

Each phase ends with a working build tested on two real devices.

## Open items

- Relay host: Hostinger VPS or another server? Needs a domain for TLS.
- iOS needs an Apple Developer account ($99/year) to install on a real phone. Mac signing needs it too.
- App store release or sideload / direct download only?
- Remote control of a paired device (screen view plus mouse and keyboard): possible as a later phase. Needs a consent prompt on the controlled device every session, a visible banner and a stop button. Not planned yet.
