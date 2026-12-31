import { invoke, isTauri } from "@tauri-apps/api/core";
import type { Card, CardKind, CharacterCast, CodexEntry } from "@/lib/cards/cards";
import type { Meter } from "@/lib/story/meters";
import type { StyleProfile } from "@/lib/app/prefs";

/**
 * The Designer: the AI that helps make cards, Player Cards, the profile and Codex
 * (src-tauri/src/tools.rs). Descriptions come back as XML sections, one tag each, so
 * every AI that reads them finds each fact under its name.
 */

/** A card as the Designer reads and writes it. */
export interface Draft {
  kind: CardKind;
  cast?: CharacterCast | null;
  name: string;
  description: string;
  goal: string;
  introductions: string[];
}

export const draftOf = (c: Pick<Card, "kind" | "cast" | "name" | "description" | "goal" | "introductions">): Draft => ({
  kind: c.kind,
  cast: c.cast ?? null,
  name: c.name,
  description: c.description,
  goal: c.goal ?? "",
  introductions: c.introductions.filter((t) => t.trim()),
});

/** The fields of a card a draft fills in. */
export function fromDraft(d: Draft): Pick<Card, "kind" | "cast" | "name" | "description" | "goal" | "introductions"> {
  return {
    kind: d.kind,
    ...(d.kind === "character" ? { cast: d.cast ?? "solo" } : { cast: undefined }),
    name: d.name,
    description: d.description,
    goal: d.kind === "scenario" ? d.goal : undefined,
    introductions: d.introductions.length ? d.introductions : [""],
  };
}

function need() {
  if (!isTauri()) throw new Error("The Designer only works inside WUPI.");
}

/** Quick Play's first message: the card the story is told from, with its introduction. */
export async function quickStart(premise: string, player: { name: string; description: string }, profile: StyleProfile): Promise<Draft> {
  need();
  return invoke<Draft>("ai_quick_start", { input: { premise, player, profile } });
}

export type CardField = "description" | "name" | "goal" | "introduction";

/** One field of a card written by the Designer. */
export async function assistCard(
  field: CardField,
  card: Draft,
  opts: { members?: { name: string; description: string }[]; instructions?: string; player?: { name: string; description: string }; premise?: string; profile?: StyleProfile } = {},
): Promise<string> {
  need();
  return invoke<string>("ai_card_assist", {
    input: { field, card, members: opts.members ?? [], instructions: opts.instructions ?? "", player: opts.player ?? null, premise: opts.premise ?? "", profile: opts.profile },
  });
}

/** A Player Card's description, or the profile's, in sections. */
export async function assistPerson(kind: "player" | "profile", name: string, description: string, instructions = ""): Promise<string> {
  need();
  return invoke<string>("ai_person_assist", { input: { kind, name, description, instructions } });
}

/** A character's description changed to belong in the world of a story they're brought into. */
export async function fitCharacter(name: string, description: string, world: Draft[]): Promise<string> {
  need();
  return invoke<string>("ai_fit_character", { input: { name, description, world } });
}

/** A meter filled in from the player's own words. */
export async function assistMeter(description: string, taken: string[]): Promise<Omit<Meter, "id">> {
  need();
  return invoke("ai_meter_assist", { input: { description, taken } });
}

export interface EntryDraft {
  keywords: string[];
  description: string;
}

/** One Codex entry written whole, with its keywords. */
export async function assistEntry(codexName: string, entries: CodexEntry[], target: string, cards: { kind: string; name: string }[], instructions = ""): Promise<EntryDraft> {
  need();
  return invoke<EntryDraft>("ai_lore_assist", { input: { field: "entry", name: codexName, entries, cards, target, instructions } });
}

/** New entries the Codex is missing. */
export async function assistEntries(codexName: string, entries: CodexEntry[], cards: { kind: string; name: string }[], instructions = ""): Promise<EntryDraft[]> {
  need();
  const r = await invoke<{ entries: EntryDraft[] }>("ai_lore_assist", { input: { field: "entries", name: codexName, entries, cards, target: "", instructions } });
  return r.entries;
}

export interface WizardMessage {
  role: "user" | "wizard";
  text: string;
}

/** One turn of the Card Wizard. */
export async function wizardTurn(draft: Draft, messages: WizardMessage[], profile: StyleProfile): Promise<{ reply: string; draft: Draft }> {
  need();
  return invoke("ai_card_wizard", { input: { draft, messages, profile } });
}
