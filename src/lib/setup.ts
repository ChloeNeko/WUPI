import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";

/**
 * The first-run setup, the tour and Settings > Local (src-tauri/src/setup.rs): how WUPI runs its
 * AI, what this PC can handle, and the engine and model downloads.
 */

/** On this PC, on this PC with an online model for narration and tracking, or online only. */
export type Mode = "local" | "both" | "online";
export type Backend = "cuda" | "vulkan" | "cpu";
export type ModelKind = "narrator" | "embed";

export interface SetupItem {
  path: string | null;
  ok: boolean;
  size: number;
}

export interface SetupStatus {
  done: boolean;
  /** The tour that follows the setup was finished or skipped. */
  tour: boolean;
  mode: Mode;
  /** The engine build this PC's graphics card wants. */
  gpu: Backend;
  engine: SetupItem;
  narrator: SetupItem;
  embed: SetupItem;
  /** Running from a WUPI folder with its own engine and models (a dev checkout). */
  folder: string | null;
  running: boolean;
  error: string | null;
}

/** This PC, read by the backend for the setup's suggestions. */
export interface SystemInfo {
  gpu: { name: string; vram: number } | null;
  cpu: string;
  threads: number;
  ram: number;
  /** Free space where downloads go. */
  free: number;
  backend: Backend;
}

export interface Progress {
  stage: "download" | "unpack";
  part: number;
  parts: number;
  done: number;
  total: number;
}

export const MODES: { id: Mode; label: string }[] = [
  { id: "local", label: "On This PC" },
  { id: "both", label: "PC + Online" },
  { id: "online", label: "Online Only" },
];

export const BACKENDS: { id: Backend; label: string }[] = [
  { id: "cuda", label: "NVIDIA" },
  { id: "vulkan", label: "AMD or Intel" },
  { id: "cpu", label: "No GPU" },
];

/* What WUPI downloads. The storyteller is Fenrir X 26B (a Gemma 4 model, the family WUPI's prompts
   are written for) in four sizes; memory is EmbeddingGemma 2. Sizes are the files' own. */

export type TierId = "best" | "balanced" | "light" | "lightest";

/** The storyteller to get: one of the sizes, or a model of the player's own ("custom"). */
export type Pick = TierId | "custom";

export interface Tier {
  id: TierId;
  label: string;
  /** The file's quantization: how much the model was compressed to make it smaller. */
  quant: string;
  blurb: string;
  url: string;
  bytes: number;
}

/** The storyteller every size is a copy of. */
export const STORYTELLER_MODEL = "Fenrir X 26B";

const FENRIR = "https://huggingface.co/mradermacher/Fenrir-X-26B-A4B-i1-GGUF/resolve/main/Fenrir-X-26B-A4B.i1-";

export const TIERS: Tier[] = [
  { id: "best", label: "Best", quant: "Q5_K_M", blurb: "The least compressed copy: the richest, sharpest writing, and it needs the most room.", url: `${FENRIR}Q5_K_M.gguf`, bytes: 19132894048 },
  { id: "balanced", label: "Balanced", quant: "Q4_K_M", blurb: "A little more compressed: writing nearly as good as Best, about 2 GB smaller.", url: `${FENRIR}Q4_K_M.gguf`, bytes: 16796019552 },
  { id: "light", label: "Light", quant: "IQ4_XS", blurb: "Compressed further to fit smaller graphics cards. It still writes well.", url: `${FENRIR}IQ4_XS.gguf`, bytes: 13917729632 },
  { id: "lightest", label: "Lightest", quant: "IQ3_M", blurb: "The most compressed copy, so it fits the most PCs. Its writing is a little plainer.", url: `${FENRIR}IQ3_M.gguf`, bytes: 12392567136 },
];

export const MEMORY_MODEL = {
  name: "EmbeddingGemma 2",
  url: "https://huggingface.co/unsloth/embeddinggemma-2-GGUF/resolve/main/embeddinggemma-2-Q8_0.gguf",
  bytes: 309855520,
};

/** Whether a pasted link looks like a direct .gguf file (the backend checks it again). */
export function isModelLink(link: string) {
  const l = link.trim();
  return /^https?:\/\/\S+$/i.test(l) && /\.gguf$/i.test(l.split(/[?#]/)[0]);
}

/** llama.cpp b12024's own downloads for each build (CUDA also takes its runtime). */
export const ENGINE_BYTES: Record<Backend, number> = { cuda: 588692523, vulkan: 37516123, cpu: 24574821 };

const GB = 1024 ** 3;

/**
 * How a storyteller size runs here: all on the graphics card (fastest), shared with the PC's
 * memory (a Mixture of Experts model like this one still runs well that way), or not well at all.
 * Room is left for the story caches, Windows and everything else that's open.
 */
export type Fit = "gpu" | "shared" | "no";

export function fitOf(tier: Tier, sys: SystemInfo): Fit {
  const vram = sys.gpu?.vram ?? 0;
  if (sys.backend === "cpu" || vram < 6 * GB) return "no";
  if (tier.bytes + 3 * GB <= vram) return "gpu";
  if (tier.bytes + 3 * GB <= vram + sys.ram - 10 * GB) return "shared";
  return "no";
}

export const FIT_LABEL: Record<Fit, string> = {
  gpu: "Fits in Your VRAM",
  shared: "Uses VRAM + RAM",
  no: "Too Big for This PC",
};

/** What each fit means, said once under the sizes. */
export const FIT_NOTE: Record<Fit, string> = {
  gpu: "It fits in your graphics card's VRAM, the fastest way to run.",
  shared: "Your graphics card's VRAM and your PC's RAM share the work: it runs well, a little slower than all in VRAM.",
  no: "This PC doesn't have the room for it, so it may not run well.",
};

/** The graphics card's name without the maker's marks: "GeForce RTX 5070 Ti Laptop GPU". */
export function gpuName(sys: SystemInfo) {
  return (sys.gpu?.name ?? "")
    .replace(/\((R|TM)\)/gi, "")
    .replace(/^NVIDIA\s+/i, "")
    .replace(/\s+(GPU|Graphics)$/i, "")
    .replace(/\s+/g, " ")
    .trim();
}

const SOLD = [2, 3, 4, 6, 8, 10, 12, 16, 20, 24, 32, 48, 64, 96, 128, 192, 256];

/** Memory as it's sold: 12820938752 bytes (11.9 GB that Windows can see) is "12 GB", and the
    31.4 GB a 32 GB laptop reports is "32 GB". */
export function gb(n: number) {
  const v = n / GB;
  const sold = SOLD.find((s) => v <= s && v >= s * 0.9);
  return `${sold ?? Math.round(v)} GB`;
}

export interface Advice {
  mode: Mode;
  tier: TierId;
  /** Why, in a sentence about this PC. */
  why: string;
}

/** What this PC should do: the best storyteller that runs well here, else Online Only. */
export function advise(sys: SystemInfo): Advice {
  const full = TIERS.find((t) => fitOf(t, sys) === "gpu");
  const shared = TIERS.find((t) => fitOf(t, sys) === "shared");
  const card = gpuName(sys) || "graphics card";
  if (full) return { mode: "local", tier: full.id, why: `Your ${card} can run WUPI's storyteller all on its own, the fastest way to play.` };
  if (shared)
    return {
      mode: "local",
      tier: shared.id,
      why: `Your ${card} and ${gb(sys.ram)} of memory can run WUPI's storyteller together. Private, free, and it works offline.`,
    };
  if (sys.backend === "cpu" || !sys.gpu)
    return { mode: "online", tier: "lightest", why: "WUPI didn't find a graphics card it can use, so an online model will tell your stories much faster." };
  return {
    mode: "online",
    tier: "lightest",
    why: `Your ${card} has ${gb(sys.gpu.vram)} of VRAM, less than WUPI's storyteller needs. An online model is the smoother choice.`,
  };
}

/* Calls to the backend */

/** In `bun run dev` in a plain browser, `?onboarding` (or `?tour`) previews the setup with this
    PC made up, and downloads that only pretend. Never in a real build. */
const PREVIEW = import.meta.env.DEV && !isTauri() && typeof location !== "undefined" && /[?&](onboarding|tour)\b/.test(location.search);

const PREVIEW_STATUS: SetupStatus = {
  done: false,
  tour: false,
  mode: "local",
  gpu: "cuda",
  engine: { path: null, ok: false, size: 0 },
  narrator: { path: null, ok: false, size: 0 },
  embed: { path: null, ok: false, size: 0 },
  folder: null,
  running: false,
  error: null,
};

export async function setupStatus(): Promise<SetupStatus | null> {
  if (PREVIEW) return { ...PREVIEW_STATUS, done: !/[?&]onboarding\b/.test(location.search) };
  if (!isTauri()) return null;
  return invoke<SetupStatus>("setup_status").catch(() => null);
}

export async function systemInfo(): Promise<SystemInfo | null> {
  if (PREVIEW) {
    await new Promise((r) => setTimeout(r, 900));
    return { gpu: { name: "NVIDIA GeForce RTX 5070 Ti Laptop GPU", vram: 12820938752 }, cpu: "Intel(R) Core(TM) Ultra 9 275HX", threads: 24, ram: 33752997888, free: 412 * GB, backend: "cuda" };
  }
  if (!isTauri()) return null;
  return invoke<SystemInfo>("setup_system").catch(() => null);
}

/** Where the app starts: the setup, the tour that follows it, or straight in. */
export async function startPhase(): Promise<"setup" | "tour" | "app"> {
  const s = await setupStatus();
  if (!s) return "app";
  if (!s.done) return "setup";
  return s.tour ? "app" : "tour";
}

function channel(on: (p: Progress) => void) {
  const c = new Channel<Progress>();
  c.onmessage = on;
  return c;
}

/** Downloads that only pretend, for the browser preview. */
async function pretend(bytes: number, on: (p: Progress) => void) {
  for (let i = 1; i <= 20; i++) {
    await new Promise((r) => setTimeout(r, 250));
    if (pretendCancel) {
      pretendCancel = false;
      throw "cancelled";
    }
    on({ stage: "download", part: 1, parts: 1, done: (bytes * i) / 20, total: bytes });
  }
  return "preview";
}
let pretendCancel = false;

/** Fetches the engine build for this PC (or the one picked). Rejects with the reason. */
export async function downloadEngine(backend: Backend, on: (p: Progress) => void): Promise<string> {
  if (PREVIEW) return pretend(ENGINE_BYTES[backend], on);
  return invoke<string>("setup_engine", { backend, on: channel(on) });
}

/** Fetches a model from a link (Hugging Face or a direct address). Rejects with the reason. */
export async function downloadModel(kind: ModelKind, url: string, on: (p: Progress) => void): Promise<string> {
  if (PREVIEW) return pretend(kind === "embed" ? MEMORY_MODEL.bytes : TIERS[0].bytes, on);
  return invoke<string>("setup_model_link", { kind, url, on: channel(on) });
}

/** Picks a .gguf already on this PC. Null when the picker was closed. */
export async function pickModel(kind: ModelKind): Promise<string | null> {
  return invoke<string | null>("setup_model_pick", { kind });
}

export function cancelDownload() {
  if (PREVIEW) pretendCancel = true;
  if (isTauri()) void invoke("setup_cancel").catch(() => {});
}

/** Saves the mode and, with `done`, that the setup is over. Takes effect with reloadAi. */
export async function saveSetup(mode: Mode, done: boolean): Promise<void> {
  if (isTauri()) await invoke("setup_save", { mode, done });
}

/** Starts the AI again on what's set up now. Null when it started, else why it couldn't. */
export async function reloadAi(): Promise<string | null> {
  if (!isTauri()) return null;
  return invoke("ai_reload")
    .then(() => null)
    .catch((e) => String(e));
}

/** Saves the mode, then starts the AI on it. Rejects when the AI couldn't start. */
export async function applySetup(mode: Mode, done: boolean): Promise<void> {
  await saveSetup(mode, done);
  const why = await reloadAi();
  if (why) throw why;
}

export async function tourDone(): Promise<void> {
  if (isTauri()) await invoke("setup_tour_done").catch(() => {});
}

/** 19132894048 is "17.8 GB". */
export function bytes(n: number) {
  if (n >= 100 * 1024 ** 3) return `${Math.round(n / 1024 ** 3)} GB`;
  if (n >= 1024 ** 3) return `${(n / 1024 ** 3).toFixed(1)} GB`;
  if (n >= 1024 ** 2) return `${Math.round(n / 1024 ** 2)} MB`;
  return `${Math.max(n > 0 ? 1 : 0, Math.round(n / 1024))} KB`;
}

/* The download queue: everything the local model needs, one after another, kept going in the
   background through the setup, the tour and the app. When the last part is in, the AI starts. */

export type PartId = "engine" | "narrator" | "embed";

export interface PlanPart {
  id: PartId;
  label: string;
  bytes: number;
  done: number;
  state: "waiting" | "active" | "done" | "failed";
}

export interface PlanState {
  parts: PlanPart[];
  running: boolean;
  /** Why the queue stopped, when it failed. */
  error: string | null;
  /** Every part arrived. */
  finished: boolean;
  /** How fast the part downloading now is coming in, in bytes a second (0 until known). */
  speed: number;
}

export interface Job {
  id: PartId;
  label: string;
  bytes: number;
  run: (on: (p: Progress) => void) => Promise<unknown>;
}

let plan: PlanState = { parts: [], running: false, error: null, finished: false, speed: 0 };
let jobs: Job[] = [];
const planListeners = new Set<() => void>();

function setPlan(next: PlanState) {
  plan = next;
  planListeners.forEach((l) => l());
}

function patchPart(id: PartId, patch: Partial<PlanPart>) {
  setPlan({ ...plan, parts: plan.parts.map((p) => (p.id === id ? { ...p, ...patch } : p)) });
}

export function usePlan(): PlanState {
  return useSyncExternalStore(
    (l) => {
      planListeners.add(l);
      return () => planListeners.delete(l);
    },
    () => plan,
  );
}

/** 1468006 bytes a second is "1.4 MB/s". */
export function rate(bps: number) {
  if (bps >= 1024 ** 3) return `${(bps / 1024 ** 3).toFixed(1)} GB/s`;
  if (bps >= 1024 ** 2) return `${(bps / 1024 ** 2).toFixed(1)} MB/s`;
  return `${Math.max(1, Math.round(bps / 1024))} KB/s`;
}

/** Seconds left, said roughly: "About 4 Min Left", "About 2 Hr 10 Min Left". */
export function timeLeft(seconds: number) {
  if (!Number.isFinite(seconds) || seconds <= 0) return "";
  if (seconds < 60) return "Less Than a Minute Left";
  const min = Math.round(seconds / 60);
  if (min < 60) return `About ${min} Min Left`;
  // Past an hour, to the nearest five minutes.
  const r = Math.round(min / 5) * 5;
  const h = Math.floor(r / 60);
  const m = r % 60;
  return `About ${h} Hr${m > 0 ? ` ${m} Min` : ""} Left`;
}

/** The part downloading now, which of how many it is, and how long it and the rest have left. */
export function planNow(p: PlanState) {
  const index = p.parts.findIndex((x) => x.state === "active");
  const part = index >= 0 ? p.parts[index] : undefined;
  const rest = p.parts.reduce((n, x) => n + Math.max(0, x.bytes - x.done), 0);
  return {
    part,
    index,
    count: p.parts.length,
    share: part && part.bytes > 0 ? Math.min(1, part.done / part.bytes) : 0,
    partLeft: part && p.speed > 0 ? (part.bytes - part.done) / p.speed : 0,
    allLeft: p.speed > 0 ? rest / p.speed : 0,
  };
}

/** How far the whole queue is, 0 to 1. */
export function planShare(p: PlanState) {
  const total = p.parts.reduce((n, x) => n + x.bytes, 0);
  return total > 0 ? p.parts.reduce((n, x) => n + Math.min(x.done, x.bytes), 0) / total : 0;
}

/**
 * The downloads a choice needs, leaving out what's already on this PC: the engine, the memory,
 * then the storyteller (a size, or with `pick` "custom" the model at `link`, whose size is only
 * known once it starts). A custom pick without a link has no storyteller to fetch.
 */
export function jobsFor(status: SetupStatus, backend: Backend, pick: Pick, link = ""): Job[] {
  const out: Job[] = [];
  if (!status.engine.ok) out.push({ id: "engine", label: "The Engine", bytes: ENGINE_BYTES[backend], run: (on) => downloadEngine(backend, on) });
  if (!status.embed.ok) out.push({ id: "embed", label: "The Memory", bytes: MEMORY_MODEL.bytes, run: (on) => downloadModel("embed", MEMORY_MODEL.url, on) });
  if (!status.narrator.ok) {
    if (pick === "custom") {
      const url = link.trim();
      if (isModelLink(url)) out.push({ id: "narrator", label: "The Storyteller", bytes: 0, run: (on) => downloadModel("narrator", url, on) });
    } else {
      const t = TIERS.find((x) => x.id === pick) ?? TIERS[0];
      out.push({ id: "narrator", label: "The Storyteller", bytes: t.bytes, run: (on) => downloadModel("narrator", t.url, on) });
    }
  }
  return out;
}

/** Bumped when the queue is thrown away, so a run still winding down leaves the state alone. */
let generation = 0;
/** The part downloading now. */
let current: Promise<unknown> | null = null;
const EMPTY_PLAN: PlanState = { parts: [], running: false, error: null, finished: false, speed: 0 };

/** Downloads each part in turn. Parts already in from an earlier run are skipped. */
export async function startPlan(list: Job[]): Promise<void> {
  if (plan.running || discarding) return;
  const gen = ++generation;
  jobs = list;
  const kept = new Map(plan.parts.map((p) => [p.id, p]));
  setPlan({
    parts: list.map((j) => ({ id: j.id, label: j.label, bytes: j.bytes, done: kept.get(j.id)?.state === "done" ? j.bytes : 0, state: kept.get(j.id)?.state === "done" ? "done" : "waiting" })),
    running: list.length > 0,
    error: null,
    finished: false,
    speed: 0,
  });
  for (const job of list) {
    if (plan.parts.find((p) => p.id === job.id)?.state === "done") continue;
    if (gen !== generation) return;
    setPlan({ ...plan, speed: 0 });
    patchPart(job.id, { state: "active", done: 0 });
    // An engine can be two downloads, one after the other: their bytes add up. A first file
    // already fetched by an earlier try is skipped, so it counts as in.
    let base = 0;
    let atPart = 1;
    let partTotal = 0;
    // How fast it's coming in, smoothed so the time left doesn't jump around.
    let speed = 0;
    let sampledAt = 0;
    let sampledBytes = 0;
    const run = job.run((p) => {
      if (gen !== generation) return;
      const size = p.parts === 1 && p.total > 0 && p.stage === "download" ? p.total : job.bytes;
      let done = size;
      if (p.stage === "download") {
        if (p.part !== atPart) {
          base = partTotal > 0 ? base + partTotal : Math.max(0, job.bytes - p.total);
          atPart = p.part;
        }
        if (p.total > 0) partTotal = p.total;
        done = Math.min(size, base + p.done);
        const now = performance.now();
        if (sampledAt === 0) {
          sampledAt = now;
          sampledBytes = done;
        } else if (now - sampledAt >= 700) {
          const rate = ((done - sampledBytes) * 1000) / (now - sampledAt);
          if (rate >= 0) speed = speed > 0 ? speed * 0.65 + rate * 0.35 : rate;
          sampledAt = now;
          sampledBytes = done;
        }
      }
      setPlan({ ...plan, speed: p.stage === "download" ? speed : 0, parts: plan.parts.map((x) => (x.id === job.id ? { ...x, done, bytes: size } : x)) });
    });
    current = run;
    try {
      await run;
      if (gen !== generation) return;
      patchPart(job.id, { state: "done", done: plan.parts.find((p) => p.id === job.id)?.bytes ?? job.bytes });
    } catch (e) {
      // Thrown away while it ran: discardPlan has already cleared the state.
      if (gen !== generation) return;
      const why = String(e);
      const cancelled = why === "cancelled";
      patchPart(job.id, { state: cancelled ? "waiting" : "failed" });
      setPlan({ ...plan, running: false, speed: 0, error: cancelled ? null : why.charAt(0).toUpperCase() + why.slice(1) });
      return;
    } finally {
      if (current === run) current = null;
    }
  }
  if (gen !== generation) return;
  setPlan({ ...plan, running: false, finished: true, speed: 0 });
  // Everything's here: start the AI on it.
  await reloadAi();
}

/** Picks the queue up again after it stopped. */
export function retryPlan() {
  void startPlan(jobs);
}

/** Pauses the queue: what's half fetched stays, so Try Again picks up from there. */
export function cancelPlan() {
  if (plan.running) cancelDownload();
}

let discarding = false;

/**
 * Cancels the queue for good: the download in progress stops and its half fetched files are
 * deleted (setup.rs setup_discard). Parts that already finished stay installed. Afterwards the
 * queue is empty, so the setup or Settings > Local can start it again from nothing.
 */
export async function discardPlan(): Promise<void> {
  if (discarding) return;
  discarding = true;
  // From here the queue starts nothing new and leaves the state alone.
  generation++;
  const running = current;
  try {
    if (running) {
      // Asked again until it has stopped: a cancel can reach the backend a moment before the
      // download it's meant for takes its slot (which clears it). An engine being unpacked
      // finishes first, as it would anyway.
      let stopped = false;
      void running.then(
        () => (stopped = true),
        () => (stopped = true),
      );
      while (!stopped) {
        cancelDownload();
        await new Promise((r) => setTimeout(r, 150));
      }
    }
    if (isTauri()) await invoke("setup_discard");
  } catch {
    // The files stay; the queue is still emptied, and the next try starts over them.
  } finally {
    discarding = false;
    jobs = [];
    setPlan(EMPTY_PLAN);
  }
}
