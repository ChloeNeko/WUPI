import { reason, withSavedData } from "@/lib/app/disk";
import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";

/**
 * Updates (src-tauri/src/lib.rs). WUPI looks for a new version when it starts; one found then
 * waits for the player's answer in a popup (shell/UpdatePrompt): install it now (WUPI closes and
 * opens again on it), or have it installed when WUPI closes. While WUPI is open it keeps looking
 * now and then, and one that comes out gets a bubble beside the paw (shell/UpdateAlert). The paw
 * menu's Check for Updates and Settings > About can install one on demand.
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
  /** Waiting for the player's answer in the popup. */
  asking: boolean;
  /** The player opened the popup themselves, from the bubble: it shows whatever Updates is set to. */
  chosen: boolean;
  /** Came out while WUPI was open: the bubble beside the paw. */
  alert: boolean;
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

/** `bun run dev` in a plain browser with ?alert previews the bubble with a made up version. */
export const ALERT_PREVIEW = import.meta.env.DEV && !isTauri() && typeof location !== "undefined" && /[?&]alert\b/.test(location.search);

let state: UpdateState = { phase: "idle", version: null, notes: "", done: 0, total: 0, error: null, asking: false, chosen: false, alert: false, onClose: false };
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
      tell(found.version);
      set({ phase: "available", version: found.version, notes: found.notes, onClose, asking: launch && !onClose, chosen: false, alert: false });
      return;
    }
    set({ phase: "latest", asking: false, onClose: false });
  }
  // "Up to Date" lingers a moment, then the menu says Check for Updates again.
  latestTimer = window.setTimeout(() => state.phase === "latest" && set({ phase: "idle" }), 4000);
}

/** The last version the player was told about, so each gets one popup or bubble, not one an hour. */
const TOLD_KEY = "wupi.update.told";
const told = () => {
  try {
    return localStorage.getItem(TOLD_KEY);
  } catch {
    return null;
  }
};
function tell(version: string) {
  try {
    localStorage.setItem(TOLD_KEY, version);
  } catch {
    /* storage unavailable: it's told again next time */
  }
}

/**
 * Looks for a newer WUPI while this one is open, without showing that it does. One the player
 * hasn't been told about yet gets the bubble beside the paw.
 */
export async function lookForUpdate(): Promise<void> {
  // Something is already going on with an update, or one is set to go in on closing.
  const settled = () => (state.phase === "idle" || state.phase === "latest" || state.phase === "available") && !state.asking && !state.onClose;
  if (!settled()) return;
  if (ALERT_PREVIEW) return set({ phase: "available", version: "9.9.9", notes: "", alert: true });
  if (!isTauri()) return;
  const found = await invoke<Found | null>("app_update_check").catch(() => null);
  if (!found || !settled()) return;
  const alert = told() !== found.version;
  tell(found.version);
  set({ phase: "available", version: found.version, notes: found.notes, error: null, alert: alert || (state.alert && state.version === found.version) });
}

/** The bubble was clicked: the choice of when to install it. */
export function openUpdate() {
  set({ alert: false, asking: true, chosen: true });
}

/** Puts the bubble away; the update waits in the paw menu. */
export function dismissAlert() {
  set({ alert: false });
}

/** Downloads and installs the update found. WUPI closes and opens again on the new version. */
export async function installUpdate(): Promise<void> {
  if (!isTauri() || state.phase === "downloading" || state.phase === "installing") return;
  set({ phase: "downloading", done: 0, total: 0, error: null, asking: false, alert: false });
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
  set({ asking: false, chosen: false, alert: false, onClose: true });
}

/** Closes the popup without an answer; the update waits in the paw menu. */
export function dismissPrompt() {
  set({ asking: false, chosen: false });
}

/** Puts a failed update away; it's offered again from the paw menu. */
export function dismissUpdate() {
  set({ phase: state.version ? "available" : "idle", error: null });
}
