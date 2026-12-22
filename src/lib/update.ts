import { reason, withSavedData } from "./disk";
import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";

/**
 * Updates (src-tauri/src/update.rs). WUPI looks for a new version when it starts; one found then
 * waits for the player's answer in a popup (shell/UpdatePrompt): install it now (WUPI closes and
 * opens again on it), or have it installed when WUPI closes. The paw menu's Check for Updates and
 * Settings > About can install one on demand.
 */

export type UpdatePhase = "idle" | "checking" | "latest" | "available" | "downloading" | "installing" | "failed";

export interface UpdateState {
  phase: UpdatePhase;
  /** The new version, once one was found. */
  version: string | null;
  notes: string;
  done: number;
  total: number;
  error: string | null;
  /** Found at launch and waiting for the player's answer. */
  asking: boolean;
  /** Set to install when WUPI closes. */
  onClose: boolean;
}

interface Found {
  version: string;
  notes: string;
}

interface Progress {
  stage: "download" | "install";
  done: number;
  total: number;
}

const PREVIEW = import.meta.env.DEV && !isTauri() && typeof location !== "undefined" && /[?&]update\b/.test(location.search);

let state: UpdateState = { phase: "idle", version: null, notes: "", done: 0, total: 0, error: null, asking: false, onClose: false };
const listeners = new Set<() => void>();
let latestTimer = 0;

function set(patch: Partial<UpdateState>) {
  state = { ...state, ...patch };
  listeners.forEach((l) => l());
}

export function useUpdate(): UpdateState {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => state,
  );
}

/**
 * Asks GitHub for a newer WUPI. At `launch`, one that's found asks the player what to do (the
 * popup); otherwise it waits as "available" for the player to start it.
 */
export async function checkForUpdates(launch: boolean): Promise<void> {
  if (state.phase === "checking" || state.phase === "downloading" || state.phase === "installing") return;
  window.clearTimeout(latestTimer);
  if (!isTauri()) {
    set({ phase: "checking" });
    await new Promise((r) => setTimeout(r, 900));
    // `bun run dev` in a plain browser with ?update previews the popup with a made up version.
    if (PREVIEW) {
      set({ phase: "available", version: "9.9.9", notes: "Faster stories and a new sky.", asking: launch });
      return;
    }
    set({ phase: "latest" });
  } else {
    set({ phase: "checking", error: null });
    const found = await invoke<Found | null>("app_update_check").catch(() => null);
    if (found) {
      // Only the same version stays set for closing; a newer one is asked about again.
      const onClose = state.onClose && state.version === found.version;
      set({ phase: "available", version: found.version, notes: found.notes, onClose, asking: launch && !onClose });
      return;
    }
    set({ phase: "latest", asking: false, onClose: false });
  }
  // "Up to Date" lingers a moment, then the menu says Check for Updates again.
  latestTimer = window.setTimeout(() => state.phase === "latest" && set({ phase: "idle" }), 4000);
}

/** Downloads and installs the update found. WUPI closes and opens again on the new version. */
export async function installUpdate(): Promise<void> {
  if (!isTauri() || state.phase === "downloading" || state.phase === "installing") return;
  set({ phase: "downloading", done: 0, total: 0, error: null, asking: false });
  const on = new Channel<Progress>();
  on.onmessage = (p) => set({ phase: p.stage === "install" ? "installing" : "downloading", done: p.done, total: p.total });
  try {
    await withSavedData(() => invoke("app_update_install", { on }), () => true);
  } catch (e) {
    set({ phase: "failed", error: reason(e) });
  }
}

/**
 * Has the update found installed when WUPI closes (Shutdown, the tray's Shutdown, or Restart,
 * which opens the new version). Its download starts in the background now. Rejects when it
 * can't be set (the update is gone).
 */
export async function installOnClose(): Promise<void> {
  if (isTauri()) await invoke("app_update_on_exit", { on: true });
  set({ asking: false, onClose: true });
}

/** Closes the launch popup without an answer; the update waits in the paw menu. */
export function dismissPrompt() {
  set({ asking: false });
}

/** Puts a failed update away; it's offered again from the paw menu. */
export function dismissUpdate() {
  set({ phase: state.version ? "available" : "idle", error: null });
}
