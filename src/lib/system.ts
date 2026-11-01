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

export type UpdateResult = { available: false } | { available: true; version: string };

/**
 * TODO: wire up tauri-plugin-updater once there is an update endpoint and signing key.
 * Until then there is nothing to fetch, so this always reports no update.
 */
export async function checkForUpdates(): Promise<UpdateResult> {
  await new Promise((r) => setTimeout(r, 1100));
  return { available: false };
}
