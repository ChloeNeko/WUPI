import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";

/**
 * The first-run setup, the tour, the 0.2.1 popup and Settings > Local (src-tauri/src/setup.rs):
 * the local model WUPI always runs, what this PC can handle, and the engine and model downloads.
 *
 * Since 0.2.1 the local model is a must: it keeps track of everything behind the scenes, and it
 * tells the story too unless an online storyteller (Settings > Online) does. The engines (llama.cpp
 * for text, stable-diffusion.cpp for images) and the memory (EmbeddingGemma 2) come by themselves,
 * picked for the graphics card WUPI found, so the only choice left is the local model: Low (Gemma 4
 * E4B), which keeps track while an online storyteller narrates, High (Qwen 4 35B), which does both,
 * or Custom, one of the player's own. Its sampler follows the model chosen (setup.rs, local.rs).
 * Where each is kept, and under which name, is setup.rs's.
 */

/** The local model does everything, or an online storyteller narrates while it does the rest.
    "online" (no local model) is only ever read from a WUPI set up before 0.2.1. */
export type Mode = "local" | "both" | "online";
export type Backend = "cuda" | "vulkan" | "cpu";
/** The local model to use: WUPI's small one, its big one, or one of the player's own. */
export type Pick = "low" | "high" | "custom";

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
  /** The local model. */
  narrator: SetupItem;
  /** Which choice the local model is. Null when there's none yet. */
  pick: Pick | null;
  /** The choices already on this PC (custom: the player's own used last). */
  low: SetupItem;
  high: SetupItem;
  custom: SetupItem;
  embed: SetupItem;
  /** The image engine. */
  stable: SetupItem;
  /** This version's What's New still has to be shown (WUPI was set up by an older version). */
  news: boolean;
  /** Running from a WUPI folder with its own engine and models (a dev checkout). */
  folder: string | null;
  running: boolean;
  error: string | null;
}

/** This PC, read by the backend for the setup. */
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

/* What WUPI downloads. Sizes are the files' own. */

/** Low: Gemma 4 E4B. It keeps track of everything while an online storyteller tells the story. */
export const LOW_MODEL = {
  name: "Gemma 4 (E4B)",
  url: "https://huggingface.co/HauhauCS/Gemma-4-E4B-Uncensored-HauhauCS-Aggressive/resolve/main/Gemma-4-E4B-Uncensored-HauhauCS-Aggressive-Q6_K_P.gguf",
  bytes: 6249794528,
};

/** High: Qwen 4 35B A3B (uncensored, Heretic v3, UD-Q4_K_XL). It keeps track and
    tells the story. Two files: the model, then its n-gram table, which llama.cpp finds beside it. */
const QWEN_REPO = "https://huggingface.co/OS-Software/Qwen4-35B-A3B-Uncensored-Heretic-v3-GGUF/resolve/main";
export const HIGH_MODEL = {
  name: "Qwen 4 (35B)",
  urls: [
    `${QWEN_REPO}/Qwen4-35B-A3B-Uncensored-Heretic-v3-UD-Q4_K_XL-00001-of-00002.gguf`,
    `${QWEN_REPO}/Qwen4-35B-A3B-Uncensored-Heretic-v3-UD-Q4_K_XL-00002-of-00002.gguf`,
  ],
  bytes: 24719106144 + 11520258240,
};

/** The choices in order, as they're called on screen. */
export const PICKS: { id: Pick; label: string }[] = [
  { id: "low", label: "Low" },
  { id: "high", label: "High" },
  { id: "custom", label: "Custom" },
];

export const MEMORY_MODEL = {
  name: "EmbeddingGemma 2",
  url: "https://huggingface.co/unsloth/embeddinggemma-2-GGUF/resolve/main/embeddinggemma-2-Q8_0.gguf",
  bytes: 309855520,
};

/** llama.cpp b13435's own downloads for each build (CUDA also takes its runtime). */
export const ENGINE_BYTES: Record<Backend, number> = { cuda: 230106910 + 426314199, vulkan: 30929806, cpu: 27614131 };

/** stable-diffusion.cpp master-1248-c48ce01's own downloads for each build (CUDA also takes its runtime). */
export const STABLE_BYTES: Record<Backend, number> = { cuda: 443914317 + 563452046, vulkan: 32690988, cpu: 20657513 };

/** Who made the graphics card WUPI found. */
export type Vendor = "nvidia" | "amd" | "intel" | "none";

export const VENDOR_LABEL: Record<Vendor, string> = { nvidia: "NVIDIA", amd: "AMD", intel: "Intel", none: "No Graphics Card" };

/** The graphics card's maker, from its name, else from the engine build it wants. */
export function vendorOf(sys: SystemInfo | null, backend: Backend): Vendor {
  if (backend === "cpu") return "none";
  const n = (sys?.gpu?.name ?? "").toLowerCase();
  if (/nvidia|geforce|rtx|quadro/.test(n)) return "nvidia";
  if (/amd|radeon/.test(n)) return "amd";
  if (/intel|\barc\b/.test(n)) return "intel";
  return backend === "cuda" ? "nvidia" : "amd";
}

/** The file's own name, without the folders. */
export const fileName = (p: string | null) => (p ? (p.split(/[\\/]/).pop() ?? p) : "");

const GB = 1024 ** 3;

/** The model this PC can run best: High with a graphics card of about 12 GB, 32 GB of memory and
    room for it on the drive (a 12 GB card reports 11.9, 32 GB of memory 31.4), else Low. */
export function recommendedPick(sys: SystemInfo | null): Exclude<Pick, "custom"> {
  if (!sys) return "low";
  const vram = sys.gpu?.vram ?? 0;
  const room = sys.free === 0 || sys.free > HIGH_MODEL.bytes + 4 * GB;
  return vram >= 10 * GB && sys.ram >= 30 * GB && room ? "high" : "low";
}

/** The choice to start from: the model set up now, else what this PC runs best. */
export function startingPick(s: SetupStatus, sys: SystemInfo | null = null): Pick {
  return s.pick ?? recommendedPick(sys);
}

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

/* Calls to the backend */

/** In `bun run dev` in a plain browser, `?onboarding` (or `?tour`, or `?news` for the 0.2.1 popup)
    previews the setup with this PC made up, and downloads that only pretend. Never in a real build. */
const PREVIEW = import.meta.env.DEV && !isTauri() && typeof location !== "undefined" && /[?&](onboarding|tour|news)\b/.test(location.search);

const PREVIEW_STATUS: SetupStatus = {
  done: false,
  tour: false,
  mode: "local",
  gpu: "cuda",
  engine: { path: null, ok: false, size: 0 },
  narrator: { path: null, ok: false, size: 0 },
  pick: null,
  low: { path: null, ok: false, size: 0 },
  high: { path: null, ok: false, size: 0 },
  custom: { path: null, ok: false, size: 0 },
  embed: { path: null, ok: false, size: 0 },
  stable: { path: null, ok: false, size: 0 },
  news: false,
  folder: null,
  running: false,
  error: null,
};

export async function setupStatus(): Promise<SetupStatus | null> {
  if (PREVIEW) {
    // ?news: an older WUPI with its engine, memory and a model of its own, opening 0.2.1.
    const news = /[?&]news\b/.test(location.search);
    const had: Partial<SetupStatus> = news
      ? {
          engine: { path: "C:\\WUPI\\Engine\\cuda\\llama-server.exe", ok: true, size: 1 },
          embed: { path: "C:\\WUPI\\Models\\memory.gguf", ok: true, size: MEMORY_MODEL.bytes },
          pick: "custom",
          narrator: { path: "C:\\WUPI\\Models\\Fenrir-X-26B-A4B.i1-Q5_K_M.gguf", ok: true, size: 19132894048 },
        }
      : {};
    return { ...PREVIEW_STATUS, ...had, done: !/[?&]onboarding\b/.test(location.search), tour: news, news };
  }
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

/** Fetches the engine build for this PC. Rejects with the reason. */
export async function downloadEngine(backend: Backend, on: (p: Progress) => void): Promise<string> {
  if (PREVIEW) return pretend(ENGINE_BYTES[backend], on);
  return invoke<string>("setup_engine", { backend, on: channel(on) });
}

/** Fetches the image engine build for this PC. Rejects with the reason. */
export async function downloadStable(backend: Backend, on: (p: Progress) => void): Promise<string> {
  if (PREVIEW) return pretend(STABLE_BYTES[backend], on);
  return invoke<string>("setup_stable", { backend, on: channel(on) });
}

/** Fetches a model from its links (Hugging Face or a direct address), one file after another, and
    makes it the one WUPI runs. Rejects with the reason. */
export async function downloadModel(place: Pick | "memory", urls: string[], on: (p: Progress) => void): Promise<string> {
  if (PREVIEW) return pretend({ memory: MEMORY_MODEL, low: LOW_MODEL, high: HIGH_MODEL, custom: LOW_MODEL }[place].bytes, on);
  return invoke<string>("setup_model", { place, urls, on: channel(on) });
}

/** Goes back to a local model already on this PC. Takes effect with reloadAi. */
export async function switchModel(pick: Pick): Promise<void> {
  if (isTauri()) await invoke("setup_model_use", { place: pick });
}

/** Picks a .gguf already on this PC as the local model. Null when the picker was closed. */
export async function pickModel(): Promise<string | null> {
  return invoke<string | null>("setup_model_pick", { kind: "narrator" });
}

/** Whether a link leads to a model file. A page of a model isn't one: it can hold many. */
export const modelLink = (link: string) => /^https?:\/\/\S+\.gguf([?#]\S*)?$/i.test(link.trim());

export function cancelDownload() {
  if (PREVIEW) pretendCancel = true;
  if (isTauri()) void invoke("setup_cancel").catch(() => {});
}

/** Saves the mode and, with `done`, that the setup (or this version's What's New) is over. Takes
    effect with reloadAi. */
export async function saveSetup(mode: Exclude<Mode, "online">, done: boolean): Promise<void> {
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
export async function applySetup(mode: Exclude<Mode, "online">, done: boolean): Promise<void> {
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

export type PartId = "engine" | "narrator" | "embed" | "stable";

export interface PlanPart {
  id: PartId;
  /** What exactly it is, to tell one local model from another. */
  key: string;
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
  key: string;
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

/** The local model downloading now, or stopped halfway. */
export const planPick = (p: PlanState = plan): Pick | null => {
  const key = p.finished ? undefined : p.parts.find((x) => x.id === "narrator")?.key;
  return PICKS.find((x) => key?.split(" ")[0] === x.id)?.id ?? null;
};

/** The local model picked, when it isn't the one in use: its download, or only the change to it
    when it's already here. One of the player's own needs a `link`. */
function modelJob(status: SetupStatus, pick: Pick, link?: string): Job | null {
  const job = (label: string, bytes: number, urls: string[]): Job => ({ id: "narrator", key: `${pick} ${urls[0]}`, label, bytes, run: (on) => downloadModel(pick, urls, on) });
  if (link) return job("Your Model", 0, [link.trim()]);
  if (pick === status.pick) return null;
  if (status[pick].ok) return { id: "narrator", key: pick, label: "Your Model", bytes: 0, run: () => switchModel(pick) };
  if (pick === "low") return job("The Low Model", LOW_MODEL.bytes, [LOW_MODEL.url]);
  if (pick === "high") return job("The High Model", HIGH_MODEL.bytes, HIGH_MODEL.urls);
  return null;
}

/**
 * The downloads a choice needs, leaving out what's already on this PC: the engine, the memory,
 * the local model picked, then the image engine last, since nothing waits on it.
 */
export function jobsFor(status: SetupStatus, backend: Backend, pick: Pick, link?: string): Job[] {
  const out: Job[] = [];
  if (!status.engine.ok) out.push({ id: "engine", key: "engine", label: "The Engine", bytes: ENGINE_BYTES[backend], run: (on) => downloadEngine(backend, on) });
  if (!status.embed.ok) out.push({ id: "embed", key: "embed", label: "The Memory", bytes: MEMORY_MODEL.bytes, run: (on) => downloadModel("memory", [MEMORY_MODEL.url], on) });
  const model = modelJob(status, pick, link);
  if (model) out.push(model);
  if (!status.stable.ok) out.push({ id: "stable", key: "stable", label: "The Image Engine", bytes: STABLE_BYTES[backend], run: (on) => downloadStable(backend, on) });
  return out;
}

/** Whether a choice is ready to go: a model of the player's own has to be chosen (or on its way) first. */
export const pickReady = (status: SetupStatus, pick: Pick) => pick !== "custom" || status.custom.ok || planPick() === "custom";

/** Low only keeps track: the story needs an online storyteller. */
export const needsStoryteller = (pick: Pick) => pick === "low";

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
  // Only a queue that stopped halfway has parts to skip: one that finished is over.
  const kept = new Map(plan.finished ? [] : plan.parts.map((p) => [p.id, p]));
  // A part counts as in only when it's the same download: the local model picked may have changed.
  const had = (j: Job) => kept.get(j.id)?.state === "done" && kept.get(j.id)?.key === j.key;
  setPlan({
    parts: list.map((j) => ({ id: j.id, key: j.key, label: j.label, bytes: j.bytes, done: had(j) ? j.bytes : 0, state: had(j) ? "done" : "waiting" })),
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
      if (p.stage === "download" && p.part !== atPart) {
        base = partTotal > 0 ? base + partTotal : Math.max(0, job.bytes - p.total);
        atPart = p.part;
      }
      // A model from the player's own link has no size known ahead: it's what's arrived so far.
      const size = p.parts === 1 && p.total > 0 && p.stage === "download" ? p.total : job.bytes || base + p.total;
      let done = size;
      if (p.stage === "download") {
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
      if (job.id !== "stable") aiChanged = true;
    } catch (e) {
      // Thrown away while it ran: discardPlan has already cleared the state.
      if (gen !== generation) return;
      const why = String(e);
      const cancelled = why === "cancelled";
      patchPart(job.id, { state: cancelled ? "waiting" : "failed" });
      setPlan({ ...plan, running: false, speed: 0, error: cancelled ? null : why.charAt(0).toUpperCase() + why.slice(1) });
      // Only the image engine stopped: what the AI runs on is all in, so it starts on it anyway.
      if (job.id === "stable") await startAi();
      return;
    } finally {
      if (current === run) current = null;
    }
  }
  if (gen !== generation) return;
  setPlan({ ...plan, running: false, finished: true, speed: 0 });
  // Everything's here: start the AI on it.
  await startAi();
}

/** A part the AI runs on (the engine, the memory, the local model) came in and the AI hasn't
    started on it yet. The image engine alone doesn't restart it: nothing of the AI changed. */
let aiChanged = false;

async function startAi() {
  if (!aiChanged) return;
  aiChanged = false;
  // A WUPI that ran online only (set up before 0.2.1) moves onto its local model once all of it
  // is in, keeping the online model as its storyteller.
  const s = await setupStatus();
  if (s?.mode === "online" && s.engine.ok && s.embed.ok && s.narrator.ok) await saveSetup("both", false).catch(() => {});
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
