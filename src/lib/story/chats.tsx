import { invoke } from "@tauri-apps/api/core";
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { Card, PlayerCard } from "@/lib/cards/cards";
import { fillNames, smartQuotes } from "@/lib/story/chatText";
import { onDisk, readAll, writer, written } from "@/lib/app/disk";
import { storyBinned, storyErased } from "@/lib/story/narrator";

/**
 * Stories in progress. Every chat is a save: it updates as you play. Each is a chat.json in its
 * story's folder in the WUPI folder's Data\Saves, beside its world (disk.ts). A deleted one waits
 * in the bin, its folder kept as it is, until it's restored or its days are up (storage.rs).
 */

export type ChatRole = "narrator" | "player";

export interface ChatMessage {
  id: string;
  role: ChatRole;
  /** Every version of this message. Rerolls add one, the cycler moves between them. */
  versions: string[];
  /** The version on screen. */
  current: number;
  /** The card's introduction that opened the story. Its versions are the card's introductions. */
  intro?: boolean;
  /** Choices made for each version, keyed by versionKey(text), so cycling back doesn't regenerate them. */
  choices?: Record<string, string[]>;
  /** The epilogue written after the player died and gave up, or after an ending. The story is over from here. */
  epilogue?: boolean;
  /** That epilogue closes a story that reached one of its endings. */
  finale?: boolean;
  /** Sent after the epilogue, outside the story. */
  afterword?: boolean;
  /** The first message of a New Life. */
  opening?: boolean;
  /** Quick Play's first message in stories from 0.6.0 or older, which had a card written from it:
   *  it stays on screen, but no AI reads it as part of the story. */
  premise?: boolean;
  /** A player message's nudge: what the player asked of this turn from outside the story. */
  nudge?: string;
  /** A player message's cue: who they picked to answer it, in that order (the portraits beside
   *  the message box). A cue with no words is the player passing the moment to them. */
  cue?: string[];
}

/** The most nudges kept at once (the backend reads no more than this). */
export const MAX_KEPT_NUDGES = 4;

/** The life before this one, for a story started with New Life. */
export interface Legacy {
  /** The story the last hero died in. */
  fromChat: string;
  previousName: string;
  epilogue: string;
  /** How long ago they died, in words: "3 years". */
  elapsed: string;
  /** The first message a Quick Play world grew from. */
  began?: string;
}

/** Short stable key for one version of a message. */
export function versionKey(text: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(36);
}

export interface Chat {
  id: string;
  cardId: string;
  /** The Player Card played as, or null to play as the profile name. */
  playerId: string | null;
  messages: ChatMessage[];
  /** A Character's story set in a World or Scenario: that card's id. Kept by the story itself, so
   *  one already under way never changes worlds because its character's card did. */
  setting?: string;
  /** Characters brought into this story alone, by card id, wherever else they belong. */
  guests?: string[];
  /** What a guest's card says in this story alone, by card id, when it was changed to fit it. */
  fitted?: Record<string, string>;
  /** Set when this story is a New Life after a previous hero died. */
  legacy?: Legacy;
  /** The ending the player chose to play on past. */
  endingSeen?: string;
  /** The choices drawer is open in this story. New stories start with it closed. */
  choicesOpen?: boolean;
  /** Nudges waiting for the player's next message, which carries them all. */
  nudges?: string[];
  /** Nudges the player keeps, sent with every turn until cleared, oldest first. */
  kept?: string[];
  /** Set when this story was branched off another: that story, and the moment it was
   *  branched at ("Day 3, 14:05"), if it had a world by then. */
  branch?: { from: string; time?: string };
  /** Words for the message box when the story opens: the move a branch was made at. */
  draft?: string;
  /** The picture behind this story, as a data URL; null for none even though the card has one.
   *  Left out, the story uses its card's background, if any. */
  background?: string | null;
  createdAt: number;
  updatedAt: number;
}

/** How long a deleted story can be brought back, in days (storage.rs, BIN_DAYS). */
export const BIN_DAYS = 30;

/** A deleted story in the bin. */
export interface Binned {
  id: string;
  cardId: string;
  playerId: string | null;
  deletedAt: number;
}

export function messageText(m: ChatMessage): string {
  return m.versions[m.current] ?? "";
}

/** Same message with the version on screen replaced. */
export function withText(m: ChatMessage, text: string): ChatMessage {
  const versions = m.versions.slice();
  versions[m.current] = text;
  return { ...m, versions };
}

/** `userName` is who plays when there's no Player Card: the Name in Settings, or Traveler.
 *  `setting` is the World or Scenario a character is in (settingOf). */
export function newChat(card: Card, player: PlayerCard | null, userName = "Traveler", setting: Card | null = null): Chat {
  const now = Date.now();
  const who = player?.name.trim() || userName.trim() || "Traveler";
  const intros = card.introductions
    .map((t) => fillNames(t, card.name.trim(), who).trim())
    .filter(Boolean)
    .map(smartQuotes);
  return {
    id: crypto.randomUUID(),
    cardId: card.id,
    playerId: player?.id ?? null,
    ...(setting ? { setting: setting.id } : {}),
    messages: intros.length ? [{ id: crypto.randomUUID(), role: "narrator", versions: intros, current: 0, intro: true }] : [],
    createdAt: now,
    updatedAt: now,
  };
}

/** This character's stories that could go on in that World or Scenario, newest first: played at
 *  least once, not over, and not set there already. */
export function storiesToBring(chats: Chat[], characterId: string, settingId: string): Chat[] {
  return chats
    .filter((c) => c.cardId === characterId && c.setting !== settingId && c.messages.some((m) => m.role === "player") && !c.messages.some((m) => m.epilogue))
    .sort((a, b) => b.updatedAt - a.updatedAt);
}

/** The same story as a new save, going on in a World or Scenario. Its messages keep their ids:
 *  the copied world and notes know them by those (ai_bring_story). `replot`: it left or entered
 *  a Scenario, so an ending played on past before is no longer the one it could reach. */
export function broughtInto(chat: Chat, id: string, settingId: string, replot = false): Chat {
  const now = Date.now();
  return { ...chat, id, setting: settingId, createdAt: now, updatedAt: now, ...(replot ? { endingSeen: undefined } : {}) };
}

/** Where a branch made at message `i` picks the story up: after a reply, or before a move of the
 *  player's, so another can be tried. Null where there's nothing to branch: outside the story
 *  (after the epilogue, Quick Play's premise), or before its first message. */
export function branchCut(messages: ChatMessage[], i: number): number | null {
  const m = messages[i];
  if (!m || m.epilogue || m.afterword || m.premise) return null;
  const cut = m.role === "narrator" ? i + 1 : i;
  return messages.slice(0, cut).some((x) => !x.premise) ? cut : null;
}

/** The same story as a new save, up to `cut`. Its messages keep their ids, as in `broughtInto`
 *  (ai_branch_story). `move` is the player's own that it was branched at: `words`, or its own,
 *  wait in the message box, and its nudge waits with them. */
export function branchedAt(chat: Chat, id: string, cut: number, time?: string, move?: ChatMessage, words?: string): Chat {
  const now = Date.now();
  const draft = words ?? (move ? messageText(move) : "");
  return {
    ...chat,
    id,
    messages: chat.messages.slice(0, cut),
    branch: { from: chat.id, time },
    draft: draft.trim() ? draft : undefined,
    nudges: move?.nudge ? [move.nudge] : undefined,
    createdAt: now,
    updatedAt: now,
  };
}

/** Drops empty versions left behind by a reply that never finished. */
function tidy(chat: Chat): Chat {
  const messages: ChatMessage[] = [];
  for (const m of chat.messages) {
    const shown = messageText(m);
    const versions = m.versions.filter((v) => v.trim());
    if (!versions.length) {
      // A cue with no words is the player passing the moment to who they picked: it stays.
      if (m.role === "player" && m.cue?.length) messages.push({ ...m, versions: [""], current: 0 });
      continue;
    }
    const current = Math.max(0, versions.indexOf(shown));
    messages.push({ ...m, versions, current: shown.trim() ? current : versions.length - 1 });
  }
  return { ...chat, messages };
}

interface ChatsCtx {
  ready: boolean;
  /** The stories couldn't be read: nothing saves until a retry works. */
  failed: boolean;
  retry: () => void;
  chats: Chat[];
  saveChat: (chat: Chat) => void;
  /** Moves a story to the bin. */
  deleteChat: (id: string) => void;
  /** The bin, newest first, and whether it has been read. */
  bin: Binned[];
  binRead: boolean;
  /** Brings a story in the bin back as it was. Throws when it can't. */
  restoreChat: (id: string) => Promise<void>;
  /** Removes a story in the bin for good. */
  eraseChat: (id: string) => void;
}

const Ctx = createContext<ChatsCtx | null>(null);

export function ChatsProvider({ children }: { children: ReactNode }) {
  const [ready, setReady] = useState(false);
  const [chats, setChats] = useState<Chat[]>([]);
  // Written back only once they loaded: after a failed read the list is empty, and saving it
  // would wipe every story.
  const [loaded, setLoaded] = useState(false);
  const write = useRef<((l: Chat[]) => void) | null>(null);
  // Stories deleted this session. A story screen closing a moment later (WUPI deleting the open
  // story) saves its last state on the way out, and that must not bring it back.
  const deleted = useRef(new Set<string>());
  const [bin, setBin] = useState<Binned[]>([]);
  const [binRead, setBinRead] = useState(false);
  // The engine letting go of each story deleted this session: done before it's restored or erased.
  const letGo = useRef(new Map<string, Promise<void>>());
  // The browser preview has no disk: its bin is only here.
  const kept = useRef(new Map<string, Chat>());
  const latest = useRef(chats);
  latest.current = chats;
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const retry = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    let alive = true;
    setFailed(false);
    readAll<Chat>("chats")
      .then((c) => {
        if (!alive) return;
        // Most recently played first, as they were kept before they were files.
        const list = onDisk() ? c.slice().sort((a, b) => (b.updatedAt ?? 0) - (a.updatedAt ?? 0)) : c;
        write.current = writer("chats", list, (e) => console.error("stories couldn't be saved", e));
        setChats(list);
        setLoaded(true);
      })
      .catch((e) => {
        console.error("stories couldn't be read, so nothing will be saved until they can be", e);
        if (alive) setFailed(true);
      })
      .finally(() => alive && setReady(true));
    return () => {
      alive = false;
    };
  }, [attempt]);

  useLayoutEffect(() => {
    if (loaded) write.current?.(chats);
  }, [chats, loaded]);

  useEffect(() => {
    if (!onDisk()) return setBinRead(true);
    let alive = true;
    invoke<Binned[]>("store_bin")
      .then((found) => {
        if (!alive) return;
        setBin((b) => [...b, ...found.filter((x) => !b.some((y) => y.id === x.id))]);
        setBinRead(true);
      })
      .catch((e) => console.error("the bin couldn't be read", e));
    return () => {
      alive = false;
    };
  }, []);

  const saveChat = useCallback((chat: Chat) => {
    if (deleted.current.has(chat.id)) return;
    const next = { ...tidy(chat), updatedAt: Date.now() };
    setChats((list) => [next, ...list.filter((c) => c.id !== chat.id)]);
  }, []);
  const deleteChat = useCallback((id: string) => {
    const chat = latest.current.find((c) => c.id === id);
    if (!chat || deleted.current.has(id)) return;
    deleted.current.add(id);
    if (!onDisk()) kept.current.set(id, chat);
    setChats((list) => list.filter((c) => c.id !== id));
    setBin((b) => [{ id, cardId: chat.cardId, playerId: chat.playerId, deletedAt: Date.now() }, ...b.filter((x) => x.id !== id)]);
    letGo.current.set(
      id,
      storyBinned(id).catch((e) => console.error("the engine couldn't let go of a deleted story", e)),
    );
  }, []);
  const restoreChat = useCallback(async (id: string) => {
    await Promise.all([written(), letGo.current.get(id)]);
    const chat = onDisk() ? await invoke<Chat>("store_restore", { id }) : kept.current.get(id);
    if (!chat) throw new Error("That story isn't in the bin anymore.");
    deleted.current.delete(id);
    setBin((b) => b.filter((x) => x.id !== id));
    setChats((list) => [...list.filter((c) => c.id !== id), chat].sort((a, b) => b.updatedAt - a.updatedAt));
  }, []);
  const eraseChat = useCallback((id: string) => {
    deleted.current.add(id);
    kept.current.delete(id);
    setBin((b) => b.filter((x) => x.id !== id));
    void Promise.all([written(), letGo.current.get(id)])
      .then(() => storyErased(id))
      .catch((e) => console.error("a deleted story couldn't be removed", e));
  }, []);

  return <Ctx.Provider value={{ ready, failed, retry, chats, saveChat, deleteChat, bin, binRead, restoreChat, eraseChat }}>{children}</Ctx.Provider>;
}

export function useChats() {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error("useChats must be used inside ChatsProvider");
  return ctx;
}
