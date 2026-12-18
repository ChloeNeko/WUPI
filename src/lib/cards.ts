import { BookMarked, Drama, Earth, ScrollText, UserRound, type LucideIcon } from "lucide-react";

export type CardKind = "character" | "scenario" | "world";
export type CharacterCast = "solo" | "group";

/** Where a Solo character stands with the player when a story starts. Each sets their trust,
 *  affection and fear (world/minds.rs BONDS); the story moves them from there. "" reads it from
 *  the cards. Mirrored in ai/wupi.rs ("auto" there for ""). */
export const FEELINGS = [
  { id: "", label: "Read From the Card" },
  { id: "stranger", label: "Stranger" },
  { id: "friend", label: "Friend" },
  { id: "close_friend", label: "Close Friend" },
  { id: "lover", label: "Lover" },
  { id: "family", label: "Family" },
  { id: "admirer", label: "Admirer" },
  { id: "wary", label: "Wary" },
  { id: "afraid", label: "Afraid" },
  { id: "rival", label: "Rival" },
  { id: "enemy", label: "Enemy" },
  { id: "nemesis", label: "Arch Nemesis" },
] as const;
export type Feelings = (typeof FEELINGS)[number]["id"];

export interface CardKindMeta {
  id: CardKind;
  label: string;
  plural: string;
  icon: LucideIcon;
  color: string;
}

/** Display order everywhere: tabs, menus, tiles. */
export const CARD_KINDS: CardKindMeta[] = [
  { id: "character", label: "Character", plural: "Characters", icon: Drama, color: "var(--pastel-lavender)" },
  { id: "scenario", label: "Scenario", plural: "Scenarios", icon: ScrollText, color: "var(--pastel-peach)" },
  { id: "world", label: "World", plural: "Worlds", icon: Earth, color: "var(--pastel-mint)" },
];

export const KIND_BY_ID = Object.fromEntries(CARD_KINDS.map((k) => [k.id, k])) as Record<CardKind, CardKindMeta>;

export const PLAYER_META = {
  label: "Player",
  icon: UserRound,
  color: "var(--pastel-butter)",
};

/** An AI identity: a character (solo or group), a scenario, or a world. */
export interface Card {
  id: string;
  kind: CardKind;
  name: string;
  /** Cover image as a data URL, cropped to 3:4. */
  image: string | null;
  description: string;
  /** Ways the card can open a story. One is picked when a story starts. */
  introductions: string[];
  /** Ids of the Codex attached to this card. */
  codex: string[];
  /** Characters only. */
  cast?: CharacterCast;
  /** Ids of solo characters: a Group's members, or the Characters in a Scenario or World. */
  members?: string[];
  /** The picture behind this card's stories, as a data URL, cropped to 16:9. */
  background?: string | null;
  /** A Solo character's Feelings Toward the Player when a story starts: one of FEELINGS, or
   *  empty (or missing) to have the storyteller read it from the cards. */
  feelings?: Feelings;
  createdAt: number;
  updatedAt: number;
}

/** One of the user's own personas. */
export interface PlayerCard {
  id: string;
  name: string;
  image: string | null;
  description: string;
  /** Ids of the Codex attached to this persona: what the stories know about them, by keyword. */
  codex: string[];
  createdAt: number;
  updatedAt: number;
}

/** A lore entry: when a keyword comes up, the description is fed to the AI. */
export interface CodexEntry {
  id: string;
  keywords: string[];
  description: string;
}

/** A lorebook the user writes by hand and attaches to cards. */
export interface Codex {
  id: string;
  name: string;
  entries: CodexEntry[];
  createdAt: number;
  updatedAt: number;
}

export function blankCard(kind: CardKind): Card {
  const now = Date.now();
  return {
    id: crypto.randomUUID(),
    kind,
    name: "",
    image: null,
    description: "",
    introductions: [""],
    codex: [],
    ...(kind === "character" ? { cast: "solo" as const } : {}),
    members: [],
    createdAt: now,
    updatedAt: now,
  };
}

export function blankPlayer(): PlayerCard {
  const now = Date.now();
  return { id: crypto.randomUUID(), name: "", image: null, description: "", codex: [], createdAt: now, updatedAt: now };
}

export function blankEntry(): CodexEntry {
  return { id: crypto.randomUUID(), keywords: [], description: "" };
}

export function blankCodex(): Codex {
  const now = Date.now();
  return { id: crypto.randomUUID(), name: "", entries: [blankEntry()], createdAt: now, updatedAt: now };
}

export const CODEX_META = {
  icon: BookMarked,
  color: "var(--pastel-mint)",
};

/** Whether a card has people of its own: a Group's members, or the Characters in a Scenario or World. */
export function hasCast(card: Card): boolean {
  return card.kind === "character" ? card.cast === "group" : true;
}

/** The solo characters a card brings into its stories, in the order they were picked. A solo
 *  character brings none: a Group it used to be keeps no members. */
export function castOf(card: Card, cards: Card[]): Card[] {
  if (!hasCast(card)) return [];
  return (card.members ?? [])
    .map((id) => cards.find((c) => c.id === id))
    .filter((c): c is Card => !!c && c.kind === "character" && c.cast !== "group" && c.id !== card.id);
}