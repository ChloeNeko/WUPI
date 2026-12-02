import { Channel, invoke, isTauri } from "@tauri-apps/api/core";

/**
 * The first-run setup and Settings > Local (src-tauri/src/setup.rs): how WUPI runs its AI, and
 * for the local model, which engine build and which model files.
 */

/** On this PC, on this PC with an online model for narration and tracking, or online only. */
export type Mode = "local" | "both" | "online";
export type Backend = "cuda" | "vulkan" | "cpu";
export type ModelKind = "narrator" | "embed";

export interface SetupItem {
  path: string | null;
  ok: boolean;
  size: number;
}

export interface SetupStatus {
  done: boolean;
  mode: Mode;
  /** The engine build this PC's graphics card wants. */
  gpu: Backend;
  engine: SetupItem;
  narrator: SetupItem;
  embed: SetupItem;
  /** Running from a WUPI folder with its own engine and models (a dev checkout). */
  folder: string | null;
  running: boolean;
  error: string | null;
}

export interface Progress {
  stage: "download" | "unpack";
  part: number;
  parts: number;
  done: number;
  total: number;
}

export const MODES: { id: Mode; label: string }[] = [
  { id: "local", label: "On This PC" },
  { id: "both", label: "PC + Online" },
  { id: "online", label: "Online Only" },
];

export const BACKENDS: { id: Backend; label: string }[] = [
  { id: "cuda", label: "NVIDIA" },
  { id: "vulkan", label: "AMD or Intel" },
  { id: "cpu", label: "No GPU" },
];

export async function setupStatus(): Promise<SetupStatus | null> {
  if (!isTauri()) return null;
  return invoke<SetupStatus>("setup_status").catch(() => null);
}

function channel(on: (p: Progress) => void) {
  const c = new Channel<Progress>();
  c.onmessage = on;
  return c;
}

/** Fetches the engine build for this PC (or the one picked). Rejects with the reason. */
export async function downloadEngine(backend: Backend, on: (p: Progress) => void): Promise<string> {
  return invoke<string>("setup_engine", { backend, on: channel(on) });
}

/** Fetches a model from a link (Hugging Face or a direct address). Rejects with the reason. */
export async function downloadModel(kind: ModelKind, url: string, on: (p: Progress) => void): Promise<string> {
  return invoke<string>("setup_model_link", { kind, url, on: channel(on) });
}

/** Picks a .gguf already on this PC. Null when the picker was closed. */
export async function pickModel(kind: ModelKind): Promise<string | null> {
  return invoke<string | null>("setup_model_pick", { kind });
}

export function cancelDownload() {
  if (isTauri()) void invoke("setup_cancel").catch(() => {});
}

/** Saves the mode (and, with `done`, that the first-run setup is over), then restarts the AI on it. */
export async function applySetup(mode: Mode, done: boolean): Promise<void> {
  if (!isTauri()) return;
  await invoke("setup_save", { mode, done });
  await invoke("ai_reload");
}

/** 19132894048 is "17.8 GB". */
export function bytes(n: number) {
  if (n >= 1024 ** 3) return `${(n / 1024 ** 3).toFixed(1)} GB`;
  if (n >= 1024 ** 2) return `${Math.round(n / 1024 ** 2)} MB`;
  return `${Math.max(n > 0 ? 1 : 0, Math.round(n / 1024))} KB`;
}
