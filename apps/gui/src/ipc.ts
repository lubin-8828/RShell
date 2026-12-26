import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { EventFrame, ObserverCommand, StartupInfo } from "./types";

export async function ipcRequest<T = any>(op: string, params: Record<string, unknown> = {}): Promise<T> {
  return await invoke<T>("ipc_request", { op, params });
}

export async function getStartupInfo(): Promise<StartupInfo> {
  return await invoke<StartupInfo>("startup_info");
}

export async function closeObserver(): Promise<void> {
  await invoke("close_observer");
}

export async function reconnectIpc(): Promise<void> {
  await invoke("reconnect_ipc");
}

export async function closeWindow(): Promise<void> {
  await invoke("close_window");
}

export async function openNewMainWindow(): Promise<void> {
  await invoke("open_new_main_window");
}

export async function detachSessionWindow(sessionId: string): Promise<void> {
  await invoke("detach_session_window", { sessionId });
}

export interface DragProbe {
  cursor_x: number;
  cursor_y: number;
  hwnd: string;
  button_down: boolean;
  local_x: number;
  local_y: number;
}

export async function dragProbe(): Promise<DragProbe> {
  return await invoke<DragProbe>("drag_probe");
}

export async function detachSessionWindowAt(sessionId: string, cursorX: number, cursorY: number): Promise<void> {
  await invoke("detach_session_window_at", { sessionId, cursorX, cursorY });
}

export async function onWindowCloseRequest(cb: () => void): Promise<UnlistenFn> {
  return await listen("window:close-request", () => cb());
}

export async function onIpcEvent(cb: (ev: EventFrame) => void): Promise<UnlistenFn> {
  return await listen<EventFrame>("ipc:event", (e) => cb(e.payload));
}

export async function onObserverCommand(cb: (cmd: ObserverCommand) => void): Promise<UnlistenFn> {
  return await listen<ObserverCommand>("observer:command", (e) => cb(e.payload));
}

export async function onCloseRequest(cb: () => void): Promise<UnlistenFn> {
  return await listen("observer:close-request", () => cb());
}

export async function onDisconnected(cb: () => void): Promise<UnlistenFn> {
  return await listen("ipc:disconnected", () => cb());
}

export async function onReconnected(cb: () => void): Promise<UnlistenFn> {
  return await listen("ipc:reconnected", () => cb());
}

export async function cancelClose(): Promise<void> {
  await invoke("cancel_close");
}

export async function hideMainWindow(): Promise<void> {
  await invoke("hide_main_window");
}

export async function showMainWindow(): Promise<void> {
  await invoke("show_main_window");
}

export async function toggleObserverFullscreen(): Promise<boolean> {
  return await invoke<boolean>("toggle_observer_fullscreen");
}

export async function onTrayCommand(cb: (cmd: string) => void): Promise<UnlistenFn> {
  return await listen<string>("tray:command", (e) => cb(String(e.payload)));
}
