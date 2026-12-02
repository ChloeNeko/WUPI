import { get, set } from "idb-keyval";
import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from "react";
import type { Card, Codex, PlayerCard } from "@/lib/cards";

/**
 * The user's cards, player cards and codex.
 * TODO: move to the Rust backend (SQLite) once storage lands there. IndexedDB keeps things alive until then.
 */

const CARDS_KEY = "wupi.cards.v1";
const PLAYERS_KEY = "wupi.players.v1";
const CODEX_KEY = "wupi.codex.v1";

interface LibraryCtx {
  ready: boolean;
  cards: Card[];
  players: PlayerCard[];
  codex: Codex[];
  saveCard: (card: Card) => void;
  deleteCard: (id: string) => void;
  savePlayer: (player: PlayerCard) => void;
  deletePlayer: (id: string) => void;
  saveCodex: (codex: Codex) => void;
  deleteCodex: (id: string) => void;
}

const Ctx = createContext<LibraryCtx | null>(null);

function upsert<T extends { id: string; updatedAt: number }>(list: T[], item: T): T[] {
  const next = { ...item, updatedAt: Date.now() };
  const i = list.findIndex((x) => x.id === item.id);
  if (i === -1) return [next, ...list];
  const copy = list.slice();
  copy[i] = next;
  return copy;
}

/** Bring cards saved by older versions up to the current shape. */
type LegacyCard = Card & {
  introduction?: string;
  greeting?: string;
  tags?: string[];
  personality?: string;
  goal?: string;
  setIn?: string | null;
};
function migrateCard(raw: LegacyCard): Card {
  const { introduction, greeting, tags: _tags, personality: _p, goal: _g, setIn: _s, ...rest } = raw;
  const single = introduction ?? greeting ?? "";
  return { ...rest, introductions: rest.introductions ?? (single ? [single] : []), codex: rest.codex ?? [] };
}
/** Player cards no longer carry Codex. */
function migratePlayer(raw: PlayerCard & { codex?: string[] }): PlayerCard {
  const { codex: _codex, ...rest } = raw;
  return rest;
}

export function LibraryProvider({ children }: { children: ReactNode }) {
  const [ready, setReady] = useState(false);
  const [cards, setCards] = useState<Card[]>([]);
  const [players, setPlayers] = useState<PlayerCard[]>([]);
  const [codex, setCodex] = useState<Codex[]>([]);
  // Only a library that loaded is ever written back: after a failed read the lists are empty,
  // and saving them would wipe everything the user has.
  const [loaded, setLoaded] = useState(false);

  useEffect(() => {
    let alive = true;
    Promise.all([get<LegacyCard[]>(CARDS_KEY), get<PlayerCard[]>(PLAYERS_KEY), get<Codex[]>(CODEX_KEY)])
      .then(([c, p, x]) => {
        if (!alive) return;
        setCards((c ?? []).map(migrateCard));
        setPlayers((p ?? []).map(migratePlayer));
        setCodex(x ?? []);
        setLoaded(true);
      })
      .catch((e) => {
        console.error("library couldn't be read, so nothing will be saved this session", e);
      })
      .finally(() => alive && setReady(true));
    return () => {
      alive = false;
    };
  }, []);

  useEffect(() => {
    if (loaded) set(CARDS_KEY, cards).catch((e) => console.error("cards couldn't be saved", e));
  }, [cards, loaded]);
  useEffect(() => {
    if (loaded) set(PLAYERS_KEY, players).catch((e) => console.error("player cards couldn't be saved", e));
  }, [players, loaded]);
  useEffect(() => {
    if (loaded) set(CODEX_KEY, codex).catch((e) => console.error("codex couldn't be saved", e));
  }, [codex, loaded]);

  const saveCard = useCallback((card: Card) => setCards((l) => upsert(l, card)), []);
  const deleteCard = useCallback(
    (id: string) => setCards((l) => l.filter((c) => c.id !== id).map((c) => ({ ...c, members: c.members?.filter((m) => m !== id) }))),
    [],
  );
  const savePlayer = useCallback((p: PlayerCard) => setPlayers((l) => upsert(l, p)), []);
  const deletePlayer = useCallback((id: string) => setPlayers((l) => l.filter((p) => p.id !== id)), []);
  const saveCodex = useCallback((x: Codex) => setCodex((l) => upsert(l, x)), []);
  const deleteCodex = useCallback((id: string) => {
    setCodex((l) => l.filter((x) => x.id !== id));
    setCards((l) => l.map((c) => (c.codex.includes(id) ? { ...c, codex: c.codex.filter((k) => k !== id) } : c)));
  }, []);

  return (
    <Ctx.Provider
      value={{ ready, cards, players, codex, saveCard, deleteCard, savePlayer, deletePlayer, saveCodex, deleteCodex }}
    >
      {children}
    </Ctx.Provider>
  );
}

export function useLibrary() {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error("useLibrary must be used inside LibraryProvider");
  return ctx;
}
