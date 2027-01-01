import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { isUnwritten, type Card, type CodexEntry } from "@/lib/cards/cards";
import type { Called } from "@/lib/story/names";
import type { ChatRole, Legacy } from "@/lib/story/chats";
import { fillNames } from "@/lib/story/chatText";
import { withSavedData } from "@/lib/app/disk";
import { soundMeters } from "@/lib/story/meters";
import type { StyleProfile, Systems } from "@/lib/app/prefs";
import { fillPrompt } from "@/lib/story/storyPrompts";

/**
 * The narrator AI and its helpers for the play screen. Everything runs in the Rust backend
 * (src-tauri/src/narration.rs), which builds the real prompts, talks to llama.cpp and keeps the world in
 * sync with the messages on screen. The frontend only sends the story so far.
 */

export interface NarratorContext {
  chatId: string;
  card: Card;
  /** The World or Scenario a Character's story is set in. The card's own word comes first. */
  setting?: Card | null;
  /** The characters the card brings: a Group's members, or a Scenario's or World's Characters. */
  members: { name: string; description: string }[];
  player: { name: string; description: string };
  /** Entries from every Codex attached to the card. */
  codex: CodexEntry[];
  profile: StyleProfile & { narration?: string; tracking?: string };
  /** Which systems run beyond the narrator (Settings > General). */
  systems: Systems;
  history: { id: string; role: ChatRole; text: string; afterword?: boolean; epilogue?: boolean; finale?: boolean; opening?: boolean; nudge?: string; cue?: string[] }[];
  /** Nudges the player keeps, sent with every turn until cleared. */
  kept?: string[];
  /** The life before this one, for a New Life story. */
  legacy?: Legacy;
  /** The narrator message being rerolled (left out of history), so its world changes are kept aside. */
  rerollOf?: string;
  /** The newest message, just reworded with Fix Wording: its words changed, what happened stays. */
  reworded?: string;
  /** The reply whose world update kept failing, when the player chose to go on without it. */
  skipUpdate?: string;
}

export interface Passage {
  before: string;
  selected: string;
  after: string;
}

/** Whether the player is dead, and where Try Again should rewind to. */
export interface Fate {
  dead: boolean;
  deathTurn: string | null;
  /** The message of the latest major moment (entering the boss chamber, a fight starting). */
  checkpoint: string | null;
  /** A scenario ending reached: the ending card offers to keep playing or close the story. */
  ending?: { name: string; kind: string } | null;
  /** The part of the story's day (night, dawn, morning, midday, afternoon, evening), for the sky. */
  sky?: string;
  /** What the engine just read from the newest reply, in words, for the change notice. Only on
   *  the sync that read it. */
  changes?: { reply: string; lines: string[] } | null;
  /** The cast's people the world knows to be elsewhere, or dead: their portraits dim. Only on
   *  the syncs and turns that read it; left out, the last one stands. */
  away?: string[];
  /** The people who matter the player character can see now, besides the cast: their
   *  portraits join the cast's. Read with `away`. */
  here?: string[];
  /** Something about the save the player should know, like notes that couldn't be read. Said once. */
  warning?: string;
}

/** The change notice's Undo: takes back what the engine read from that reply. Throws when the
 *  story has moved on and it's too late. */
export async function untrack(chatId: string, reply: string): Promise<Fate | null> {
  if (!isTauri()) return null;
  return invoke<Fate>("ai_untrack", { chatId, reply });
}

/** A story at a glance, for Home and Saves: when it is there and where its hero stands. */
export interface Glance {
  chatId: string;
  /** "Day 3, 14:05" */
  time: string;
  /** The part of the day, as in Fate. */
  sky: string;
  place: string;
  fallen: boolean;
}

/** Time and place for each of these stories. Stories never opened have no world yet and are left out. */
export async function glance(chatIds: string[]): Promise<Record<string, Glance>> {
  if (!isTauri() || chatIds.length === 0) return {};
  const list = await invoke<Glance[]>("ai_glance", { chatIds }).catch(() => []);
  return Object.fromEntries(list.map((g) => [g.chatId, g]));
}

/** The engine's two halves: the narrator model on the GPU and the memory model on the CPU. */
export interface EngineStatus {
  narrator: "starting" | "ready" | "failed";
  embedder: "starting" | "ready" | "failed";
  error: string | null;
}

/** Null outside the app (a plain browser has no engine). */
export async function engineStatus(): Promise<EngineStatus | null> {
  if (!isTauri()) return null;
  return invoke<EngineStatus>("ai_status").catch(() => null);
}

/** What Settings shows about the engine and about what WUPI keeps on disk. */
export interface EngineInfo extends EngineStatus {
  /** Which llama.cpp build is running: cuda, vulkan or cpu. */
  backend: string;
  model: string;
  modelBytes: number;
  memoryModel: string;
  memoryModelBytes: number;
  context: number;
  saves: number;
  savesBytes: number;
  cacheBytes: number;
}

/** Throws with the reason when the engine couldn't be found or started. */
export async function engineInfo(): Promise<EngineInfo | null> {
  if (!isTauri()) return null;
  return invoke<EngineInfo>("ai_info");
}

/** Clears the cache (the stories' saved caches, and lists read from the model). Returns the bytes freed. */
export async function clearCache(): Promise<number> {
  if (!isTauri()) return 0;
  return invoke<number>("ai_clear_cache");
}

export function openFolder(which: "saves" | "logs") {
  if (isTauri()) void invoke("ai_open_folder", { which }).catch(() => {});
}

/** Every story forgets the memory kept from its turns and rebuilds it from its messages when
 *  it's next opened. Returns how many stories were reset. */
export async function resetMemory(): Promise<number> {
  if (!isTauri()) return 0;
  return invoke<number>("ai_memory_reset");
}

/** Writes a backup of the cards, Codex, Player Cards and stories (worlds and memory included)
 *  to the WUPI folder's Backups and shows it (src-tauri/src/backup.rs). Returns where it went. */
export async function backUp(): Promise<string | null> {
  if (!isTauri()) return null;
  return withSavedData(() => invoke<string>("app_backup"));
}

/** The backups WUPI makes on its own (src-tauri/src/backup.rs): when the newest was made,
 *  if any was, and what they take up together. */
export async function autoBackups(): Promise<{ last: number | null; bytes: number } | null> {
  if (!isTauri()) return null;
  return invoke<{ last: number | null; bytes: number }>("app_backup_status").catch(() => null);
}

/** A story that can't be read, with a good copy in an automatic backup made at `copiedAt`. */
export interface Damaged {
  id: string;
  cardId: string;
  playerId: string | null;
  copiedAt: number;
}

/** Hands over the damaged stories now, and again each time WUPI has checked them. Returns how to stop. */
export function watchDamaged(on: (list: Damaged[]) => void): () => void {
  if (!isTauri()) return () => {};
  let live = true;
  const read = () => void invoke<Damaged[]>("app_backup_damaged").then((list) => live && on(list), () => {});
  const stop = listen("backup-checked", read);
  // Asked once it's listening, so a check that ends in between isn't missed.
  void stop.then(read, read);
  return () => {
    live = false;
    void stop.then((off) => off(), () => {});
  };
}

/** Puts a damaged story's good copy in its place. Everything has to be read from disk again after. */
export async function bringBackStory(id: string): Promise<void> {
  if (!isTauri()) return;
  return withSavedData(() => invoke<void>("app_backup_story", { id }), () => true);
}

/** What bringing a backup back did: an older backup (the library as JSON) comes back as its
 *  text for the page to read; a newer one is already on disk. */
export type Restored =
  | { kind: "json"; text: string }
  | { kind: "zip"; cards: number; codex: number; players: number; stories: number; failed: string[] };

/** Asks for a backup file and brings it back. Null when nothing was picked. */
export async function restoreBackup(): Promise<Restored | null> {
  if (!isTauri()) return null;
  return withSavedData(() => invoke<Restored | null>("app_restore"), (r) => r?.kind === "zip");
}

/** A Scenario's Goal field joins its description as a "# Goal" section, which the backend cuts out
 *  of everything the storyteller AIs see and hands to the Scenarist (world.rs). A level 1
 *  heading so nothing written inside the goal can end the section early. */
function withGoal(card: NarratorContext["card"]): string {
  const goal = card.kind === "scenario" ? (card.goal ?? "").trim() : "";
  return goal ? `${card.description.trimEnd()}\n\n# Goal\n${goal}` : card.description;
}

/** The shape the backend expects. Name placeholders from imported cards ({{char}}, {{user}})
 *  are filled in here, so no AI ever reads one. */
function story(ctx: NarratorContext) {
  // Quick Play has no card written: the backend reads its setting from the first message and themes.
  const quick = isUnwritten(ctx.card);
  const name = quick ? "Narrator" : ctx.card.name;
  const char = name.trim();
  const fill = (t: string, who = char) => fillNames(t, who, ctx.player.name);
  // The story's own card comes last, so its name wins over its setting's.
  const names = { ...(ctx.setting && { [ctx.setting.kind]: ctx.setting.name }), ...(!quick && { [ctx.card.kind]: char }), player: ctx.player.name.trim() || "the player" };
  const instructions = (t = "") => fillNames(fillPrompt(t, names), char, names.player);
  return {
    chatId: ctx.chatId,
    card: { kind: ctx.card.kind, name, description: fill(withGoal(ctx.card)), cast: ctx.card.cast ?? null, quick, themes: ctx.card.themes ?? [], perspective: ctx.card.perspective ?? "" },
    setting: ctx.setting ? { kind: ctx.setting.kind, name: ctx.setting.name, description: fill(withGoal(ctx.setting), ctx.setting.name.trim()) } : null,
    members: ctx.members.map((m) => ({ name: m.name, description: fill(m.description, m.name.trim()) })),
    player: { name: ctx.player.name, description: fill(ctx.player.description, ctx.player.name) },
    codex: ctx.codex.map((e) => ({ id: e.id, keywords: e.keywords, description: fill(e.description) })),
    profile: { ...ctx.profile, narration: instructions(ctx.profile.narration) },
    systems: ctx.systems,
    history: ctx.history.map((h) => ({
      id: h.id,
      role: h.role,
      // Pasted openings can carry the same placeholders as imported cards.
      // Resolve them for play without changing saved text or earlier AI replies.
      text: h.role === "player" && !h.afterword ? fill(h.text) : h.text,
      afterword: !!h.afterword,
      epilogue: !!h.epilogue,
      finale: !!h.finale,
      opening: !!h.opening,
      nudge: fill(h.nudge ?? ""),
      cue: (h.cue ?? []).map((n) => n.trim()).filter(Boolean),
    })),
    kept: (ctx.kept ?? []).map((k) => fill(k)),
    legacy: ctx.legacy ? { previousName: ctx.legacy.previousName, epilogue: ctx.legacy.epilogue, elapsed: ctx.legacy.elapsed, began: ctx.legacy.began ?? "" } : null,
    rerollOf: ctx.rerollOf ?? null,
    reworded: ctx.reworded ?? null,
    skipUpdate: ctx.skipUpdate ?? null,
    meters: soundMeters([...(ctx.card.meters ?? []), ...(ctx.setting?.meters ?? [])]),
  };
}

/** Sent in place of text when what was streamed so far was a draft: the reply starts over
 *  after it (narration.rs RESTART). */
export const RESTART = "\u0001";

const jobId = () => crypto.randomUUID();

function onAbort(signal: AbortSignal | undefined, job: string) {
  const cancel = () => void invoke("ai_cancel", { job }).catch(() => {});
  signal?.addEventListener("abort", cancel, { once: true });
  return () => signal?.removeEventListener("abort", cancel);
}

/** Streams a narrator slot job, yielding text as it's written. `done` gets what the command returns. */
async function* streamJob<T>(command: string, ctx: NarratorContext, signal: AbortSignal | undefined, done?: (result: T) => void): AsyncGenerator<string> {
  if (!isTauri() || signal?.aborted) return;
  const job = jobId();
  const queue: string[] = [];
  let wake: (() => void) | null = null;
  let finished = false;
  let failure: unknown = null;

  const channel = new Channel<string>();
  channel.onmessage = (text) => {
    queue.push(text);
    wake?.();
  };
  const unlisten = onAbort(signal, job);
  invoke<T>(command, { story: story(ctx), job, onText: channel })
    .then((r) => done?.(r))
    .catch((e) => (failure = e))
    .finally(() => {
      finished = true;
      wake?.();
    });

  try {
    while (true) {
      if (queue.length) {
        yield queue.shift()!;
        continue;
      }
      if (finished) break;
      await new Promise<void>((r) => (wake = r));
      wake = null;
    }
    if (failure) throw failure;
  } finally {
    unlisten();
  }
}

/** Streams the narrator's next message. `onFate` hears whether the player is now dead. */
export function narrate(ctx: NarratorContext, signal?: AbortSignal, onFate?: (f: Fate) => void): AsyncGenerator<string> {
  return streamJob<Fate>("ai_narrate", ctx, signal, onFate);
}

/** The player gave up after dying: streams the epilogue. */
export function epilogue(ctx: NarratorContext, signal?: AbortSignal): AsyncGenerator<string> {
  return streamJob<void>("ai_epilogue", ctx, signal);
}

/**
 * Call whenever the story on screen changes without the narrator writing: a reply finished,
 * messages deleted, a version cycled, the story opened. The backend brings the world in line
 * (undoing deleted turns, swapping reroll versions), gets the next turn ready, and says whether
 * the player is dead. Rapid calls are fine: only the newest one does the work.
 */
export async function prewarm(ctx: NarratorContext): Promise<Fate | null> {
  if (!isTauri()) return null;
  return invoke<Fate>("ai_prewarm", { story: story(ctx) });
}

/** The story's first turn as it's being typed, last in `ctx.history` though it isn't sent: a place
 *  it sets is built meanwhile, so the first reply comes sooner. */
export function draftAhead(ctx: NarratorContext) {
  if (isTauri()) void invoke("ai_draft_ahead", { story: story(ctx) }).catch(() => {});
}

/**
 * The "Previously" recap for a player coming back after time away: one paragraph, or null when
 * they weren't gone long or the story is too short. For the player's eyes only; it never
 * becomes part of the story.
 */
export async function recap(ctx: NarratorContext): Promise<string | null> {
  if (!isTauri()) return null;
  return invoke<string | null>("ai_recap", { story: story(ctx) }).catch(() => null);
}

/** The first message of a New Life story. */
export function opening(ctx: NarratorContext, signal?: AbortSignal): AsyncGenerator<string> {
  return streamJob<void>("ai_opening", ctx, signal);
}

/**
 * New Life, once the epilogue is written: the backend works out how much time the epilogue
 * covers, copies the world to the new story's save, and moves it on that far.
 */
export async function newLife(ctx: NarratorContext, newChatId: string, playerName: string): Promise<{ elapsed: string; minutes: number }> {
  return invoke("ai_new_life", { story: story(ctx), newChatId, playerName });
}

/** Copies everything kept for a story (its world, memories and notes) to a new save that goes on
 *  in a World or Scenario. The first save stays as it was. `left` is the setting it was in: null
 *  for none, undefined when that card is gone, and then it may have been a Scenario. Returns
 *  whether the hidden plot changed: the last one's milestones and ending stay behind. */
export async function bringStory(chatId: string, newChatId: string, left: Card | null | undefined, entered: Card): Promise<boolean> {
  const plain = (c: Card) => ({ kind: c.kind, name: c.name, description: withGoal(c) });
  const from = left === undefined ? { kind: "scenario", name: "", description: "" } : left && plain(left);
  if (!isTauri()) return entered.kind === "scenario" || from?.kind === "scenario";
  return invoke<boolean>("ai_bring_story", { chatId, newChatId, left: from, entered: plain(entered) });
}

/** Copies everything kept for a story to a new save that stands where it did after its messages
 *  `kept`, with what every later one did taken back. The first save stays as it was. Returns
 *  that moment, or null for a story with no world yet. */
export async function branchStory(chatId: string, newChatId: string, kept: string[]): Promise<Glance | null> {
  if (!isTauri()) return null;
  return invoke<Glance | null>("ai_branch_story", { chatId, newChatId, kept });
}

/** Someone met in a story, as a card's name and description. */
export async function personCard(chatId: string, who: number): Promise<[name: string, description: string]> {
  return invoke("ai_person_card", { chatId, who });
}

/** Something the player character saw happen, and the message it happened in. */
export interface Happened {
  turn: string;
  at: string;
  kind: string;
  text: string;
}

/** What the player character knows about someone (World::acquaintance). */
export interface Acquaintance {
  /** Where they are now, when that's known: "Here with you", "Waiting at …", "Dead". */
  now: string | null;
  met: { turn: string; at: string; place: string | null } | null;
  seen: { turn: string; at: string; place: string | null } | null;
  happened: Happened[];
  threads: { text: string; due: string | null }[];
}

/** The people the player character knows by name, and what the story can call each. */
export async function peopleKnown(chatId: string): Promise<Called[]> {
  return isTauri() ? invoke("ai_people_known", { chatId }) : [];
}

export async function personKnown(chatId: string, who: number): Promise<Acquaintance> {
  return invoke("ai_person_known", { chatId, who });
}

/** Tries a job up to three times before giving up with the last error. Aborts aren't retried. */
export async function withRetries<T>(job: () => Promise<T>, signal?: AbortSignal): Promise<T> {
  let last: unknown;
  for (let attempt = 1; attempt <= 3; attempt++) {
    if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
    try {
      return await job();
    } catch (e) {
      last = e;
      if (attempt >= 2 && String(e).includes("No complete rewrite")) break;
      // The online storyteller already tried its ten times.
      if (String(e).includes("didn't answer after")) break;
      if (attempt < 3) await new Promise((r) => setTimeout(r, 400 * attempt));
    }
  }
  throw last;
}

/** Dev builds only: pretend the player just died, to try the death popup. */
export async function devKill(ctx: NarratorContext): Promise<Fate | null> {
  if (!isTauri() || !import.meta.env.DEV) return null;
  return invoke<Fate>("ai_dev_kill", { story: story(ctx) }).catch(() => null);
}

/** Three short Choose Your Own Adventure moves, written as the player. */
export async function suggestChoices(ctx: NarratorContext, signal?: AbortSignal): Promise<string[]> {
  if (!isTauri() || signal?.aborted) return [];
  const job = jobId();
  const unlisten = onAbort(signal, job);
  try {
    return await invoke<string[]>("ai_director", { story: story(ctx), job });
  } finally {
    unlisten();
  }
}

/** Reads a nudge the player just wrote: whether they asked for it to last ("from now on"). The
 *  turn it rides with then finds it already read. Null outside the app. */
export async function readNudge(ctx: NarratorContext, text: string): Promise<{ keep: boolean } | null> {
  if (!isTauri()) return null;
  return invoke<{ keep: boolean }>("ai_nudge_read", { story: story(ctx), text: fillNames(text, ctx.card.name.trim(), ctx.player.name) });
}

/** Writes only the highlighted part of a message again, following the optional nudge. */
export async function rewritePassage(ctx: NarratorContext, passage: Passage, instructions: string): Promise<string> {
  if (!isTauri()) return passage.selected;
  return invoke<string>("ai_author", { story: story(ctx), passage, instructions });
}

/** A Quick Play story turned into a card of its own, to play again from the start (tools.rs). */
export async function storyToCard(ctx: NarratorContext): Promise<import("@/lib/cards/designer").Draft> {
  if (!isTauri()) throw new Error("The Designer only works inside WUPI.");
  return invoke("ai_card_from_story", { story: story(ctx) });
}

/** A story closed on the play screen: the backend stops its jobs and saves its cache. */
export function storyClosed(chatId: string) {
  if (isTauri()) void invoke("ai_story_close", { chatId }).catch(() => {});
}

/** A story went to the bin: the backend lets go of its files, which stay for it to come back to. */
export async function storyBinned(chatId: string): Promise<void> {
  if (isTauri()) await invoke("ai_story_bin", { chatId });
}

/** Removes a story in the bin for good: its chat, world and notes. */
export async function storyErased(chatId: string): Promise<void> {
  if (isTauri()) await invoke("ai_story_delete", { chatId });
}
