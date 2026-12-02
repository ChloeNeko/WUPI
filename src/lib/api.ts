import { invoke, isTauri } from "@tauri-apps/api/core";

/**
 * Settings > API: an online model taking over narration and tracking (src-tauri/src/ai/api.rs).
 * WUPI stays on the local model unless one is set up and connected, and falls back to it
 * whenever the API fails. On connecting, WUPI finds out what the model takes (`Caps`), and only
 * ever sends that.
 */

export type Provider = "openrouter" | "openai" | "deepseek" | "zai" | "custom";
export type Thinking = "default" | "off" | "minimal" | "low" | "medium" | "high" | "max";

export interface ApiConfig {
  provider: Provider;
  baseUrl: string;
  key: string;
  model: string;
  narration: boolean;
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

export const PROVIDERS: { id: Provider; label: string; url: string }[] = [
  { id: "openrouter", label: "OpenRouter", url: "https://openrouter.ai/api/v1" },
  { id: "openai", label: "OpenAI", url: "https://api.openai.com/v1" },
  { id: "deepseek", label: "DeepSeek", url: "https://api.deepseek.com/v1" },
  { id: "zai", label: "Z.ai", url: "https://api.z.ai/api/paas/v4" },
  { id: "custom", label: "Custom", url: "" },
];

export const THINKING: { id: Thinking; label: string }[] = [
  { id: "default", label: "Default" },
  { id: "off", label: "Off" },
  { id: "minimal", label: "Minimal" },
  { id: "low", label: "Low" },
  { id: "medium", label: "Medium" },
  { id: "high", label: "High" },
  { id: "max", label: "Max" },
];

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

export async function setApi(config: ApiConfig): Promise<void> {
  if (isTauri()) await invoke("ai_api_set", { config });
}

export async function apiStatus(): Promise<ApiStatus | null> {
  if (!isTauri()) return null;
  return invoke<ApiStatus>("ai_api_status").catch(() => null);
}

/** Connects again and finds out once more what the model takes. */
export function checkApi() {
  if (isTauri()) void invoke("ai_api_check").catch(() => {});
}
