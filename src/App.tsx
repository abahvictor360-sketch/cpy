import { useCallback, useEffect, useId, useState } from "react";
import QRCode from "qrcode";
import { checkUpdate, invoke, listen, onFileDrop, onNativeEvent, pickFolder, scanQr, type UpdateInfo } from "./api";
import { ArrowDownIcon, ArrowUpIcon, CheckIcon, ClipboardIcon, CloudIcon, FileIcon, FolderIcon, ImageIcon, KeyIcon, LaptopIcon, QrIcon, RadarIcon } from "./icons";

type Device = { id: string; name: string; online: boolean };
type HistoryItem = {
  id: string;
  direction: "sent" | "received";
  device: string;
  kind: "text" | "image" | "files";
  text: string;
  truncated: boolean;
  ts: number;
  status: "done" | "transferring" | "failed" | "too_large" | "held";
  done: number;
  total: number;
  on_disk: boolean;
};

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}
type UiState = {
  name: string;
  id: string;
  port: number;
  paused: boolean;
  pairing_code: string | null;
  pairing_seconds: number | null;
  pair_result: string | null;
  peers: Device[];
  nearby: Device[];
  history: HistoryItem[];
  received_dir: string;
  received_dir_is_default: boolean;
  relay_url: string;
  relay_status: "off" | "connecting" | "connected" | "unreachable";
  platform: "desktop" | "android" | "ios";
  autostart: boolean;
};

function timeAgo(ts: number): string {
  const s = Math.max(0, Math.round((Date.now() - ts) / 1000));
  if (s < 60) return "Just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return new Date(ts).toLocaleDateString();
}

export default function App() {
  const [state, setState] = useState<UiState | null>(null);
  const [pairTarget, setPairTarget] = useState<string | null>(null);
  const [code, setCode] = useState("");
  const [codeError, setCodeError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const [qrSvg, setQrSvg] = useState<string | null>(null);
  const codeId = useId();
  const codeErrId = useId();

  const refresh = useCallback(async () => {
    setState(await invoke<UiState>("get_state"));
  }, []);

  const [dragging, setDragging] = useState(false);
  useEffect(() => {
    const un = onFileDrop(async (e) => {
      if (e === "over") return setDragging(true);
      setDragging(false);
      if (e === "leave") return;
      try {
        await invoke("send_paths", { paths: e.paths });
      } catch (err) {
        setNotice({ kind: "err", text: String(err) });
      }
    });
    return () => {
      un.then((f) => f());
    };
  }, []);

  const changeFolder = async () => {
    const dir = await pickFolder(state?.received_dir);
    if (!dir) return;
    try {
      await invoke("set_received_dir", { path: dir });
      setNotice({ kind: "ok", text: "Received files will be saved there" });
    } catch (err) {
      setNotice({ kind: "err", text: String(err) });
    }
  };

  const relayId = useId();
  const relayErrId = useId();
  const [relayDraft, setRelayDraft] = useState<string | null>(null);
  const [relayError, setRelayError] = useState<string | null>(null);
  const saveRelay = async (url: string) => {
    setRelayError(null);
    try {
      await invoke("set_relay_url", { url });
      setRelayDraft(null);
    } catch (err) {
      setRelayError(String(err));
    }
  };

  // ---------- phone ----------
  const isPhone = state?.platform === "android" || state?.platform === "ios";

  const sendClipboard = async (force: boolean, tile = false) => {
    try {
      const r = await invoke<string>("check_clipboard", { force, tile });
      if (force && !tile) {
        const text: Record<string, string> = {
          sent: "Clipboard sent",
          same: "Clipboard sent",
          empty: "The clipboard is empty",
          no_peers: "Pair a device first",
          paused: "Sync is paused",
          no_focus: "Try again in a moment",
        };
        setNotice({ kind: r === "sent" || r === "same" ? "ok" : "err", text: text[r] ?? r });
      }
    } catch (err) {
      if (force) setNotice({ kind: "err", text: String(err) });
    }
  };

  const pairFromQr = async (id: string, code: string, name?: string) => {
    setNotice({ kind: "ok", text: `Pairing with ${name ?? "the other device"}…` });
    // The device may not be visible yet right after the camera opened cpy: retry briefly.
    for (let i = 0; i < 10; i++) {
      try {
        const n = await invoke<string>("pair_with", { id, code });
        setNotice({ kind: "ok", text: `Paired with ${n}` });
        refresh();
        return;
      } catch (err) {
        const msg = String(err);
        if (!msg.includes("no longer visible") || i === 9) {
          setNotice({ kind: "err", text: msg });
          return;
        }
        await new Promise((res) => setTimeout(res, 1000));
      }
    }
  };

  const scanToPair = async () => {
    try {
      const text = await scanQr();
      if (!text) return;
      if (!text.startsWith("cpy://pair?")) {
        setNotice({ kind: "err", text: "That is not a cpy pairing code. Open cpy on the other device and press Show code." });
        return;
      }
      const q = new URLSearchParams(text.slice("cpy://pair?".length));
      const id = q.get("id");
      const code = q.get("code");
      if (!id || !code) {
        setNotice({ kind: "err", text: "That code is incomplete. Press Show code again on the other device." });
        return;
      }
      await pairFromQr(id, code, q.get("name") ?? undefined);
    } catch (err) {
      setNotice({ kind: "err", text: String(err).replace(/^Error: /, "") });
    }
  };

  const takeShared = async () => {
    try {
      const r = await invoke<{ sent: number; pair_id?: string; pair_code?: string; pair_name?: string }>("take_shared");
      if (r.pair_id && r.pair_code) return pairFromQr(r.pair_id, r.pair_code, r.pair_name);
      if (r.sent > 0) setNotice({ kind: "ok", text: r.sent === 1 ? "Sending to your devices" : `Sending ${r.sent} items to your devices` });
    } catch (err) {
      setNotice({ kind: "err", text: String(err) });
    }
  };

  useEffect(() => {
    if (!isPhone) return;
    const a = onNativeEvent("focus", (p) => sendClipboard(false, !!p.tile));
    const b = onNativeEvent("shared", () => takeShared());
    // Listen first, then pick up anything shared before the UI loaded.
    Promise.all([a, b]).then(() => takeShared());
    return () => {
      a.then((f) => f());
      b.then((f) => f());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isPhone]);

  // ---------- updates (desktop) ----------
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [updating, setUpdating] = useState<number | null>(null);
  useEffect(() => {
    if (!state || isPhone) return;
    const run = () => checkUpdate().then((u) => u && setUpdate(u));
    run();
    const t = setInterval(run, 6 * 60 * 60 * 1000);
    return () => clearInterval(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state?.platform]);
  const installUpdate = async () => {
    if (!update) return;
    setUpdating(0);
    try {
      await update.install((p) => setUpdating(p));
    } catch (err) {
      setUpdating(null);
      setNotice({ kind: "err", text: `Update failed: ${String(err)}` });
    }
  };

  const resetFolder = () => invoke("set_received_dir", { path: "" }).catch(() => {});
  const openFolder = () => invoke("open_received_dir").catch((err) => setNotice({ kind: "err", text: String(err) }));

  const sendNow = async (id: string) => {
    try {
      await invoke("send_now", { id });
    } catch (err) {
      setNotice({ kind: "err", text: String(err) });
    }
  };

  useEffect(() => {
    refresh();
    const un = listen("state-changed", () => refresh());
    const tick = setInterval(refresh, 1000);
    return () => {
      un.then((f) => f());
      clearInterval(tick);
    };
  }, [refresh]);

  // QR for phones (later phases): carries device id, name, port and the one-time code.
  const pairCode = state?.pairing_code ?? null;
  useEffect(() => {
    if (!pairCode || !state) {
      setQrSvg(null);
      return;
    }
    const q = new URLSearchParams({ v: "1", id: state.id, name: state.name, port: String(state.port), code: pairCode });
    QRCode.toString(`cpy://pair?${q}`, { type: "svg", margin: 1, errorCorrectionLevel: "M", color: { dark: "#0f1f1eff", light: "#ffffffff" } })
      .then(setQrSvg)
      .catch(() => setQrSvg(null));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pairCode]);

  // The other device reports pairing results (shown on the device that displayed the code).
  useEffect(() => {
    if (state?.pair_result)
      setNotice({ kind: state.pair_result.startsWith("Paired") ? "ok" : "err", text: state.pair_result });
  }, [state?.pair_result]);

  if (!state) return <div className="loading">Starting cpy…</div>;

  const openPair = (id: string) => {
    setPairTarget(id);
    setCode("");
    setCodeError(null);
    setNotice(null);
  };

  const submitPair = async () => {
    if (!pairTarget) return;
    const digits = code.replace(/\D/g, "");
    if (digits.length !== 6) {
      setCodeError("Enter all 6 digits.");
      return;
    }
    setBusy(true);
    setCodeError(null);
    try {
      const name = await invoke<string>("pair_with", { id: pairTarget, code: digits });
      setNotice({ kind: "ok", text: `Paired with ${name}` });
      setPairTarget(null);
      setCode("");
    } catch (e) {
      setCodeError(String(e));
    } finally {
      setBusy(false);
      refresh();
    }
  };

  const copyAgain = async (id: string) => {
    try {
      await invoke("copy_history", { id });
    } catch (e) {
      setNotice({ kind: "err", text: String(e) });
      return;
    }
    setCopied(id);
    setTimeout(() => setCopied((c) => (c === id ? null : c)), 1400);
  };

  const onlineCount = state.peers.filter((p) => p.online).length;
  const status = state.paused
    ? { cls: "paused", text: "Sync paused" }
    : state.peers.length === 0
      ? { cls: "idle", text: "Pair a device to start" }
      : onlineCount > 0
        ? { cls: "on", text: `Syncing with ${onlineCount} device${onlineCount > 1 ? "s" : ""}` }
        : { cls: "idle", text: "Paired devices are offline" };

  return (
    <main>
      <header className="top">
        <div className="brand">
          <div className="logo" aria-hidden>
            <span />
            <span />
          </div>
          <div>
            <h1>cpy</h1>
            <p className={`status ${status.cls}`}>
              <span className="dot" aria-hidden />
              {status.text}
            </p>
          </div>
        </div>
        <label className="switch-row">
          <span className="switch-label">Sync</span>
          <button
            type="button"
            role="switch"
            aria-checked={!state.paused}
            aria-label="Clipboard sync"
            className="switch"
            onClick={() => invoke("set_paused", { paused: !state.paused })}
          >
            <span className="knob" />
          </button>
        </label>
      </header>

      {update && (
        <div className="notice ok update-bar" role="status">
          <span>{updating === null ? `cpy ${update.version} is ready.` : `Updating… ${updating}%`}</span>
          {updating === null && (
            <button type="button" className="btn primary" onClick={installUpdate}>
              Update and restart
            </button>
          )}
        </div>
      )}

      {isPhone && (
        <button type="button" className="btn primary send-clip" onClick={() => sendClipboard(true)} disabled={state.peers.length === 0}>
          <ClipboardIcon size={18} />
          Send clipboard
        </button>
      )}

      <div aria-live="polite" className="live">
        {notice && (
          <div className={`notice ${notice.kind}`} role={notice.kind === "err" ? "alert" : "status"}>
            <span>{notice.text}</span>
            <button type="button" className="link" onClick={() => setNotice(null)}>
              Dismiss
            </button>
          </div>
        )}
      </div>

      <section aria-labelledby="h-devices">
        <h2 id="h-devices">My devices</h2>
        <div className="group">
          {state.peers.length === 0 ? (
            <p className="row empty">No paired devices yet.</p>
          ) : (
            <ul>
              {state.peers.map((p) => (
                <li className="row" key={p.id}>
                  <span className="icon-tile" aria-hidden>
                    <LaptopIcon />
                  </span>
                  <div className="grow">
                    <div className="title">{p.name}</div>
                    <div className="subtitle">
                      <span className={`dot ${p.online ? "on" : "off"}`} aria-hidden />
                      {p.online ? "Online" : "Not on this network"}
                    </div>
                  </div>
                  {confirmRemove === p.id ? (
                    <div className="actions">
                      <button type="button" className="btn" onClick={() => setConfirmRemove(null)}>
                        Cancel
                      </button>
                      <button
                        type="button"
                        className="btn destructive"
                        onClick={() => {
                          invoke("remove_peer", { id: p.id });
                          setConfirmRemove(null);
                        }}
                      >
                        Unpair
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      className="btn"
                      aria-label={`Unpair ${p.name}`}
                      onClick={() => setConfirmRemove(p.id)}
                    >
                      Unpair
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      </section>

      <section aria-labelledby="h-pair">
        <h2 id="h-pair">Add a device</h2>
        <div className="group">
          {isPhone && !state.pairing_code && (
            <div className="row">
              <span className="icon-tile accent" aria-hidden>
                <QrIcon />
              </span>
              <div className="grow">
                <div className="title">Scan a QR code</div>
                <div className="subtitle wrap-text">On your computer, press Show code, then scan it here</div>
              </div>
              <button type="button" className="btn primary" onClick={scanToPair}>
                Scan
              </button>
            </div>
          )}
          {state.pairing_code ? (
            <div className="codebox">
              <span className="icon-tile accent" aria-hidden>
                <KeyIcon />
              </span>
              <p>
                On the other device, choose <b>{state.name}</b> and enter this code.
              </p>
              <div className="code" aria-label={`Pairing code ${state.pairing_code.split("").join(" ")}`}>
                <span>{state.pairing_code.slice(0, 3)}</span>
                <span>{state.pairing_code.slice(3)}</span>
              </div>
              {qrSvg && (
                <figure className="qr">
                  <div className="qr-img" role="img" aria-label="QR code for pairing a phone" dangerouslySetInnerHTML={{ __html: qrSvg }} />
                  <figcaption>On a phone, scan with the cpy app</figcaption>
                </figure>
              )}
              <p className="subtitle center">Expires in {state.pairing_seconds} s</p>
              <button type="button" className="btn" onClick={() => invoke("cancel_pairing")}>
                Cancel
              </button>
            </div>
          ) : (
            <div className="row">
              <span className="icon-tile accent" aria-hidden>
                <KeyIcon />
              </span>
              <div className="grow">
                <div className="title">Show a pairing code</div>
                <div className="subtitle">Then enter it on the other device</div>
              </div>
              <button
                type="button"
                className="btn primary"
                onClick={() => {
                  setNotice(null);
                  invoke("start_pairing");
                }}
              >
                Show code
              </button>
            </div>
          )}
        </div>

        <h3>
          <RadarIcon size={14} /> Nearby on this network
        </h3>
        <div className="group">
          {state.nearby.length === 0 ? (
            <p className="row empty">
              <span className="spinner" aria-hidden />
              Looking for cpy on the same Wi-Fi…
            </p>
          ) : (
            <ul>
              {state.nearby.map((d) => (
                <li className="row wrap" key={d.id}>
                  <span className="icon-tile" aria-hidden>
                    <LaptopIcon />
                  </span>
                  <div className="grow">
                    <div className="title">{d.name}</div>
                    <div className="subtitle">Not paired</div>
                  </div>
                  {pairTarget !== d.id ? (
                    <button type="button" className="btn" onClick={() => openPair(d.id)}>
                      Pair
                    </button>
                  ) : (
                    <form
                      className="pairform"
                      onSubmit={(e) => {
                        e.preventDefault();
                        submitPair();
                      }}
                    >
                      <label htmlFor={codeId}>Code shown on {d.name}</label>
                      <div className="pairrow">
                        <input
                          id={codeId}
                          autoFocus
                          inputMode="numeric"
                          autoComplete="one-time-code"
                          maxLength={7}
                          placeholder="000 000"
                          value={code}
                          aria-invalid={!!codeError}
                          aria-describedby={codeError ? codeErrId : undefined}
                          onChange={(e) => setCode(e.target.value)}
                        />
                        <button type="button" className="btn" onClick={() => setPairTarget(null)} disabled={busy}>
                          Cancel
                        </button>
                        <button type="submit" className="btn primary" disabled={busy}>
                          {busy ? "Pairing…" : "Pair"}
                        </button>
                      </div>
                      {codeError && (
                        <p id={codeErrId} className="field-error" role="alert">
                          {codeError}
                        </p>
                      )}
                    </form>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      </section>

      <section aria-labelledby="h-relay">
        <h2 id="h-relay">Different networks</h2>
        <div className="group">
          <div className="row wrap">
            <span className="icon-tile accent" aria-hidden>
              <CloudIcon />
            </span>
            <div className="grow">
              <div className="title">Relay server</div>
              <div className="subtitle">
                <span className={`dot ${state.relay_status === "connected" ? "on" : "off"}`} aria-hidden />
                {{
                  off: "Off. Only devices on this network sync.",
                  connecting: "Connecting…",
                  connected: "Connected. Devices on other networks can sync.",
                  unreachable: "Can't reach the relay. Retrying.",
                }[state.relay_status]}
              </div>
            </div>
            {relayDraft === null && (
              <button type="button" className="btn" onClick={() => setRelayDraft(state.relay_url)}>
                {state.relay_url ? "Edit" : "Set up"}
              </button>
            )}
            {relayDraft !== null && (
              <form
                className="pairform"
                onSubmit={(e) => {
                  e.preventDefault();
                  saveRelay(relayDraft);
                }}
              >
                <label htmlFor={relayId}>Relay address. Leave empty to turn it off.</label>
                <div className="pairrow">
                  <input
                    id={relayId}
                    className="url-input"
                    autoFocus
                    spellCheck={false}
                    autoComplete="off"
                    placeholder="wss://relay.example.com"
                    value={relayDraft}
                    aria-invalid={!!relayError}
                    aria-describedby={relayError ? relayErrId : undefined}
                    onChange={(e) => setRelayDraft(e.target.value)}
                  />
                  <button type="button" className="btn" onClick={() => { setRelayDraft(null); setRelayError(null); }}>
                    Cancel
                  </button>
                  <button type="submit" className="btn primary">
                    Save
                  </button>
                </div>
                {relayError && (
                  <p id={relayErrId} className="field-error" role="alert">
                    {relayError}
                  </p>
                )}
              </form>
            )}
          </div>
        </div>
      </section>

      <section aria-labelledby="h-save">
        <h2 id="h-save">Received files</h2>
        <div className="group">
          {isPhone ? (
            <div className="row">
              <span className="icon-tile accent" aria-hidden>
                <FolderIcon size={18} />
              </span>
              <div className="grow">
                <div className="title">Saved to your phone</div>
                <div className="subtitle wrap-text">Photos and videos go to your gallery (cpy album), other files to Download/cpy.</div>
              </div>
            </div>
          ) : (
          <div className="row folder-row">
            <span className="icon-tile accent" aria-hidden>
              <FolderIcon size={18} />
            </span>
            <div className="grow">
              <div className="title">Save in</div>
              <div className="subtitle folder-path" title={state.received_dir}>
                {state.received_dir}
              </div>
              {!state.received_dir_is_default && (
                <button type="button" className="link-btn" onClick={resetFolder}>
                  Use the default folder
                </button>
              )}
            </div>
            <span className="actions">
              <button type="button" className="btn" onClick={openFolder}>
                Open
              </button>
              <button type="button" className="btn primary" onClick={changeFolder}>
                Change
              </button>
            </span>
          </div>
          )}
        </div>
      </section>

      {!isPhone && (
        <section aria-labelledby="h-startup">
          <h2 id="h-startup">This computer</h2>
          <div className="group">
            <div className="row">
              <div className="grow">
                <div className="title">Open at login</div>
                <div className="subtitle wrap-text">Starts in the tray so sync is always on. Closing the window keeps cpy running there.</div>
              </div>
              <button
                type="button"
                role="switch"
                aria-checked={state.autostart}
                aria-label="Open at login"
                className="switch"
                onClick={() => invoke("set_autostart", { on: !state.autostart }).catch((e) => setNotice({ kind: "err", text: String(e) }))}
              >
                <span className="knob" />
              </button>
            </div>
          </div>
        </section>
      )}

      <section aria-labelledby="h-recent">
        <div className="section-head">
          <h2 id="h-recent">Recent</h2>
          {state.history.length > 0 && (
            <button type="button" className="link-btn" onClick={() => invoke("clear_history")}>
              Clear
            </button>
          )}
        </div>
        <div className="group">
          {state.history.length === 0 ? (
            <p className="row empty">
              <ClipboardIcon size={16} />
              Text, images and files you copy appear here.
            </p>
          ) : (
            <ul>
              {state.history.map((h) => {
                const busyItem = h.status === "transferring";
                const pct = h.total > 0 ? Math.min(100, Math.round((h.done / h.total) * 100)) : 0;
                const canCopy = h.status === "done";
                return (
                  <li key={h.id} className="hist">
                    <button
                      type="button"
                      className="row history"
                      onClick={() => canCopy && copyAgain(h.id)}
                      aria-disabled={!canCopy}
                    >
                      <span className="meta">
                        <span className={`dir ${h.direction}`}>
                          {h.direction === "sent" ? <ArrowUpIcon /> : <ArrowDownIcon />}
                          {h.direction === "sent" ? "Sent" : `From ${h.device}`}
                        </span>
                        <span className={copied === h.id ? "copied" : ""}>
                          {copied === h.id ? (
                            <>
                              <CheckIcon /> Copied
                            </>
                          ) : (
                            timeAgo(h.ts)
                          )}
                        </span>
                      </span>
                      {h.kind === "text" ? (
                        <span className="text">
                          {h.text}
                          {h.truncated ? "…" : ""}
                        </span>
                      ) : (
                        <span className="file-line">
                          <span className="kind-ic" aria-hidden>
                            {h.kind === "image" ? <ImageIcon /> : <FileIcon />}
                          </span>
                          <span className="file-name">{h.text}</span>
                          <span className="file-size">{busyItem ? `${formatBytes(h.done)} of ${formatBytes(h.total)}` : formatBytes(h.total)}</span>
                        </span>
                      )}
                      {busyItem && (
                        <span className="progress" role="progressbar" aria-valuenow={pct} aria-valuemin={0} aria-valuemax={100} aria-label="Transfer progress">
                          <span style={{ transform: `scaleX(${pct / 100})` }} />
                        </span>
                      )}
                      {h.status === "failed" && <span className="item-error">Not delivered</span>}
                      {h.status === "held" && (
                        <span className="item-note">Waiting on the relay. Delivered when the other device comes online (within 24 hours).</span>
                      )}
                      {h.status === "too_large" && h.direction === "sent" && (
                        <span className="item-note">Over 100 MB, so it was not sent automatically.</span>
                      )}
                      {canCopy && <span className="sr-only">Copy again</span>}
                    </button>
                    {h.direction === "sent" && (h.status === "too_large" || (h.status === "failed" && h.kind !== "text")) && (
                      <button type="button" className="btn primary send-now" onClick={() => sendNow(h.id)}>
                        {h.status === "failed" ? "Retry" : "Send now"}
                      </button>
                    )}
                    {h.on_disk && h.status === "done" && !isPhone && (
                      <button
                        type="button"
                        className="icon-btn"
                        aria-label="Show in folder"
                        title="Show in folder"
                        onClick={() => invoke("reveal", { id: h.id }).catch((e) => setNotice({ kind: "err", text: String(e) }))}
                      >
                        <FolderIcon />
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </section>
      {dragging && (
        <div className="drop-overlay" aria-live="polite">
          <div>
            <strong>Drop to send</strong>
            <span>Files of any size go to your paired devices.</span>
          </div>
        </div>
      )}
    </main>
  );
}
