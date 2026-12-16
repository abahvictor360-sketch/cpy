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
