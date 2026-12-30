import { invoke, isTauri } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";
import { beforeFlush, saveQueue } from "@/lib/disk";

/**
 * Settings > Prompts (src-tauri/src/ai/prompts.rs): every prompt WUPI's AIs work from, and the
 * player's profiles of changes to them. "Default" is WUPI's own prompts, so it's never changed: a
 * first edit there starts a profile by itself. A profile holds only what differs from Default.
 */

export interface Prompt {
  id: string;
  label: string;
  /** What it says in Default. */
  text: string;
  /** The longest an edit may be, in characters. */
  most: number;
}

export interface PromptGroup {
  label: string;
  prompts: Prompt[];
}

export interface PromptProfile {
  id: string;
  name: string;
  /** Its own text for each prompt it changes, by id. */
  edits: Record<string, string>;
}

export interface PromptBook {
  /** The profile in use. Null is Default. */
  active: string | null;
  profiles: PromptProfile[];
}

/** Words the engine reads that an edit lost, by prompt: that prompt stays on Default until they're back. */
type Lost = Record<string, string[]>;

export interface PromptState {
  groups: PromptGroup[];
  book: PromptBook;
  lost: Lost;
  /** The profile `lost` is about. */
  lostIn: string | null;
  /** Prompts the AI is writing now. */
  writing: string[];
  error: string | null;
}

let state: PromptState | null = null;
let loading: Promise<void> | null = null;
let loadError: string | null = null;
const listeners = new Set<() => void>();

function show(next: PromptState) {
  state = next;
  listeners.forEach((l) => l());
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
};

export function usePrompts() {
  return { state: useSyncExternalStore(subscribe, () => state), error: useSyncExternalStore(subscribe, () => loadError) };
}

/** Reads the prompts once. After that this page is the only thing that changes them. */
export function loadPrompts() {
  if (!isTauri() || state) return;
  loading ??= invoke<{ groups: PromptGroup[]; book: PromptBook; lost: Lost }>("ai_prompts")
    .then((p) => {
      loadError = null;
      show({ ...p, lostIn: p.book.active, writing: [], error: null });
    })
    .catch((e) => {
      loadError = String(e);
      listeners.forEach((l) => l());
    })
    .finally(() => (loading = null));
}

/* Saving: a moment after the last key, and at once for anything else. */

const save = saveQueue<PromptBook>(
  async (book) => {
    const lost = await invoke<Lost>("ai_prompts_set", { book });
    if (state) show({ ...state, lost, lostIn: book.active, error: null });
  },
  (e) => state && show({ ...state, error: String(e) }),
);

let timer = 0;

/** Saves now what a key pressed a moment ago left waiting. */
export function flushPrompts() {
  if (!timer) return;
  window.clearTimeout(timer);
  timer = 0;
  if (state) save(state.book);
}

beforeFlush(flushPrompts);

function change(book: PromptBook, typing = false) {
  if (!state) return;
  show({ ...state, book });
  window.clearTimeout(timer);
  timer = window.setTimeout(flushPrompts, typing ? 400 : 0);
}

/* Profiles */

export const activeProfile = (s: PromptState) => s.book.profiles.find((p) => p.id === s.book.active) ?? null;

/** "My Prompts", then "My Prompts 2" and on. */
function freshName(profiles: PromptProfile[]) {
  const taken = new Set(profiles.map((p) => p.name.trim().toLowerCase()));
  for (let n = 1; ; n++) {
    const name = n === 1 ? "My Prompts" : `My Prompts ${n}`;
    if (!taken.has(name.toLowerCase())) return name;
  }
}

/** A new profile that starts out as Default, in use at once. */
export function addProfile(edits: Record<string, string> = {}): string {
  const id = crypto.randomUUID();
  if (state) change({ active: id, profiles: [...state.book.profiles, { id, name: freshName(state.book.profiles), edits }] });
  return id;
}

export function pickProfile(id: string | null) {
  if (state) change({ ...state.book, active: id });
}

export function renameProfile(id: string, name: string) {
  if (state) change({ ...state.book, profiles: state.book.profiles.map((p) => (p.id === id ? { ...p, name } : p)) }, true);
}

export function removeProfile(id: string) {
  if (!state) return;
  const { active, profiles } = state.book;
  change({ active: active === id ? null : active, profiles: profiles.filter((p) => p.id !== id) });
}

/** Puts texts into a profile. Undefined goes back to Default. */
function put(id: string, edits: Record<string, string | undefined>, typing = false) {
  if (!state) return;
  const profiles = state.book.profiles.map((p) => {
    if (p.id !== id) return p;
    const own = { ...p.edits };
    for (const [prompt, text] of Object.entries(edits)) {
      if (text === undefined) delete own[prompt];
      else own[prompt] = text;
    }
    return { ...p, edits: own };
  });
  change({ ...state.book, profiles }, typing);
}

/** A prompt as it's being typed. On Default it starts a profile. */
export function editPrompt(prompt: Prompt, text: string) {
  if (!state) return;
  const id = state.book.active;
  if (id) put(id, { [prompt.id]: text === prompt.text ? undefined : text }, true);
  else if (text !== prompt.text) addProfile({ [prompt.id]: text });
}

export function resetPrompt(prompt: Prompt) {
  if (state?.book.active) put(state.book.active, { [prompt.id]: undefined });
}

/** Whether a profile says something of its own here. An emptied box means Default. */
export function isChanged(profile: PromptProfile | null, prompt: Prompt) {
  const own = profile?.edits[prompt.id];
  return own !== undefined && !!own.trim() && own.trim() !== prompt.text.trim();
}

/* The AI's help */

/** Runs a wand with its prompts marked as being written, then puts what it wrote into the profile
 *  it was asked in. Resolves with how to take that back. */
async function wand(ids: string[], ask: (edits: Record<string, string>) => Promise<Record<string, string>>): Promise<() => void> {
  if (!state) throw new Error("The prompts aren't loaded.");
  const from = activeProfile(state);
  show({ ...state, writing: [...state.writing, ...ids] });
  let wrote: Record<string, string>;
  try {
    wrote = await ask(from?.edits ?? {});
  } finally {
    const left = [...state.writing];
    for (const id of ids) left.splice(left.indexOf(id), 1);
    show({ ...state, writing: left });
  }
  if (from) {
    // The profile may have been deleted meanwhile: then there's nowhere to put it.
    put(from.id, wrote);
    return () => put(from.id, Object.fromEntries(Object.keys(wrote).map((k) => [k, from.edits[k]])));
  }
  const made = addProfile(wrote);
  return () => {
    // Back on Default, unless the new profile has become more than what the wand wrote.
    const now = state?.book.profiles.find((p) => p.id === made);
    if (!now) return;
    const touched = Object.keys(now.edits).some((k) => now.edits[k] !== wrote[k]);
    if (touched) put(made, Object.fromEntries(Object.keys(wrote).map((k) => [k, undefined])));
    else removeProfile(made);
  };
}

/** One prompt changed by the AI, from the player's instructions or only made clearer without any. */
export function writePrompt(prompt: Prompt, instructions: string) {
  return wand([prompt.id], async (edits) => ({
    [prompt.id]: await invoke<string>("ai_prompt_write", { input: { prompt: prompt.id, text: edits[prompt.id] ?? "", instructions } }),
  }));
}

/** Whichever prompts a wish for the whole profile needs changed. */
export function designPrompts(instructions: string) {
  const ids = state?.groups.flatMap((g) => g.prompts.map((p) => p.id)) ?? [];
  return wand(ids, (edits) => invoke<Record<string, string>>("ai_prompts_design", { input: { edits, instructions } }));
}
