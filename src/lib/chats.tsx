import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { Card, PlayerCard } from "@/lib/cards";
import { fillNames, smartQuotes } from "@/lib/chatText";
import { onDisk, readAll, writer } from "@/lib/disk";
import { storyDeleted } from "@/lib/narrator";

/**
 * Stories in progress. Every chat is a save: it updates as you play. Each is a chat.json in its
 * story's folder in the WUPI folder's Data\Saves, beside its world (disk.ts).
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
  /** Quick Play's first message: what the player wants to play. The story's card was written
   *  from it; it stays on screen but no AI reads it as part of the story. */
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
  /** The picture behind this story, as a data URL; null for none even though the card has one.
   *  Left out, the story uses its card's background, if any. */
  background?: string | null;
  createdAt: number;
  updatedAt: number;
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
  deleteChat: (id: string) => void;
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

  const saveChat = useCallback((chat: Chat) => {
    if (deleted.current.has(chat.id)) return;
    const next = { ...tidy(chat), updatedAt: Date.now() };
    setChats((list) => [next, ...list.filter((c) => c.id !== chat.id)]);
  }, []);
  const deleteChat = useCallback((id: string) => {
    deleted.current.add(id);
    setChats((list) => list.filter((c) => c.id !== id));
    storyDeleted(id);
  }, []);

  return <Ctx.Provider value={{ ready, failed, retry, chats, saveChat, deleteChat }}>{children}</Ctx.Provider>;
}

export function useChats() {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error("useChats must be used inside ChatsProvider");
  return ctx;
}
