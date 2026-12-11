import { BookMarked, Drama, Earth, ScrollText, UserRound, type LucideIcon } from "lucide-react";

export type CardKind = "character" | "scenario" | "world";
export type CharacterCast = "solo" | "group";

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
  /** Group characters: ids of the solo characters in the group. */
  members?: string[];
  createdAt: number;
  updatedAt: number;
}

/** One of the user's own personas. */
export interface PlayerCard {
  id: string;
  name: string;
  image: string | null;
  description: string;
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
    ...(kind === "character" ? { cast: "solo" as const, members: [] } : {}),
    createdAt: now,
    updatedAt: now,
  };
}

export function blankPlayer(): PlayerCard {
  const now = Date.now();
  return { id: crypto.randomUUID(), name: "", image: null, description: "", createdAt: now, updatedAt: now };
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
