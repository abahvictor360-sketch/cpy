# cpy

Shared clipboard between your devices. Copy on one, paste on the other.

Website: https://cpy-app.vercel.app · Download: https://cpy-app.vercel.app/download

Version 0.2: text, images and files between desktops on the same network.

- Copies up to 100 MB sync automatically. Bigger items show **Send now** in Recent, or drag files onto the window (up to 64 GB).
- Different networks: set a relay under **Different networks** (see [relay/README.md](relay/README.md)). Devices try the local network first, then the relay. Items up to 10 MB wait on the relay for an offline device for 24 hours, sealed so only that device can open them.
- Received files are saved in Downloads\\cpy, or a folder you choose under "Received files", and put on the clipboard.
See [PLAN.md](PLAN.md) for the full roadmap.

## How it works

- Devices find each other on the local network with mDNS (`_cpy._tcp`).
- You pair two devices once with a 6-digit code (SPAKE2 + Noise `XXpsk3`).
  Each code works for one attempt and expires after 2 minutes.
- After pairing, every connection is end-to-end encrypted with Noise `XX`.
  Devices that are not paired are rejected.
- A background watcher sends new clipboard text to every paired device.
  Received text is placed on the clipboard, ready to paste.

## Develop

Requirements: Node 20+, Rust (stable), and on Windows the Visual Studio C++ Build Tools.

```powershell
npm install
npm run tauri dev
```

UI only, in a browser with mock data:

```powershell
npm run dev
```

### Two instances on one machine

Keep `npm run dev` running, build once with `cargo build` in `src-tauri`, then start the
debug binary twice with different settings:

```powershell
$env:CPY_DATA_DIR = "$env:TEMP\cpy-b"; $env:CPY_NAME = "Test B"; .\src-tauri\target\debug\cpy.exe
```

`CPY_DATA_DIR` keeps a separate identity and peer list. `CPY_NAME` sets the device name
on first run. `CPY_PORT` fixes the listening port (default: random).
`CPY_RECEIVED_DIR` sets the default save folder. `CPY_RELAY` sets the relay address.
`CPY_NO_LAN=1` skips direct connections so everything goes through the relay. `CPY_NO_CLIPBOARD=1` makes an instance
receive only, never touching the clipboard: needed when two instances share one
machine's clipboard, or they would echo each other forever.

## Build

```powershell
npm run tauri build
```

Installers are written to `src-tauri/target/release/bundle/`.

## Notes

- On first run Windows Firewall asks to allow cpy on the network. Allow **Private networks**,
  or devices can't reach this one.
- The device key is stored in the app data folder (`identity.json`).
  Moving it to the OS keychain is planned.
