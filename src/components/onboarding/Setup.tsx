import { openUrl } from "@tauri-apps/plugin-opener";
import { ArrowLeft, ArrowRight, Check, Compass, Cpu, Download, ExternalLink, HardDrive, MemoryStick, Monitor, X, type LucideIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { PawLogo } from "@/components/brand/PawLogo";
import { Button } from "@/components/common/Button";
import { Input } from "@/components/common/Field";
import { ModelSelect } from "@/components/common/ModelSelect";
import { Select } from "@/components/common/Select";
import { LocalPlan } from "@/components/onboarding/LocalPlan";
import { PROVIDERS, apiStatus, getApi, setApi, type ApiConfig, type ApiStatus, type Provider } from "@/lib/api";
import { usePrefs } from "@/lib/prefs";
import {
  bytes,
  gb,
  gpuName,
  jobsFor,
  needsStoryteller,
  pickReady,
  reloadAi,
  saveSetup,
  setupStatus,
  startPlan,
  startingPick,
  systemInfo,
  tourDone,
  usePlan,
  type Backend,
  type Pick,
  type SetupStatus,
  type SystemInfo,
} from "@/lib/setup";
import { cn } from "@/lib/utils";

type Step = "hello" | "local" | "storyteller" | "ready";

const STEPS: Step[] = ["hello", "local", "storyteller", "ready"];

export function Heading({ title, sub }: { title: string; sub?: ReactNode }) {
  return (
    <div className="mb-6 text-center">
      <h2 className="font-display text-[30px] font-semibold tracking-wide">{title}</h2>
      {sub && <p className="mx-auto mt-2 max-w-xl text-[15px] leading-relaxed text-muted-foreground">{sub}</p>}
    </div>
  );
}

/* Hello, and a name */

function Hello() {
  const { prefs, setPrefs } = usePrefs();
  return (
    <div className="flex flex-col items-center text-center">
      <div className="welcome-logo relative mb-6">
        <PawLogo className="relative size-28" />
      </div>
      <h2 className="font-display text-[38px] font-semibold tracking-wide">Welcome to WUPI</h2>
      <p className="mt-1 font-display text-[13px] tracking-[0.16em] text-faint">World User Performance Interface</p>
      <p className="mt-5 max-w-lg text-[15.5px] leading-relaxed text-muted-foreground">
        Your own storyteller. Make characters and worlds, then step into a story that remembers everything and keeps the world alive around you.
      </p>
      <label htmlFor="welcome-name" className="mt-9 font-display text-[15px] font-medium tracking-wide">
        What Should WUPI Call You?
      </label>
      <Input
        id="welcome-name"
        className="mt-3 max-w-xs text-center"
        value={prefs.callName}
        placeholder="Traveler"
        maxLength={40}
        autoFocus
        onChange={(e) => setPrefs({ callName: e.target.value })}
      />
    </div>
  );
}

/* This PC, and what WUPI needs on it */

/** "Intel(R) Core(TM) Ultra 9 275HX" is "Intel Core Ultra 9 275HX". */
const cpuName = (s: string) => s.replace(/\((R|TM)\)/gi, "").replace(/\s+CPU\s+@.*$/i, "").replace(/\s+/g, " ").trim();

function Spec({ icon: Icon, label, value, sub, delay }: { icon: LucideIcon; label: string; value: string; sub?: string; delay: number }) {
  return (
    <div className="welcome-tile glass flex min-w-0 items-center gap-3 rounded-2xl px-4 py-3" style={{ animationDelay: `${delay}ms` }}>
      <Icon className="size-5 shrink-0 text-[var(--pastel-sky)]" strokeWidth={1.9} />
      <div className="min-w-0">
        <p className="font-display text-[11px] tracking-[0.12em] text-faint uppercase">{label}</p>
        <p className="line-clamp-2 font-display text-[14px] leading-snug font-medium tracking-wide">{value}</p>
        {sub && <p className="text-[12px] text-muted-foreground">{sub}</p>}
      </div>
    </div>
  );
}

function PcStrip({ system, looking }: { system: SystemInfo | null; looking: boolean }) {
  if (looking) {
    return (
      <div className="pc-scan glass mb-6 flex h-[74px] items-center justify-center gap-3 rounded-2xl font-display text-[14px] tracking-wide text-muted-foreground">
        <Monitor className="size-5 animate-pulse" strokeWidth={1.9} />
        Looking at Your PC
      </div>
    );
  }
  if (!system) return null;
  return (
    <div className="mb-6 grid grid-cols-4 gap-2.5">
      <Spec icon={Monitor} label="Graphics" value={gpuName(system) || "None Found"} sub={system.gpu?.vram ? `${gb(system.gpu.vram)} VRAM` : undefined} delay={0} />
      <Spec icon={Cpu} label="Processor" value={cpuName(system.cpu) || "Unknown"} sub={system.threads ? `${system.threads} Threads` : undefined} delay={70} />
      <Spec icon={MemoryStick} label="Memory" value={gb(system.ram)} delay={140} />
      <Spec icon={HardDrive} label="Free Space" value={bytes(system.free)} delay={210} />
    </div>
  );
}

/**
 * The local model's step, shared with the 0.2.1 popup: this PC, then what WUPI needs on it
 * (the engines and memory by themselves, and the local model to pick).
 */
export function LocalStep({
  title,
  sub,
  status,
  system,
  looking,
  backend,
  pick,
  setPick,
  refresh,
}: {
  title: string;
  sub: ReactNode;
  status: SetupStatus;
  system: SystemInfo | null;
  looking: boolean;
  backend: Backend;
  pick: Pick;
  setPick: (p: Pick) => void;
  refresh: () => void;
}) {
  return (
    <>
      <Heading title={title} sub={sub} />
      <PcStrip system={system} looking={looking} />
      <LocalPlan status={status} system={system} backend={backend} pick={pick} onPick={setPick} onChanged={refresh} />
    </>
  );
}

/* The online storyteller */

const CONN: Record<ApiStatus["state"], { label: string; color: string }> = {
  off: { label: "Waiting for a Key", color: "var(--muted-foreground)" },
  checking: { label: "Connecting", color: "var(--pastel-butter)" },
  connected: { label: "Connected", color: "var(--pastel-mint)" },
  failed: { label: "Not Connected", color: "var(--destructive)" },
};

/** Where each provider hands out keys. */
export const KEY_PAGES: Partial<Record<Provider, string>> = {
  claude: "https://platform.claude.com/settings/keys",
  deepseek: "https://platform.deepseek.com/api_keys",
  gemini: "https://aistudio.google.com/apikey",
  nanogpt: "https://nano-gpt.com/api",
  openai: "https://platform.openai.com/api-keys",
  openrouter: "https://openrouter.ai/keys",
};

const PINK = "var(--pastel-pink)";

function Line({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-h-16 items-center justify-between gap-6 border-b border-[var(--border)] py-3 last:border-b-0">
      <span className="shrink-0 font-display text-[15px] font-medium tracking-wide">{label}</span>
      <div className="flex min-w-0 flex-1 items-center justify-end gap-3">{children}</div>
    </div>
  );
}

/** The address, key and model are all in: the storyteller can narrate. */
export const apiReady = (c: ApiConfig | null) => !!c && !!c.key.trim() && !!c.model.trim() && !!c.baseUrl.trim();

/** The storyteller's step, shared with the 0.2.1 popup: a provider, its key and the model.
    `required` with a local model that only keeps track (Gemma 4 (E4B)). */
export function StorytellerStep({ config, setConfig, required = false }: { config: ApiConfig | null; setConfig: (c: ApiConfig) => void; required?: boolean }) {
  const [status, setStatus] = useState<ApiStatus | null>(null);

  useEffect(() => {
    let live = true;
    const poll = () => void apiStatus().then((s) => live && setStatus(s));
    poll();
    const t = window.setInterval(poll, 1500);
    return () => {
      live = false;
      window.clearInterval(t);
    };
  }, []);

  const heading = (
    <Heading
      title="Connect a Storyteller"
      sub={
        required
          ? "Gemma 4 (E4B) keeps track of everything on your PC, so an online model tells the story."
          : "Recommended for the best stories: an online model writes them while your PC keeps track of everything. You can skip this and connect one later in Settings, under Online."
      }
    />
  );
  if (!config) return heading;
  const set = (patch: Partial<ApiConfig>) => setConfig({ ...config, ...patch });
  const s = CONN[status?.state ?? "off"];
  const keyPage = KEY_PAGES[config.provider];

  return (
    <>
      {heading}
      <div className="glass rounded-3xl px-6 py-1">
        <Line label="Provider">
          <Select<Provider>
            className="w-full max-w-sm"
            label="Provider"
            value={config.provider}
            color={PINK}
            options={PROVIDERS.map((p) => ({ id: p.id, label: p.label }))}
            onChange={(provider) => set({ provider, model: "", baseUrl: PROVIDERS.find((p) => p.id === provider)?.url || config.baseUrl })}
          />
        </Line>
        {config.provider === "custom" && (
          <Line label="Address">
            <Input className="max-w-md" aria-label="Address" value={config.baseUrl} placeholder="https://" spellCheck={false} onChange={(e) => set({ baseUrl: e.target.value })} />
          </Line>
        )}
        <Line label="API Key">
          <Input
            className="max-w-sm"
            aria-label="API Key"
            type="password"
            value={config.key}
            placeholder="Paste Your Key"
            spellCheck={false}
            autoComplete="off"
            onChange={(e) => set({ key: e.target.value })}
          />
          {keyPage && (
            <Button variant="glass" size="icon" aria-label="Get a Key" onClick={() => void openUrl(keyPage).catch(() => window.open(keyPage, "_blank"))}>
              <ExternalLink />
            </Button>
          )}
        </Line>
        <Line label="Model">
          <ModelSelect className="max-w-sm" value={config.model} onChange={(model) => set({ model })} baseUrl={config.baseUrl} apiKey={config.key} provider={config.provider} color={PINK} />
        </Line>
        <Line label="Status">
          <span className="flex items-center gap-2 font-display text-[14px] font-medium tracking-wide" style={{ color: s.color }}>
            <span className={cn("size-2 rounded-full", status?.state === "checking" && "animate-pulse")} style={{ background: s.color, boxShadow: `0 0 10px ${s.color}` }} />
            {s.label}
          </span>
        </Line>
      </div>
      {status?.state === "failed" && status.error && <p className="mt-3 text-center text-[13px] leading-relaxed break-words text-destructive">{status.error}</p>}
      {keyPage && <p className="mt-3 text-center text-[13px] text-faint">No key yet? The arrow beside the key box opens the page that makes one.</p>}
    </>
  );
}

/**
 * The storyteller's settings as they're typed, saved a moment after the last change so typing a
 * key doesn't reconnect on every letter. Filled in, the storyteller narrates; the local model
 * always keeps the tracking. `flush` saves at once (before leaving).
 */
export function useStoryteller() {
  const [config, setConfig] = useState<ApiConfig | null>(null);
  const changed = useRef(false);

  useEffect(() => {
    void getApi().then(setConfig);
  }, []);

  // The first save makes the profile and gives it its id: kept, so the next saves update that
  // profile instead of making another.
  const adopt = useCallback((saved: ApiConfig) => setConfig((c) => (c && !c.id ? { ...c, id: saved.id, name: c.name || saved.name } : c)), []);

  useEffect(() => {
    if (!config || !changed.current) return;
    const t = window.setTimeout(() => void setApi(config).then(adopt).catch(() => {}), 600);
    return () => window.clearTimeout(t);
  }, [config, adopt]);

  const edit = useCallback((c: ApiConfig) => {
    changed.current = true;
    setConfig({ ...c, narration: apiReady(c), tracking: false, localBackup: true });
  }, []);

  const flush = useCallback(async () => {
    if (config && changed.current) await setApi(config).then(adopt).catch(() => {});
  }, [config, adopt]);

  return { config, edit, flush, ready: apiReady(config) };
}

/* All set: the tour, or straight in */

function Ready({ name, downloading, onTour, onSkip, busy }: { name: string; downloading: boolean; onTour: () => void; onSkip: () => void; busy: boolean }) {
  const [asking, setAsking] = useState(false);
  return (
    <div className="flex flex-col items-center text-center">
      <span className="welcome-done mb-6 grid size-20 place-items-center rounded-[1.75rem]">
        <Check className="size-10" strokeWidth={2.6} />
      </span>
      <h2 className="font-display text-[32px] font-semibold tracking-wide">You're All Set{name.trim() ? `, ${name.trim()}` : ""}</h2>
      <p className="mt-3 max-w-md text-[15px] leading-relaxed text-muted-foreground">
        {downloading
          ? "Your downloads keep going in the background. Want a quick tour of WUPI while they finish?"
          : "Want a quick tour of WUPI before your first story? It takes about two minutes."}
      </p>

      {asking ? (
        <div className="page-enter mt-8 flex max-w-md flex-col items-center gap-4 rounded-3xl border border-[color-mix(in_oklch,var(--pastel-butter)_30%,transparent)] bg-[color-mix(in_oklch,var(--pastel-butter)_7%,transparent)] px-7 py-5">
          <p className="font-display text-[16px] font-semibold tracking-wide text-[var(--pastel-butter)]">Skip the Tour?</p>
          <p className="text-[14px] leading-relaxed text-muted-foreground">
            No problem. If you ever get stuck, ask WUPI, the cat in the bottom right corner. It knows the whole app and can even do things for you.
          </p>
          <div className="flex gap-6">
            <div className="flex flex-col items-center gap-1.5">
              <Button variant="glass" size="icon-lg" aria-label="Skip the Tour" disabled={busy} onClick={onSkip}>
                <Check />
              </Button>
              <span className="text-[12px] text-faint">Skip</span>
            </div>
            <div className="flex flex-col items-center gap-1.5">
              <Button variant="primary" size="icon-lg" aria-label="Take the Tour" disabled={busy} onClick={onTour}>
                <Compass />
              </Button>
              <span className="text-[12px] text-faint">Take the Tour</span>
            </div>
          </div>
        </div>
      ) : (
        <div className="mt-9 flex gap-8">
          <div className="flex flex-col items-center gap-2">
            <Button variant="primary" size="icon-lg" className="size-16 rounded-[1.4rem] [&_svg]:!size-7" aria-label="Take the Tour" disabled={busy} onClick={onTour} autoFocus>
              <Compass />
            </Button>
            <span className="font-display text-[13px] font-medium tracking-wide">Take the Tour</span>
          </div>
          <div className="flex flex-col items-center gap-2">
            <Button variant="glass" size="icon-lg" className="size-16 rounded-[1.4rem] [&_svg]:!size-7" aria-label="Skip the Tour" disabled={busy} onClick={() => setAsking(true)}>
              <ArrowRight />
            </Button>
            <span className="font-display text-[13px] font-medium tracking-wide text-muted-foreground">Skip the Tour</span>
          </div>
        </div>
      )}
    </div>
  );
}

/**
 * The first-run setup, on its own screen over the sky: a name, then what WUPI needs on this PC
 * (the engines and memory picked for its graphics card, and the local model: Gemma E4B or one of
 * the player's own; the downloads start here and keep going in the background), then an online
 * storyteller (recommended, can be skipped), then the tour or straight in. `onDone(tour)` hands
 * over to the app.
 */
export function Setup({ onDone }: { onDone: (tour: boolean) => void }) {
  const { prefs } = usePrefs();
  const plan = usePlan();
  const [status, setStatus] = useState<SetupStatus | null>(null);
  const [system, setSystem] = useState<SystemInfo | null>(null);
  const [looking, setLooking] = useState(true);
  const [pick, setPick] = useState<Pick>("gemma");
  const [step, setStep] = useState<Step>("hello");
  const [finishing, setFinishing] = useState(false);
  const storyteller = useStoryteller();

  const refresh = useCallback(() => void setupStatus().then((s) => s && setStatus(s)), []);

  useEffect(() => {
    const loading = setupStatus();
    void loading.then((s) => s && setStatus(s));
    // The model to start from needs this PC: the one it runs best, unless one is set up already.
    void systemInfo().then(async (sys) => {
      setLooking(false);
      if (sys) setSystem(sys);
      const s = await loading;
      if (s) setPick(startingPick(s, sys));
    });
  }, []);

  // A finished download changes what's on this PC.
  useEffect(() => {
    if (plan.finished) refresh();
  }, [plan.finished, refresh]);

  if (!status) return null;

  const backend: Backend = system?.backend ?? status.gpu;
  const at = Math.max(0, STEPS.indexOf(step));
  const jobs = jobsFor(status, backend, pick);
  const needsDownload = step === "local" && jobs.length > 0 && !plan.running && !plan.finished;
  // The engine build comes from what WUPI found on this PC: wait for it before downloading.
  const canNext =
    !finishing && (step !== "local" || (!looking && pickReady(status, pick))) && (step !== "storyteller" || !needsStoryteller(pick) || storyteller.ready);

  const go = (by: number) => {
    const next = STEPS[at + by];
    if (!next) return;
    if (next === "local") refresh();
    setStep(next);
  };

  const next = () => {
    // Leaving the downloads page starts them; they carry on in the background.
    if (needsDownload) void startPlan(jobs);
    go(1);
  };

  /** Saves everything, then on to the tour (or straight in). The AI starts on what's there now;
      the downloads start it again once they're in. */
  const finish = async (tour: boolean) => {
    if (finishing) return;
    setFinishing(true);
    await storyteller.flush();
    await saveSetup(storyteller.ready ? "both" : "local", true).catch(() => {});
    if (!tour) await tourDone();
    if (!plan.running) void reloadAi();
    onDone(tour);
  };

  return (
    <div className="setup-screen fixed inset-0 z-[80] grid place-items-center p-8" role="dialog" aria-modal="true" aria-label="Set Up WUPI">
      {/* One height for every step, so the buttons below never move. */}
      <div className="welcome-panel glass-strong relative flex h-[50rem] max-h-full w-[60rem] max-w-full flex-col rounded-[2.25rem]">
        <Button variant="ghost" size="icon" className="absolute top-5 right-5 z-10" aria-label="Set Up Later" disabled={finishing} onClick={() => void finish(true)}>
          <X />
        </Button>

        <div key={step} className="page-enter scroll-area flex min-h-0 flex-1 flex-col overflow-y-auto px-14 pt-10 pb-2">
          <div className="my-auto">
            {step === "hello" && <Hello />}
            {step === "local" && (
              <LocalStep
                title="What WUPI Needs"
                sub="WUPI looked at your PC and picked what fits it. It all downloads in the background, so you can finish setting up and take the tour while it does."
                status={status}
                system={system}
                looking={looking}
                backend={backend}
                pick={pick}
                setPick={setPick}
                refresh={refresh}
              />
            )}
            {step === "storyteller" && <StorytellerStep config={storyteller.config} setConfig={storyteller.edit} required={needsStoryteller(pick)} />}
            {step === "ready" && <Ready name={prefs.callName} downloading={plan.running} busy={finishing} onTour={() => void finish(true)} onSkip={() => void finish(false)} />}
          </div>
        </div>

        <div className="flex items-center justify-between gap-4 px-10 pt-2 pb-8">
          <Button variant="glass" size="icon-lg" aria-label="Back" disabled={at === 0 || finishing} className={at === 0 ? "invisible" : undefined} onClick={() => go(-1)}>
            <ArrowLeft />
          </Button>
          <div className="flex items-center gap-2" aria-hidden>
            {STEPS.map((s, i) => (
              <span key={s} className="welcome-dot" data-on={i === at} data-past={i < at} />
            ))}
          </div>
          {step === "ready" ? (
            <span className="size-12" aria-hidden />
          ) : (
            <Button variant="primary" size="icon-lg" aria-label={needsDownload ? "Download and Continue" : "Next"} disabled={!canNext} onClick={next}>
              {needsDownload ? <Download /> : <ArrowRight />}
            </Button>
          )}
        </div>
      </div>
    </div>
  );
}
