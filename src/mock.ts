// Browser-only mock backend for UI preview. Not used inside the Tauri app.
const now = Date.now();
const s = {
  name: "DESKTOP-STUDIO",
  id: "3f9a1c2e7b4d8a6f0c5e9b2d4a7f1e8c3b6d9a0f2e5c8b1d4a7f0e3c6b9d2a5f",
  port: 0,
  paused: false,
  pairing_code: null as string | null,
  pairing_until: 0,
  pair_result: null as string | null,
  peers: [
    { id: "a", name: "Victor's MacBook Air", online: true },
    { id: "b", name: "Office PC", online: false },
  ],
  nearby: [{ id: "c", name: "LAPTOP-7Q2K", online: true }],
  received_dir: "C:\\Users\\Victor\\Downloads\\cpy",
    received_dir_is_default: true,
    relay_url: "",
    relay_status: "off",
    autostart: false,
    platform: (new URLSearchParams(location.search).get("platform") ?? "desktop") as "desktop",
    history: [
    { id: "h0", direction: "received", device: "Victor's MacBook Air", kind: "files", text: "launch-teaser.mp4", truncated: false, ts: now - 5_000, status: "transferring", done: 31_000_000, total: 48_200_000, on_disk: false },
    { id: "h4", direction: "sent", device: "this device", kind: "image", text: "Image 1920 × 1080", truncated: false, ts: now - 60_000, status: "done", done: 1_400_000, total: 1_400_000, on_disk: false },
    { id: "h1", direction: "received", device: "Victor's MacBook Air", kind: "text", text: "https://github.com/abahvictor360-sketch/cpy", truncated: false, ts: now - 120_000, status: "done", done: 0, total: 0, on_disk: false },
    { id: "h5", direction: "received", device: "Office PC", kind: "files", text: "3 files: brief.pdf, logo.svg, mockup.png", truncated: false, ts: now - 900_000, status: "done", done: 8_300_000, total: 8_300_000, on_disk: true },
    { id: "h6", direction: "sent", device: "this device", kind: "files", text: "raw-footage.mov", truncated: false, ts: now - 3_000_000, status: "too_large", done: 0, total: 412_000_000, on_disk: false },
  ],
};

export function mockInvoke(cmd: string, args?: Record<string, unknown>): unknown {
  switch (cmd) {
    case "get_state": {
      const left = Math.max(0, Math.round((s.pairing_until - Date.now()) / 1000));
      if (s.pairing_code && left === 0) s.pairing_code = null;
      return { ...s, pairing_seconds: s.pairing_code ? left : null };
    }
    case "start_pairing":
      s.pairing_code = String(Math.floor(Math.random() * 1e6)).padStart(6, "0");
      s.pairing_until = Date.now() + 120_000;
      return s.pairing_code;
    case "cancel_pairing":
      s.pairing_code = null;
      return null;
    case "set_autostart":
      s.autostart = Boolean(args?.on);
      return null;
    case "clear_history":
      s.history = [];
      return null;
    case "check_clipboard":
      return "sent";
    case "take_shared":
      return { sent: 0 };
    case "set_relay_url":
      s.relay_url = String(args?.url ?? "");
      s.relay_status = s.relay_url ? "connected" : "off";
      return null;
    case "set_paused":
      s.paused = Boolean(args?.paused);
      return null;
    case "remove_peer":
      s.peers = s.peers.filter((p) => p.id !== args?.id);
      return null;
    case "pair_with":
      if (args?.code !== "123456") throw "Wrong code";
      s.peers.push({ ...s.nearby[0] });
      s.nearby = [];
      return s.peers[s.peers.length - 1].name;
    default:
      return null;
  }
}
