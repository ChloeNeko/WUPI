import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * Settings > Online: an online model taking over narration (src-tauri/src/ai/api.rs); tracking stays local.
 * WUPI stays on the local model unless one is set up and connected, and falls back to it
 * whenever the API fails. On connecting, WUPI finds out what the model takes (`Caps`), and only
 * ever sends that.
 */

export type Provider = "claude" | "deepseek" | "gemini" | "nanogpt" | "openai" | "openrouter" | "zai" | "custom";
/** The levels a model can take, as providers spell them. Settings offers Off, Low, Medium and
 *  High, and older versions saved Default too. */
export type Thinking = "default" | "off" | "minimal" | "low" | "medium" | "high" | "max";
export type ThinkingPick = "off" | "low" | "medium" | "high";

/** One online storyteller profile. The one in use narrates (`narration` on); none in use, the
    local model does. */
export interface ApiConfig {
  /** Empty until it's first saved. */
  id: string;
  /** Left empty, the provider's name. */
  name: string;
  provider: Provider;
  baseUrl: string;
  key: string;
  model: string;
  narration: boolean;
  /** Always on since 0.2.3; kept so older settings read. (A turn the online storyteller never
      answers isn't written: ApiNotice asks whether the local model takes over.) */
  localBackup: boolean;
  tracking: boolean;
  thinking: Thinking;
  temperature: number;
  topP: number;
  topK: number;
  minP: number;
  repetitionPenalty: number;
  frequencyPenalty: number;
  presencePenalty: number;
}

/** What the connected model takes. */
export interface Caps {
  /** Sampler settings by API name: temperature, top_p, top_k, min_p, repetition_penalty, ... */
  params: string[];
  /** Thinking levels it takes, besides Default. */
  thinking: Thinking[];
  json: "schema" | "object" | "none";
}

export interface ApiStatus {
  state: "off" | "checking" | "connected" | "failed";
  error: string | null;
  caps: Caps | null;
}

/** Every provider, in alphabetical order, with Custom (any other address) last. Each takes
    OpenAI's chat format at its address (Claude and Gemini through their compatibility layers). */
export const PROVIDERS: { id: Provider; label: string; url: string }[] = [
  { id: "claude", label: "Claude", url: "https://api.anthropic.com/v1" },
  { id: "deepseek", label: "DeepSeek", url: "https://api.deepseek.com/v1" },
  { id: "gemini", label: "Gemini", url: "https://generativelanguage.googleapis.com/v1beta/openai" },
  { id: "nanogpt", label: "NanoGPT", url: "https://api.nano-gpt.com/api/v1" },
  { id: "openai", label: "OpenAI", url: "https://api.openai.com/v1" },
  { id: "openrouter", label: "OpenRouter", url: "https://openrouter.ai/api/v1" },
  { id: "zai", label: "Z.ai", url: "https://api.z.ai/api/paas/v4" },
  { id: "custom", label: "Custom", url: "" },
];

const EFFORTS: Thinking[] = ["minimal", "low", "medium", "high", "max"];

/**
 * The level a pick really sends, from those the model takes: Low is the least it takes above
 * off, High the most, Medium medium. A pick it can't do falls back to Off, or to its lowest when
 * thinking can't be turned off; "default" (nothing sent) when it takes no level at all. Mirrors
 * api::thinking_level in src-tauri/src/ai/api.rs.
 */
export function resolveThinking(chosen: Thinking, offered: Thinking[]): Thinking {
  const efforts = EFFORTS.filter((l) => offered.includes(l));
  const pick =
    chosen === "off"
      ? offered.includes("off") ? "off" : undefined
      : chosen === "low" || chosen === "minimal"
        ? efforts[0]
        : chosen === "medium"
          ? offered.includes("medium") ? "medium" : undefined
          : chosen === "high" || chosen === "max"
            ? efforts[efforts.length - 1]
            : undefined;
  return pick ?? (offered.includes("off") ? "off" : (efforts[0] ?? "default"));
}

const PICKS: { id: ThinkingPick; label: string }[] = [
  { id: "off", label: "Off" },
  { id: "low", label: "Low" },
  { id: "medium", label: "Medium" },
  { id: "high", label: "High" },
];

/**
 * The thinking choices worth showing for a model: only those it can do, and never two that come
 * to the same level (a model with one effort shows High, not Low and High).
 */
export function thinkingChoices(offered: Thinking[]): { id: ThinkingPick; label: string; level: Thinking }[] {
  const seen = new Map<Thinking, ThinkingPick>();
  for (const id of ["off", "high", "medium", "low"] as ThinkingPick[]) {
    const level = resolveThinking(id, offered);
    // A pick that only lands on the fallback isn't one the model has.
    const real = id === "off" ? level === "off" : id === "medium" ? level === "medium" : level !== "off" && level !== "default";
    if (real && !seen.has(level)) seen.set(level, id);
  }
  return PICKS.filter((p) => [...seen.values()].includes(p.id)).map((p) => ({ ...p, level: resolveThinking(p.id, offered) }));
}

/** The sampler settings: their API name, where they live in ApiConfig, their range and step. */
export const SAMPLERS: { param: string; key: keyof ApiConfig; label: string; min: number; max: number; step: number }[] = [
  { param: "temperature", key: "temperature", label: "Temperature", min: 0, max: 2, step: 0.05 },
  { param: "top_p", key: "topP", label: "Top P", min: 0, max: 1, step: 0.01 },
  { param: "top_k", key: "topK", label: "Top K", min: 0, max: 200, step: 1 },
  { param: "min_p", key: "minP", label: "Min P", min: 0, max: 1, step: 0.01 },
  { param: "repetition_penalty", key: "repetitionPenalty", label: "Repetition Penalty", min: 1, max: 2, step: 0.01 },
  { param: "frequency_penalty", key: "frequencyPenalty", label: "Frequency Penalty", min: -2, max: 2, step: 0.05 },
  { param: "presence_penalty", key: "presencePenalty", label: "Presence Penalty", min: -2, max: 2, step: 0.05 },
];

/** The local narrator's own sampler (src-tauri/src/ai/profiles.rs). */
export const SAMPLER_DEFAULTS: Pick<ApiConfig, "temperature" | "topP" | "topK" | "minP" | "repetitionPenalty" | "frequencyPenalty" | "presencePenalty"> = {
  temperature: 1,
  topP: 1,
  topK: 64,
  minP: 0.1,
  repetitionPenalty: 1,
  frequencyPenalty: 0,
  presencePenalty: 0,
};

export async function getApi(): Promise<ApiConfig | null> {
  if (!isTauri()) return null;
  return invoke<ApiConfig>("ai_api_get").catch(() => null);
}

/** Saves the profile (a new one when it has no id yet) and puts it in use when its narration is
    on. Resolves with it as saved, its id and name filled in. */
export async function setApi(config: ApiConfig): Promise<ApiConfig> {
  if (!isTauri()) return config;
  return invoke<ApiConfig>("ai_api_set", { config });
}

/** Every profile kept, and the one in use (none: the local model tells the story). */
export interface ApiProfiles {
  profiles: ApiConfig[];
  active: string | null;
}

export async function getProfiles(): Promise<ApiProfiles | null> {
  if (!isTauri()) return null;
  return invoke<ApiProfiles>("ai_api_profiles").catch(() => null);
}

/** The storyteller was switched from outside Settings > Online, which reads it again. */
export const STORYTELLER_CHANGED = "wupi:storyteller-changed";

/** Puts a profile in use, or none (null): the local model tells the story. */
export async function pickProfile(id: string | null): Promise<ApiProfiles> {
  return invoke<ApiProfiles>("ai_api_profile_use", { id });
}

export async function deleteProfile(id: string): Promise<ApiProfiles> {
  return invoke<ApiProfiles>("ai_api_profile_delete", { id });
}

/** A model the connected API offers: the id requests send, and its name when the provider gives one. */
export interface ModelInfo {
  id: string;
  name: string;
}

/** The models the API at this address lists, asked with the address and key on screen (nothing
    has to be saved first). Rejects with why, in plain words. */
export async function listModels(baseUrl: string, key: string, provider: Provider): Promise<ModelInfo[]> {
  if (!isTauri()) return [];
  return invoke<ModelInfo[]>("ai_api_models", { baseUrl, key, provider });
}

export async function apiStatus(): Promise<ApiStatus | null> {
  if (!isTauri()) return null;
  return invoke<ApiStatus>("ai_api_status").catch(() => null);
}

/** Connects again and finds out once more what the model takes. */
export function checkApi() {
  if (isTauri()) void invoke("ai_api_check").catch(() => {});
}

/** Narration meant for the online storyteller didn't reach it (api.rs `notify`). */
export interface ApiNotice {
  seq: number;
  /** connect: the connection check failed. turn: a turn went to the local model, or nowhere. */
  kind: "connect" | "turn";
  /** What went wrong, in plain words. */
  reason: string;
  /** What the provider said. */
  detail: string;
  /** The local model wrote the turn instead; false: nothing was written (Local Backup off). */
  local: boolean;
}

/** The newest notice, and each new one as it's sent. Returns how to stop listening. */
export function watchApiNotices(on: (n: ApiNotice) => void): () => void {
  if (!isTauri()) return () => {};
  let live = true;
  void invoke<ApiNotice | null>("ai_api_notice")
    .then((n) => live && n && on(n))
    .catch(() => {});
  const stop = listen<ApiNotice>("api-notice", (e) => live && on(e.payload));
  return () => {
    live = false;
    void stop.then((f) => f()).catch(() => {});
  };
}

/* The local narrator (src-tauri/src/ai/local.rs): its sampler, and words it may never write. */

export interface LocalConfig {
  temperature: number;
  topK: number;
  topP: number;
  minP: number;
  repeatPenalty: number;
  dry: number;
  presencePenalty: number;
  bannedWords: string[];
}

export const LOCAL_SAMPLERS: { key: keyof Omit<LocalConfig, "bannedWords">; label: string; min: number; max: number; step: number }[] = [
  { key: "temperature", label: "Temperature", min: 0, max: 2, step: 0.05 },
  { key: "topK", label: "Top K", min: 0, max: 200, step: 1 },
  { key: "topP", label: "Top P", min: 0, max: 1, step: 0.01 },
  { key: "minP", label: "Min P", min: 0, max: 1, step: 0.01 },
  { key: "repeatPenalty", label: "Repetition Penalty", min: 1, max: 2, step: 0.01 },
  { key: "presencePenalty", label: "Presence Penalty", min: 0, max: 2, step: 0.05 },
  { key: "dry", label: "DRY", min: 0, max: 2, step: 0.05 },
];

/** What the Gemma narrator was tuned with: the fallback when the backend can't say. */
export const LOCAL_DEFAULTS: Omit<LocalConfig, "bannedWords"> = { temperature: 1, topK: 64, topP: 1, minP: 0.1, repeatPenalty: 1, dry: 0.8, presencePenalty: 0 };

/** The sampler the local model chosen now was made to write with (Gemma's or Qwen's). */
export async function getLocalDefaults(): Promise<Omit<LocalConfig, "bannedWords">> {
  if (!isTauri()) return LOCAL_DEFAULTS;
  const d = await invoke<LocalConfig>("setup_sampler_defaults").catch(() => null);
  if (!d) return LOCAL_DEFAULTS;
  const { bannedWords: _, ...sampler } = d;
  return sampler;
}

export async function getLocal(): Promise<LocalConfig | null> {
  if (!isTauri()) return null;
  return invoke<LocalConfig>("ai_local_get").catch(() => null);
}

export async function setLocal(config: LocalConfig): Promise<void> {
  if (isTauri()) await invoke("ai_local_set", { config });
}

/* Phrases learned from the player's rerolls and edits (src-tauri/src/ai/phrases.rs). The local
   narrator is steered past them like banned words. */

export async function getPhrases(): Promise<string[] | null> {
  if (!isTauri()) return null;
  return invoke<string[]>("ai_phrases_get").catch(() => null);
}

/** Takes a phrase off the list for good. Returns the list as it is now. */
export async function forgetPhrase(phrase: string): Promise<string[]> {
  return invoke<string[]>("ai_phrases_forget", { phrase });
}
