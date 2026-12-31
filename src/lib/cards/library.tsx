import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { withCard, withSetting, type Card, type Codex, type PlayerCard } from "@/lib/cards/cards";
import { onDisk, readAll, writer } from "@/lib/app/disk";

/**
 * The user's cards, Player Cards and Codex: a file each in the WUPI folder's Data\Cards,
 * Data\Player and Data\Codex (disk.ts).
 */

/** Newest first, as they were shown before they were files. */
const newest = <T extends { createdAt: number }>(list: T[]) => (onDisk() ? list.slice().sort((a, b) => (b.createdAt ?? 0) - (a.createdAt ?? 0)) : list);

interface LibraryCtx {
  ready: boolean;
  /** The library couldn't be read: nothing shows and nothing saves until a retry works. */
  failed: boolean;
  retry: () => void;
  /** The cards to list and pick from: every card but Quick Play's own. */
  cards: Card[];
  /** Every card, Quick Play's included: for finding a story's card. */
  allCards: Card[];
  players: PlayerCard[];
  codex: Codex[];
  saveCard: (card: Card) => void;
  /** Puts a character in a World or Scenario, out of any other, or in none (null). */
  setSetting: (characterId: string, settingId: string | null) => void;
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
/** Player Cards saved before they could carry Codex start with none. */
function migratePlayer(raw: Omit<PlayerCard, "codex"> & { codex?: string[] }): PlayerCard {
  return { ...raw, codex: Array.isArray(raw.codex) ? raw.codex : [] };
}

export function LibraryProvider({ children }: { children: ReactNode }) {
  const [ready, setReady] = useState(false);
  const [cards, setCards] = useState<Card[]>([]);
  const [players, setPlayers] = useState<PlayerCard[]>([]);
  const [codex, setCodex] = useState<Codex[]>([]);
  // Only a library that loaded is ever written back: after a failed read the lists are empty,
  // and saving them would wipe everything the user has.
  const [loaded, setLoaded] = useState(false);
  const writers = useRef<{ cards: (l: Card[]) => void; players: (l: PlayerCard[]) => void; codex: (l: Codex[]) => void } | null>(null);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const retry = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    let alive = true;
    setFailed(false);
    Promise.all([readAll<LegacyCard>("cards"), readAll<PlayerCard>("players"), readAll<Codex>("codex")])
      .then(([c, p, x]) => {
        if (!alive) return;
        const cards = newest(c.map(migrateCard));
        const players = newest(p.map(migratePlayer));
        const codex = newest(x);
        writers.current = {
          cards: writer("cards", cards, (e) => console.error("cards couldn't be saved", e)),
          players: writer("players", players, (e) => console.error("player cards couldn't be saved", e)),
          codex: writer("codex", codex, (e) => console.error("codex couldn't be saved", e)),
        };
        setCards(cards);
        setPlayers(players);
        setCodex(codex);
        setLoaded(true);
      })
      .catch((e) => {
        console.error("library couldn't be read, so nothing will be saved until it can be", e);
        if (alive) setFailed(true);
      })
      .finally(() => alive && setReady(true));
    return () => {
      alive = false;
    };
  }, [attempt]);

  useLayoutEffect(() => {
    if (loaded) writers.current?.cards(cards);
  }, [cards, loaded]);
  useLayoutEffect(() => {
    if (loaded) writers.current?.players(players);
  }, [players, loaded]);
  useLayoutEffect(() => {
    if (loaded) writers.current?.codex(codex);
  }, [codex, loaded]);

  const saveCard = useCallback((card: Card) => setCards((l) => withCard(l, { ...card, updatedAt: Date.now() })), []);
  const setSetting = useCallback((characterId: string, settingId: string | null) => setCards((l) => withSetting(l, characterId, settingId)), []);
  const deleteCard = useCallback(
    (id: string) => setCards((l) => l.filter((c) => c.id !== id).map((c) => ({ ...c, members: c.members?.filter((m) => m !== id) }))),
    [],
  );
  // One from an older backup may come without its Codex list.
  const savePlayer = useCallback((p: PlayerCard) => setPlayers((l) => upsert(l, migratePlayer(p))), []);
  const deletePlayer = useCallback((id: string) => setPlayers((l) => l.filter((p) => p.id !== id)), []);
  const saveCodex = useCallback((x: Codex) => setCodex((l) => upsert(l, x)), []);
  const deleteCodex = useCallback((id: string) => {
    setCodex((l) => l.filter((x) => x.id !== id));
    setCards((l) => l.map((c) => (c.codex.includes(id) ? { ...c, codex: c.codex.filter((k) => k !== id) } : c)));
    setPlayers((l) => l.map((p) => ((p.codex ?? []).includes(id) ? { ...p, codex: p.codex.filter((k) => k !== id) } : p)));
  }, []);

  const listed = useMemo(() => cards.filter((c) => !c.quick), [cards]);

  return (
    <Ctx.Provider
      value={{ ready, failed, retry, cards: listed, allCards: cards, players, codex, saveCard, setSetting, deleteCard, savePlayer, deletePlayer, saveCodex, deleteCodex }}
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

/**
 * What an editor shows and saves: the item as the library has it now, with only the fields the
 * user changed on top. So a change WUPI makes while the editor is open (another field, or the
 * same one before the user touched it) isn't reverted by Save. Null once the item is gone,
 * deleted somewhere else; the editor closes then rather than bringing it back. Last, whether
 * anything differs from what's saved.
 */
export function useEditing<T extends { id: string }>(initial: T, isNew: boolean, list: T[], onGone: () => void) {
  const [edits, setEdits] = useState<Partial<T>>({});
  const base = isNew ? initial : (list.find((x) => x.id === initial.id) ?? null);
  const item: T | null = base ? { ...base, ...edits } : null;
  const patch = useCallback(
    (p: Partial<T> | ((current: T) => Partial<T>)) =>
      setEdits((e) => ({ ...e, ...(typeof p === "function" ? (p as (current: T) => Partial<T>)({ ...(base ?? initial), ...e }) : p) })),
    [base, initial],
  );
  const gone = item === null;
  const leave = useRef(onGone);
  leave.current = onGone;
  useEffect(() => {
    if (gone) leave.current();
  }, [gone]);
  const changed = () => !!base && Object.entries(edits).some(([k, v]) => JSON.stringify(v ?? null) !== JSON.stringify(base[k as keyof T] ?? null));
  return [item, patch, changed] as const;
}
