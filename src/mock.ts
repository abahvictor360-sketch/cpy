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
  history: [
    { id: "h1", direction: "received", device: "Victor's MacBook Air", text: "https://github.com/abahvictor360-sketch/cpy", truncated: false, ts: now - 20_000 },
    { id: "h2", direction: "sent", device: "this device", text: "Meeting moved to 3:30 pm. Bring the printed proofs and the new logo files.", truncated: false, ts: now - 600_000 },
    { id: "h3", direction: "received", device: "Office PC", text: "npm run tauri dev", truncated: false, ts: now - 7_200_000 },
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
