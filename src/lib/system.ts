import { invoke, isTauri } from "@tauri-apps/api/core";
import { flushWrites } from "@/lib/disk";

/** Window and app level actions. No ops when running in a plain browser. */

export async function sleep() {
  if (isTauri()) await invoke("app_sleep");
}

export async function restart() {
  if (!isTauri()) return window.location.reload();
  await flushWrites();
  await invoke("app_restart");
}

export async function shutdown() {
  if (!isTauri()) return;
  await flushWrites();
  await invoke("app_quit");
}
