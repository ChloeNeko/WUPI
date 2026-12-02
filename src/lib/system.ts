import { invoke, isTauri } from "@tauri-apps/api/core";

/** Window and app level actions. No ops when running in a plain browser. */

export async function sleep() {
  if (isTauri()) await invoke("app_sleep");
}

export async function restart() {
  if (isTauri()) await invoke("app_restart");
  else window.location.reload();
}

export async function shutdown() {
  if (isTauri()) await invoke("app_quit");
}
