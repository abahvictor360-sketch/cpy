// Thin wrapper over Tauri IPC. In a plain browser (vite dev without Tauri)
// it serves mock data so the UI can be previewed and styled.
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen as tauriListen } from "@tauri-apps/api/event";

const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (inTauri) return tauriInvoke<T>(cmd, args);
  const { mockInvoke } = await import("./mock");
  return mockInvoke(cmd, args) as T;
}

export async function listen(event: string, cb: () => void): Promise<() => void> {
  if (inTauri) return tauriListen(event, cb);
  return () => {};
}

export type DropState = "over" | "leave" | { paths: string[] };

/// Files dragged onto the window. No-op in the browser preview.
export async function onFileDrop(cb: (e: DropState) => void): Promise<() => void> {
  if (!inTauri) return () => {};
  const { getCurrentWebview } = await import("@tauri-apps/api/webview");
  return getCurrentWebview().onDragDropEvent((ev) => {
    const p = ev.payload;
    if (p.type === "enter" || p.type === "over") cb("over");
    else if (p.type === "leave") cb("leave");
    else if (p.type === "drop") cb({ paths: p.paths });
  });
}

/// Ask the user for a folder. Returns null if cancelled (or in the browser preview).
export async function pickFolder(current?: string): Promise<string | null> {
  if (!inTauri) return null;
  const { open } = await import("@tauri-apps/plugin-dialog");
  const r = await open({ directory: true, multiple: false, defaultPath: current, title: "Save received files in" });
  return typeof r === "string" ? r : null;
}

/// Events from the phone's native side ("focus", "shared"). No-op elsewhere.
export async function onNativeEvent(event: string, cb: (payload: Record<string, unknown>) => void): Promise<() => void> {
  if (!inTauri) return () => {};
  const { addPluginListener } = await import("@tauri-apps/api/core");
  const l = await addPluginListener("cpy", event, (p: Record<string, unknown>) => cb(p ?? {}));
  return () => {
    l.unregister();
  };
}

/// Phone: scan a QR code with the camera. Returns its text, or null if cancelled.
export async function scanQr(): Promise<string | null> {
  if (!inTauri) return null;
  const bs = await import("@tauri-apps/plugin-barcode-scanner");
  let perm = await bs.checkPermissions();
  if (perm !== "granted") perm = await bs.requestPermissions();
  if (perm !== "granted") throw new Error("cpy needs the camera to scan the code. Allow it in Settings, or enter the code by hand.");
  const r = await bs.scan({ windowed: false, formats: [bs.Format.QRCode] });
  return r?.content ?? null;
}

export type UpdateInfo = { version: string; install: (onProgress: (pct: number) => void) => Promise<void> };

/// Desktop: look for a newer release on GitHub. Null if none, offline, or in the preview.
export async function checkUpdate(): Promise<UpdateInfo | null> {
  if (!inTauri) return null;
  try {
    const { check } = await import("@tauri-apps/plugin-updater");
    const u = await check();
    if (!u) return null;
    return {
      version: u.version,
      install: async (onProgress) => {
        let total = 0;
        let got = 0;
        await u.downloadAndInstall((ev) => {
          if (ev.event === "Started") total = ev.data.contentLength ?? 0;
          if (ev.event === "Progress") {
            got += ev.data.chunkLength;
            if (total) onProgress(Math.round((got / total) * 100));
          }
        });
        const { relaunch } = await import("@tauri-apps/plugin-process");
        await relaunch();
      },
    };
  } catch {
    return null;
  }
}
