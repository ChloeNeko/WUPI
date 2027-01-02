import { invoke, isTauri } from "@tauri-apps/api/core";
import type { Card, Codex, PlayerCard } from "@/lib/cards/cards";
import type { Prefs } from "@/lib/app/prefs";

/**
 * WUPI, the assistant cat, and its tools. The Rust backend builds the prompt, holds every answer
 * to the tools that exist right now, and runs the tools that reach inside a story's world
 * (src-tauri/src/tools.rs). The loop itself, and the tools for the library, settings and
 * screen, live here and in wupiTools.ts.
 */

/** One line of what WUPI did while answering. */
export interface ActionLine {
  label: string;
  ok: boolean;
  /** Only looked, changed nothing. */
  read?: boolean;
}

/** What Undo puts back. */
export type UndoStep =
  | { kind: "card"; id: string; before: Card | null }
  | { kind: "codex"; id: string; before: Codex | null }
  | { kind: "player"; id: string; before: PlayerCard | null }
  | { kind: "prefs"; before: Partial<Prefs> }
  | { kind: "choices"; chatId: string; before: boolean }
  | { kind: "world"; chatId: string; tool: string; args: Record<string, unknown> };

export interface AssistantMessage {
  id: string;
  role: "assistant" | "user";
  text: string;
  /** The tools used for this answer, in order. */
  actions?: ActionLine[];
  /** How to take back what this answer changed, oldest first. */
  undo?: UndoStep[];
  undone?: boolean;
  /** Still working on it. */
  pending?: boolean;
  failed?: boolean;
}

/** Where the user is, sent with everything they write. */
export interface Now {
  page: string;
  user: string;
  story?: string;
  storyCard?: string;
  playingAs?: string;
  /** The Profile's pronouns and description: with a chat's first message, and after a change. */
  pronouns?: string;
  about?: string;
}

/** The conversation exactly as the model sees it. Model turns are its JSON, word for word. */
export interface Turn {
  role: "user" | "model" | "results";
  text: string;
  now?: Now;
  /** Model turns: what it thought before answering, kept while the request lasts. */
  thought?: string;
}

/** Every ref that exists right now. Codex entries have theirs once WUPI reads them. */
export interface Refs {
  cards: string[];
  characters: string[];
  codex: string[];
  players: string[];
  stories: string[];
}

export interface Call {
  tool: string;
  args: Record<string, unknown>;
}

export interface Step {
  raw: string;
  thought: string | null;
  plan: string;
  calls: Call[];
  reply: string | null;
}

export const inApp = () => isTauri();

/** One step of WUPI's loop: what it does next, or what it says. */
export async function wupiStep(messages: Turn[], refs: Refs, lastStep: boolean, signal?: AbortSignal): Promise<Step> {
  const job = crypto.randomUUID();
  const cancel = () => void invoke("ai_cancel", { job }).catch(() => {});
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    return await invoke<Step>("ai_wupi", { input: { messages, refs, lastStep }, job });
  } finally {
    signal?.removeEventListener("abort", cancel);
  }
}

/** What WUPI can hand the story on screen: words for its message box, or its choices drawer. */
interface ToStory {
  turn: string;
  choices: boolean;
}

/** Hands it over, and says whether that story took it. One just opened takes a moment to be on
 *  screen, and until then the one before it may still be there. */
export async function toStory<K extends keyof ToStory>(chatId: string, what: K, value: ToStory[K]): Promise<boolean> {
  for (let i = 0; i < 40; i++) {
    if (!window.dispatchEvent(new CustomEvent(`wupi:${what}`, { detail: { chatId, value }, cancelable: true }))) return true;
    await new Promise((r) => setTimeout(r, 50));
  }
  return false;
}

/** The story's side of `toStory`. Returns how to stop listening. */
export function onStory<K extends keyof ToStory>(chatId: string, what: K, take: (value: ToStory[K]) => void): () => void {
  const on = (e: Event) => {
    const d = (e as CustomEvent<{ chatId: string; value: ToStory[K] }>).detail;
    if (d.chatId !== chatId) return;
    e.preventDefault();
    take(d.value);
  };
  window.addEventListener(`wupi:${what}`, on);
  return () => window.removeEventListener(`wupi:${what}`, on);
}

/** One tool inside a story's world. `undo` holds the calls that take it back. */
export async function worldTool(chatId: string, tool: string, args: Record<string, unknown>): Promise<{ result: unknown; undo?: Call[] }> {
  return invoke("ai_wupi_tool", { chatId, tool, args });
}
