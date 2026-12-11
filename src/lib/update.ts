import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";

/**
 * Updates (src-tauri/src/update.rs), the way Steam and Discord do them: WUPI looks for a new
 * version when it starts and, when there's one, downloads and installs it straight away, then
 * opens again on it. The paw menu's Check for Updates does the same on demand.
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

let state: UpdateState = { phase: "idle", version: null, notes: "", done: 0, total: 0, error: null };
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
 * Asks GitHub for a newer WUPI. With `install`, one that's found is installed right away (at
 * launch); otherwise it waits as "available" for the user to start it.
 */
export async function checkForUpdates(install: boolean): Promise<void> {
  if (state.phase === "checking" || state.phase === "downloading" || state.phase === "installing") return;
  window.clearTimeout(latestTimer);
  if (!isTauri()) {
    set({ phase: "checking" });
    await new Promise((r) => setTimeout(r, 900));
    set({ phase: "latest" });
  } else {
    set({ phase: "checking", error: null });
    const found = await invoke<Found | null>("app_update_check").catch(() => null);
    if (found) {
      set({ phase: "available", version: found.version, notes: found.notes });
      if (install) void installUpdate();
      return;
    }
    set({ phase: "latest" });
  }
  // "Up to Date" lingers a moment, then the menu says Check for Updates again.
  latestTimer = window.setTimeout(() => state.phase === "latest" && set({ phase: "idle" }), 4000);
}

/** Downloads and installs the update found. WUPI closes and opens again on the new version. */
export async function installUpdate(): Promise<void> {
  if (!isTauri() || state.phase === "downloading" || state.phase === "installing") return;
  set({ phase: "downloading", done: 0, total: 0, error: null });
  const on = new Channel<Progress>();
  on.onmessage = (p) => set({ phase: p.stage === "install" ? "installing" : "downloading", done: p.done, total: p.total });
  try {
    await invoke("app_update_install", { on });
  } catch (e) {
    const why = String(e);
    set({ phase: "failed", error: why.charAt(0).toUpperCase() + why.slice(1) });
  }
}

/** Puts a failed update away; it's offered again from the paw menu. */
export function dismissUpdate() {
  set({ phase: state.version ? "available" : "idle", error: null });
}
