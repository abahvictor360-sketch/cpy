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

// Store screenshots: ?demo=play swaps in neutral sample data, and ?scroll=<id>
// scrolls that section into view once the page has rendered.
const q = new URLSearchParams(location.search);
if (q.get("demo") === "play") {
  Object.assign(s, {
    name: "Pixel 8",
    peers: [
      { id: "a", name: "Office PC", online: true },
      { id: "b", name: "MacBook Air", online: true },
    ],
    nearby: [],
    relay_url: q.get("relay") ? "wss://relay.example.com" : "",
    relay_status: q.get("relay") ? "connected" : "off",
    history: [
      { id: "p1", direction: "received", device: "Office PC", kind: "text", text: "Meeting moved to 3:30 pm, room 4B. Bring the printed slides.", truncated: false, ts: now - 20_000, status: "done", done: 0, total: 0, on_disk: false },
      { id: "p2", direction: "sent", device: "this device", kind: "image", text: "Image 3024 × 4032", truncated: false, ts: now - 95_000, status: "done", done: 2_900_000, total: 2_900_000, on_disk: false },
      { id: "p3", direction: "received", device: "MacBook Air", kind: "files", text: "quarterly-report.pdf", truncated: false, ts: now - 600_000, status: "done", done: 4_100_000, total: 4_100_000, on_disk: true },
      { id: "p4", direction: "sent", device: "this device", kind: "text", text: "https://maps.app.goo.gl/kX3n9", truncated: false, ts: now - 1_800_000, status: "done", done: 0, total: 0, on_disk: false },
      { id: "p5", direction: "received", device: "Office PC", kind: "files", text: "product-demo.mp4", truncated: false, ts: now - 2_500, status: "transferring", done: 61_000_000, total: 84_000_000, on_disk: false },
    ],
  });
  s.history.unshift(s.history.pop()!);
  if (q.get("code")) {
    s.pairing_code = "482913";
    s.pairing_until = Date.now() + 110_000;
  }
}
const scrollTo = q.get("scroll");
if (scrollTo) {
  // Headless screenshots cannot scroll reliably, so hide the sections above instead.
  const t = setInterval(() => {
    const el = document.getElementById(scrollTo)?.closest("section");
    if (el) {
      clearInterval(t);
      let prev = el.previousElementSibling;
      while (prev) {
        if (prev.tagName === "SECTION") (prev as HTMLElement).style.display = "none";
        prev = prev.previousElementSibling;
      }
    }
  }, 50);
}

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
