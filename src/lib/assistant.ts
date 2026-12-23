import { invoke, isTauri } from "@tauri-apps/api/core";
import type { Card, Codex, PlayerCard } from "@/lib/cards";
import type { Prefs } from "@/lib/prefs";

/**
 * WUPI, the assistant cat, and its tools. The Rust backend builds the prompt, holds every answer
 * to the tools that exist right now, and runs the tools that reach inside a story's world
 * (src-tauri/src/ai/wupi.rs). The loop itself, and the tools for the library, settings and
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
  /** User turns: the app help found for it (empty when none fit). Rust finds it once; it's sent back so the turn reads the same every step. */
  help?: string;
  /** Model turns: what it thought before answering, kept while the request lasts. */
  thought?: string;
}

/** Every ref that exists right now. */
export interface Refs {
  cards: string[];
  characters: string[];
  codex: string[];
  entries: string[];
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
  /** The help found for the newest user turn, when this step looked for it. */
  help: string | null;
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

/** One app help topic, whole (the app_help tool). */
export async function appHelp(topic: string): Promise<string> {
  return invoke("ai_wupi_help", { topic });
}

/** One tool inside a story's world. `undo` holds the calls that take it back. */
export async function worldTool(chatId: string, tool: string, args: Record<string, unknown>): Promise<{ result: unknown; undo?: Call[] }> {
  return invoke("ai_wupi_tool", { chatId, tool, args });
}
