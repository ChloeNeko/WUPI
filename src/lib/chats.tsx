import { get, set } from "idb-keyval";
import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from "react";
import type { Card, PlayerCard } from "@/lib/cards";
import { smartQuotes } from "@/lib/chatText";
import { storyDeleted } from "@/lib/narrator";

/**
 * Stories in progress. Every chat is a save: it updates as you play.
 * TODO: move to the Rust backend (SQLite) with the rest of the library.
 */

const CHATS_KEY = "wupi.chats.v1";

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
  /** The epilogue written after the player died and gave up. The story is over from here. */
  epilogue?: boolean;
  /** Sent after the epilogue, outside the story. */
  afterword?: boolean;
  /** The first message of a New Life. */
  opening?: boolean;
}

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
  /** Set when this story is a New Life after a previous hero died. */
  legacy?: Legacy;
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

export function newChat(card: Card, player: PlayerCard | null): Chat {
  const now = Date.now();
  const intros = card.introductions.map((t) => t.trim()).filter(Boolean).map(smartQuotes);
  return {
    id: crypto.randomUUID(),
    cardId: card.id,
    playerId: player?.id ?? null,
    messages: intros.length ? [{ id: crypto.randomUUID(), role: "narrator", versions: intros, current: 0, intro: true }] : [],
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
    if (!versions.length) continue;
    const current = Math.max(0, versions.indexOf(shown));
    messages.push({ ...m, versions, current: shown.trim() ? current : versions.length - 1 });
  }
  return { ...chat, messages };
}

interface ChatsCtx {
  ready: boolean;
  chats: Chat[];
  saveChat: (chat: Chat) => void;
  deleteChat: (id: string) => void;
}

const Ctx = createContext<ChatsCtx | null>(null);

export function ChatsProvider({ children }: { children: ReactNode }) {
  const [ready, setReady] = useState(false);
  const [chats, setChats] = useState<Chat[]>([]);

  useEffect(() => {
    let alive = true;
    get<Chat[]>(CHATS_KEY)
      .then((c) => alive && setChats(c ?? []))
      .catch(() => {
        /* storage unavailable, start empty */
      })
      .finally(() => alive && setReady(true));
    return () => {
      alive = false;
    };
  }, []);

  useEffect(() => {
    if (ready) set(CHATS_KEY, chats).catch(() => {});
  }, [chats, ready]);

  const saveChat = useCallback((chat: Chat) => {
    const next = { ...tidy(chat), updatedAt: Date.now() };
    setChats((list) => [next, ...list.filter((c) => c.id !== chat.id)]);
  }, []);
  const deleteChat = useCallback((id: string) => {
    setChats((list) => list.filter((c) => c.id !== id));
    storyDeleted(id);
  }, []);

  return <Ctx.Provider value={{ ready, chats, saveChat, deleteChat }}>{children}</Ctx.Provider>;
}

export function useChats() {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error("useChats must be used inside ChatsProvider");
  return ctx;
}
