import type { Card } from "@/lib/cards";
import type { ChatRole } from "@/lib/chats";

/**
 * The narrator AI and its helpers for the play screen.
 *
 * TODO: route these through the Rust backend to llama.cpp once it's wired up. The backend builds the real
 * prompt (card, Codex hits, tracker state, referee outcomes) as JSON; the frontend only sends the story so far.
 *
 * Until then, dev builds use a placeholder narrator so the screen can be tried out. Release builds stay silent.
 */
const PLACEHOLDER = import.meta.env.DEV;

export interface NarratorContext {
  card: Card;
  player: { name: string; description: string };
  history: { role: ChatRole; text: string }[];
}

export interface Passage {
  before: string;
  selected: string;
  after: string;
}

const wait = (ms: number, signal?: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    const t = window.setTimeout(resolve, ms);
    signal?.addEventListener("abort", () => {
      window.clearTimeout(t);
      reject(new DOMException("Aborted", "AbortError"));
    });
  });

const pickFrom = <T,>(list: T[]) => list[Math.floor(Math.random() * list.length)];

/** Streams the narrator's next message, a few characters at a time. */
export async function* narrate(ctx: NarratorContext, signal?: AbortSignal): AsyncGenerator<string> {
  if (!PLACEHOLDER) return;
  const name = ctx.card.name.trim() || "The stranger";
  const text = pickFrom(PLACEHOLDER_REPLIES).replaceAll("{name}", name);
  await wait(1100, signal);
  for (let i = 0; i < text.length; ) {
    const n = 2 + Math.floor(Math.random() * 3);
    yield text.slice(i, i + n);
    i += n;
    await wait(22, signal);
  }
}

/** Three short Choose Your Own Adventure moves, written as the player. */
export async function suggestChoices(_ctx: NarratorContext, signal?: AbortSignal): Promise<string[]> {
  if (!PLACEHOLDER) return [];
  await wait(900, signal);
  return PLACEHOLDER_CHOICES.slice()
    .sort(() => Math.random() - 0.5)
    .slice(0, 3);
}

/** Rewrites only the highlighted part of a message, following the optional instructions. */
export async function rewritePassage(_ctx: NarratorContext, passage: Passage, _instructions: string): Promise<string> {
  if (!PLACEHOLDER) return passage.selected;
  await wait(1000);
  return passage.selected.replace(/[A-Za-z']+/g, (w) => {
    const r = PLACEHOLDER_SWAPS[w.toLowerCase()];
    if (!r) return w;
    return w[0] === w[0].toUpperCase() ? r[0].toUpperCase() + r.slice(1) : r;
  });
}

/* Placeholder content, dev only. Delete once the model is connected. */

const PLACEHOLDER_REPLIES = [
  `{name} goes quiet for a moment, weighing what you said. Somewhere outside, the wind shifts, and the air in the room seems to change with it.

"That's not what I expected you to say," {name} admits, a slow smile breaking through. "But I think I like it. Go on, then. Show me what you mean."`,
  `The moment stretches, and for a heartbeat nothing moves at all. Then {name} lets out a long breath, the kind that has been held for far too long.

"Alright," comes the answer at last, soft but certain. "We do this together. Whatever waits on the other side, we face it side by side."`,
  `A small sound breaks the silence, close enough to make you both turn. {name} steps nearer, eyes bright with sudden curiosity.

"Did you hear that?" The words come out in a whisper. "Stay close. I have a feeling this is about to get interesting."`,
];

const PLACEHOLDER_CHOICES = [
  `I hold my ground and keep my voice steady. "Tell me everything. No more secrets, not tonight."`,
  `I glance around, looking for anything out of place. Something about this feels wrong, and I want to know why before I take another step.`,
  `I let out a soft laugh to break the tension. "Well, this is not how I pictured my evening going," I say, trying to lighten the mood.`,
  `I step closer and lower my voice. "Whatever happens next, I'm with you. Just tell me what you need."`,
  `I take a slow breath and decide to trust my instincts. Without a word, I move toward the unknown, ready for whatever comes.`,
  `I pause and think it through. "Before we do anything, let's make a plan. Rushing in never ends well."`,
];

const PLACEHOLDER_SWAPS: Record<string, string> = {
  quiet: "silent", moment: "breath", slow: "gentle", smile: "grin", soft: "gentle", certain: "sure", small: "tiny",
  close: "near", bright: "shining", sudden: "quick", whisper: "murmur", stay: "keep", long: "deep", wind: "breeze",
  room: "space", silence: "hush", steps: "moves", eyes: "gaze", says: "breathes", dark: "black", cold: "chill",
  storm: "tempest", rain: "downpour", old: "ancient", great: "towering", heavy: "weighty", sad: "sorrowful",
  slowly: "carefully", softly: "quietly", quietly: "softly", walks: "wanders", looks: "glances", light: "glow",
};
