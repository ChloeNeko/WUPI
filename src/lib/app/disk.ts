import { invoke, isTauri } from "@tauri-apps/api/core";
import { get, set } from "idb-keyval";

/**
 * The library on disk, in the WUPI folder's Data (storage.rs): Cards, Codex, Player, and each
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

// Keep the newest snapshot until the backend acknowledges it.
const writing = new Set<{ drain: () => Promise<void>; resume: () => void }>();
const beforeSave = new Set<(closing: boolean) => void>();
let revision = 0;
let held = false;
let saving = false;

/** `save` hands over what a screen hasn't saved yet. It may throw to put the operation off, but
 * never when WUPI is `closing`: then it saves what it can. */
export function beforeFlush(save: (closing: boolean) => void) {
  beforeSave.add(save);
  return () => { beforeSave.delete(save); };
}

/** What went wrong, in words for the player. The backend's errors are plain text already. */
export function reason(e: unknown): string {
  const why = e instanceof Error ? e.message : String(e);
  return why.charAt(0).toUpperCase() + why.slice(1);
}

export function saveQueue<T>(persist: (value: T) => Promise<void>, onError: (e: unknown) => void) {
  let pending: { value: T } | undefined;
  let queue: Promise<void> = Promise.resolve();
  let active = false;
  function resume() {
    if (held || active || !pending) return;
    active = true;
    queue = Promise.resolve().then(async () => {
      try {
        while (pending) {
          const snapshot = pending;
          pending = undefined;
          try {
            await persist(snapshot.value);
          } catch (e) {
            onError(e);
            if (!pending) {
              pending = snapshot;
              throw e;
            }
          }
        }
      } finally {
        active = false;
      }
    });
    // Background errors are reported immediately. The next barrier also sees the failure.
    void queue.catch(() => {});
  }
  writing.add({ resume, drain: () => queue });
  return (value: T) => {
    pending = { value };
    revision++;
    resume();
  };
}

/** Once everything handed over so far has been written, or has failed to be. */
export async function written(): Promise<void> {
  await Promise.allSettled([...writing].map((w) => w.drain()));
}

/** Freeze the UI, drain every revision including those submitted while waiting,
 * and hold new writes across the disk operation. Resume on cancellation or failure. */
export async function withSavedData<T>(run: () => Promise<T>, leaving: (result: T) => boolean = () => false, limit = 5000, closing = false): Promise<T> {
  if (saving) throw new Error("Another save or update is in progress.");
  saving = true;
  const wasInert = document.body.inert;
  document.body.inert = true;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let keep = false;
  try {
    for (const save of beforeSave) save(closing);
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error("Saving is taking too long. Please try again.")), limit);
    });
    let seen;
    do {
      seen = revision;
      await Promise.race([Promise.all([...writing].map((w) => w.drain())), timeout]);
    } while (revision !== seen);
    clearTimeout(timer);
    held = true;
    const result = await run();
    keep = leaving(result);
    return result;
  } finally {
    clearTimeout(timer);
    if (!keep) {
      saving = held = false;
      document.body.inert = wasInert;
      for (const w of writing) w.resume();
    }
  }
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
  return saveQueue<T[]>(async (list) => {
    const desired = new Map(list.map((x) => [x.id, x]));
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
  }, onError);
}
