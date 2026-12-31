import { invoke, isTauri } from "@tauri-apps/api/core";
import { reason, withSavedData } from "@/lib/app/disk";

/** Window and app level actions. No ops when running in a plain browser. */

export async function sleep() {
  if (isTauri()) await invoke("app_sleep");
}

/** Closing or restarting, from the moment it's asked for until it's called off. */
let leaving = false;

/** Saves everything, then goes. What can't be saved never traps the player: they're asked whether
 *  to go anyway (lib.rs ask_to_close). */
async function leave(command: "app_quit" | "app_restart") {
  if (leaving) return;
  leaving = true;
  try {
    await withSavedData(() => invoke(command), () => true, 5000, true);
  } catch (e) {
    leaving = false;
    await invoke("app_close_ask", { why: reason(e), restart: command === "app_restart" });
  }
}

export async function restart() {
  if (!isTauri()) return window.location.reload();
  await leave("app_restart");
}

export async function shutdown() {
  if (isTauri()) await leave("app_quit");
}

/** The window's close button or the tray's Shutdown (lib.rs request_shutdown). Answered first, so
 *  WUPI knows the page is alive; one that comes while already leaving isn't, and WUPI asks the
 *  player itself if that takes too long. */
export async function closeAsked() {
  if (leaving) return;
  await invoke("app_close_heard");
  await shutdown();
}
