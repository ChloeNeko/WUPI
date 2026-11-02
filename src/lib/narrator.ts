import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import type { Card, CodexEntry } from "@/lib/cards";
import type { ChatRole, Legacy } from "@/lib/chats";
import type { Profile } from "@/lib/prefs";

/**
 * The narrator AI and its helpers for the play screen. Everything runs in the Rust backend
 * (src-tauri/src/ai), which builds the real prompts, talks to llama.cpp and keeps the world in
 * sync with the messages on screen. The frontend only sends the story so far.
 */

export interface NarratorContext {
  chatId: string;
  card: Card;
  /** Group characters: the solo characters in the group. */
  members: { name: string; description: string }[];
  player: { name: string; description: string };
  /** Entries from every Codex attached to the card. */
  codex: CodexEntry[];
  profile: Pick<Profile, "pronouns" | "tone" | "perspective" | "length">;
  history: { id: string; role: ChatRole; text: string; afterword?: boolean; epilogue?: boolean; opening?: boolean }[];
  /** The life before this one, for a New Life story. */
  legacy?: Legacy;
  /** The narrator message being rerolled (left out of history), so its world changes are kept aside. */
  rerollOf?: string;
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
}

/** The shape the backend expects. */
function story(ctx: NarratorContext) {
  return {
    chatId: ctx.chatId,
    card: { kind: ctx.card.kind, name: ctx.card.name, description: ctx.card.description, cast: ctx.card.cast ?? null },
    members: ctx.members,
    player: ctx.player,
    codex: ctx.codex.map((e) => ({ id: e.id, keywords: e.keywords, description: e.description })),
    profile: ctx.profile,
    history: ctx.history.map((h) => ({ id: h.id, role: h.role, text: h.text, afterword: !!h.afterword, epilogue: !!h.epilogue, opening: !!h.opening })),
    legacy: ctx.legacy ? { previousName: ctx.legacy.previousName, epilogue: ctx.legacy.epilogue, elapsed: ctx.legacy.elapsed } : null,
    rerollOf: ctx.rerollOf ?? null,
  };
}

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

/** Tries a job up to three times before giving up with the last error. Aborts aren't retried. */
export async function withRetries<T>(job: () => Promise<T>, signal?: AbortSignal): Promise<T> {
  let last: unknown;
  for (let attempt = 1; attempt <= 3; attempt++) {
    if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
    try {
      return await job();
    } catch (e) {
      last = e;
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

/** Rewrites only the highlighted part of a message, following the optional instructions. */
export async function rewritePassage(ctx: NarratorContext, passage: Passage, instructions: string): Promise<string> {
  if (!isTauri()) return passage.selected;
  return invoke<string>("ai_author", { story: story(ctx), passage, instructions });
}

/** A story closed on the play screen: the backend stops its jobs and saves its cache. */
export function storyClosed(chatId: string) {
  if (isTauri()) void invoke("ai_story_close", { chatId }).catch(() => {});
}

/** A story was deleted: removes its world save, cache and notes from disk. */
export function storyDeleted(chatId: string) {
  if (isTauri()) void invoke("ai_story_delete", { chatId }).catch(() => {});
}
