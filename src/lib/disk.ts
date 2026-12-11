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
  return (list: T[]) => {
    const now = new Map<string, string>();
    for (const x of list) if (seen.get(x.id) !== x) now.set(x.id, JSON.stringify(x));
    const ids = new Set(list.map((x) => x.id));
    const puts = list.filter((x) => now.has(x.id) && written.get(x.id) !== now.get(x.id));
    const gone = [...written.keys()].filter((id) => !ids.has(id));
    for (const x of list) seen.set(x.id, x);
    for (const x of puts) written.set(x.id, now.get(x.id)!);
    for (const id of gone) {
      written.delete(id);
      seen.delete(id);
    }
    if (!puts.length && !gone.length) return;
    queue = queue.then(async () => {
      try {
        for (const item of puts) await invoke("store_put", { kind, item });
        for (const id of gone) await invoke("store_delete", { kind, id });
      } catch (e) {
        // Written again with the next change.
        for (const item of puts) if (written.get(item.id) === now.get(item.id)) {
          written.delete(item.id);
          seen.delete(item.id);
        }
        onError(e);
      }
    });
  };
}
