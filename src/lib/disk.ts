import { invoke, isTauri } from "@tauri-apps/api/core";
import { get, set } from "idb-keyval";

/**
 * The library on disk, in the WUPI folder's Data (store.rs): Cards, Codex, Player, and each
 * story's chat in its Saves folder. The browser preview has no disk and keeps IndexedDB.
 */

export type Kind = "cards" | "codex" | "players" | "chats";

/** Where older versions kept each kind, inside the WebView. */
export const OLD_KEYS: Record<Kind, string> = {
  cards: "wupi.cards.v1",
  codex: "wupi.codex.v1",
  players: "wupi.players.v1",
  chats: "wupi.chats.v1",
};

export const onDisk = () => isTauri();

let importing: Promise<void> | null = null;

/**
 * Once: copies what older versions kept in the WebView into Data's folders. The old copy is
 * left where it is. Anything already on disk with the same id stays as it is.
 */
function importOnce(): Promise<void> {
  importing ??= (async () => {
    if (await invoke<boolean>("setup_imported", { done: false })) return;
    for (const kind of Object.keys(OLD_KEYS) as Kind[]) {
      const old = (await get<{ id: string }[]>(OLD_KEYS[kind])) ?? [];
      const have = new Set((await invoke<{ id: string }[]>("store_list", { kind })).map((x) => x.id));
      for (const item of old) if (item?.id && !have.has(item.id)) await invoke("store_put", { kind, item });
    }
    await invoke("setup_imported", { done: true });
  })();
  // A failed import is tried again on the next read.
  importing.catch(() => (importing = null));
  return importing;
}

/** Every item of a kind. */
export async function readAll<T>(kind: Kind): Promise<T[]> {
  if (!onDisk()) return (await get<T[]>(OLD_KEYS[kind])) ?? [];
  await importOnce();
  return invoke<T[]>("store_list", { kind });
}

/** The newest write of each list, done or not. */
const writing = new Set<() => Promise<void>>();
let held = false;

/** Waits for every change made so far to reach the disk, but never long enough to hang on. */
export async function flushWrites(limit = 5000): Promise<void> {
  // A change made this instant is handed to its writer after the next render.
  await new Promise((r) => setTimeout(r, 50));
  await Promise.race([Promise.all([...writing].map((w) => w())), new Promise((r) => setTimeout(r, limit))]);
}

/** Nothing more is written from this page: what's on disk is newer than what it holds, and it's
 *  about to read it all again. */
export function stopWrites() {
  held = true;
}

/**
 * Saves a whole list as it changes, writing only the items that changed and removing the ones
 * that are gone. `start` is the list as it was read, so nothing is written back for nothing.
 * Writes happen one after another, in order.
 */
export function writer<T extends { id: string }>(kind: Kind, start: T[], onError: (e: unknown) => void) {
  if (!onDisk()) return (list: T[]) => void set(OLD_KEYS[kind], list).catch(onError);
  const written = new Map(start.map((x) => [x.id, JSON.stringify(x)]));
  // The object each item was last seen as: one the app didn't touch isn't read again.
  const seen = new Map(start.map((x) => [x.id, x]));
  let queue = Promise.resolve();
  writing.add(() => queue);
  return (list: T[]) => {
    // Diff against acknowledged writes inside the worker. A failed batch may have
    // saved only some items, and a later snapshot may already be waiting.
    const desired = new Map(list.map((x) => [x.id, x]));
    queue = queue.then(async () => {
      if (held) return;
      try {
        for (const [id, item] of desired) {
          if (seen.get(id) === item) continue;
          const text = JSON.stringify(item);
          if (written.get(id) !== text) {
            await invoke("store_put", { kind, item });
            written.set(id, text);
          }
          seen.set(id, item);
        }
        for (const id of written.keys()) {
          if (desired.has(id)) continue;
          await invoke("store_delete", { kind, id });
          written.delete(id);
          seen.delete(id);
        }
      } catch (e) {
        onError(e);
      }
    });
  };
}
