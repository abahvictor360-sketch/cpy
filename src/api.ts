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
