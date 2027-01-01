import { BookMarked, Drama, Earth, ScrollText, UserRound, type LucideIcon } from "lucide-react";
import type { Meter } from "@/lib/story/meters";
import type { Perspective } from "@/lib/story/themes";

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
  /** Ids of characters: a Group's members (Solo ones only), or the Characters in a Scenario or
   *  World, Solo or Group. This is also what sets a character in a World: see settingOf. */
  members?: string[];
  /** Scenarios only: where the story is meant to end up, in the author's own words. Hidden from
      every storyteller AI; the Scenarist reads it with the Milestones, Endings and Timeline. */
  goal?: string;
  /** The picture behind this card's stories, as a data URL, cropped to 16:9. */
  background?: string | null;
  /** What this card's stories keep count of for the player character. */
  meters?: Meter[];
  /** A Quick Play story's own card, kept out of every list of cards and gone with its story (or
   *  kept for good as a real card). It says nothing itself: the story grows from the player's
   *  first message. One from 0.6.0 or older has a description the Designer wrote. */
  quick?: boolean;
  /** Quick Play only: the themes picked before the story opened (lib/story/themes.ts). */
  themes?: string[];
  /** Quick Play only: how the story is told, picked with them. */
  perspective?: Perspective;
  /** Someone met in a story and kept from its Chronicle: that story's id and who they were there. */
  met?: string;

  createdAt: number;
  updatedAt: number;
}

/** One of the user's own personas. */
export interface PlayerCard {
  id: string;
  name: string;
  /** Optional, and only the player's own: a title or nickname to tell their Player Cards apart.
      Never sent to the AI (narrator.ts sends the name and description alone). */
  nickname?: string;
  image: string | null;
  description: string;
  /** Ids of the Codex attached to this persona: what the stories know about them, by keyword. */
  codex: string[];
  createdAt: number;
  updatedAt: number;
}

/** A Player Card as menus show it: its name, and its nickname beside it when it has one. */
export function playerLabel(p: PlayerCard) {
  const name = p.name.trim() || "Untitled";
  const nick = p.nickname?.trim();
  return nick ? `${name} · ${nick}` : name;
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

export function quickCard(): Card {
  return { ...blankCard("world"), name: "Quick Play", introductions: [], quick: true };
}

/** Whether a story has no written card behind it, only its first message and themes. */
export const isUnwritten = (c: Card) => !!c.quick && !c.description.trim();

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

/** The character cards a card brings into its stories, in the order they were picked, each once.
 *  A Group in a Scenario or World comes with its own members after it. A solo character brings
 *  none: a Group it used to be keeps no members. `guests` are characters one story brought in
 *  besides (Chat.guests). */
export function membersOf(card: Card, cards: Card[], guests: string[] = []): Card[] {
  if (!hasCast(card)) return [];
  const found = [...(card.members ?? []), ...guests].flatMap((id) => {
    const c = cards.find((x) => x.id === id);
    if (!c || c.kind !== "character" || c.id === card.id) return [];
    if (c.cast !== "group") return [c];
    // A Group's members are solo characters, so this never goes deeper than one step.
    return card.kind === "character" ? [] : [c, ...membersOf(c, cards)];
  });
  return [...new Set(found)];
}

/** The cards as one story reads them: a guest changed to fit it says what they say there (Chat.fitted). */
export function asFitted(cards: Card[], fitted: Record<string, string> | undefined): Card[] {
  return fitted ? cards.map((c) => (fitted[c.id] === undefined ? c : { ...c, description: fitted[c.id] })) : cards;
}

/** The people among them: the solo characters, each with a face and a voice of their own. */
export function castOf(card: Card, cards: Card[], guests?: string[]): Card[] {
  return membersOf(card, cards, guests).filter((c) => c.cast !== "group");
}

/* A character's World or Scenario. A World's Characters and a character's World are one link,
   kept in the World's members, so it reads the same from either card. A character is in one
   World or Scenario at a time: putting them in another moves them. */

/** Whether characters can be put in this card: a World or Scenario, but not Quick Play's own. */
export const isSetting = (c: Card) => c.kind !== "character" && !c.quick;

/** Every World and Scenario this character is in. Cards from before a character had only one can
 *  show several, until one is picked. */
export function settingsOf(card: Card, cards: Card[]): Card[] {
  return card.kind === "character" ? cards.filter((c) => isSetting(c) && !!c.members?.includes(card.id)) : [];
}

/** The World or Scenario this character's new stories are set in. */
export function settingOf(card: Card, cards: Card[]): Card | null {
  const all = settingsOf(card, cards);
  return all.length === 1 ? all[0] : null;
}

/** The cards with this character in that World or Scenario and no other, or in none (null). */
export function withSetting(cards: Card[], characterId: string, settingId: string | null): Card[] {
  return cards.map((c) => {
    if (!isSetting(c)) return c;
    const members = c.members ?? [];
    const has = members.includes(characterId);
    if (has === (c.id === settingId)) return c;
    return { ...c, members: has ? members.filter((m) => m !== characterId) : [...members, characterId] };
  });
}

/** The cards once `card` is saved. Characters just put in it leave the World or Scenario they
 *  were in; the ones it already had stay wherever else they are. */
export function withCard(cards: Card[], card: Card): Card[] {
  const i = cards.findIndex((c) => c.id === card.id);
  const had = i < 0 ? [] : (cards[i].members ?? []);
  const next = i < 0 ? [card, ...cards] : cards.map((c, j) => (j === i ? card : c));
  if (!isSetting(card)) return next;
  const added = (card.members ?? []).filter((m) => !had.includes(m));
  return added.reduce((list, id) => list.map((c) => (c.id !== card.id && isSetting(c) && c.members?.includes(id) ? { ...c, members: c.members.filter((m) => m !== id) } : c)), next);
}

/**
 * The Codex entries a story reads. `own` are the Codex on its characters' cards, `player` the
 * Player Card's, `around` the World's or Scenario's. What a character's own Codex says is never
 * replaced: a keyword of theirs is theirs, and the World's entry only answers to its other ones.
 */
export function storyLore(codex: Codex[], own: string[], player: string[], around: string[]): CodexEntry[] {
  const entries = (ids: string[], but: string[] = []) => codex.filter((x) => ids.includes(x.id) && !but.includes(x.id)).flatMap((x) => x.entries);
  const key = (k: string) => k.trim().toLowerCase();
  const theirs = entries(own);
  const taken = new Set(theirs.flatMap((e) => e.keywords.map(key)));
  const wider = entries(around, [...own, ...player]).flatMap((e) => {
    const keywords = e.keywords.filter((k) => !taken.has(key(k)));
    if (keywords.length === e.keywords.length) return [e];
    return keywords.length ? [{ ...e, keywords }] : [];
  });
  return [...theirs, ...entries(player, own), ...wider];
}