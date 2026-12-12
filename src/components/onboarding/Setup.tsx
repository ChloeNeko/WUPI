import { openUrl } from "@tauri-apps/plugin-opener";
import { ArrowLeft, ArrowRight, Check, Cloud, Compass, Cpu, Download, ExternalLink, Eye, EyeOff, HardDrive, MemoryStick, Monitor, Sparkles, X, type LucideIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { PawLogo } from "@/components/brand/PawLogo";
import { Button } from "@/components/common/Button";
import { Input, Toggle } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { LocalPlan } from "@/components/onboarding/LocalPlan";
import { LocalSetup } from "@/components/settings/LocalSetup";
import { PROVIDERS, apiStatus, getApi, setApi, type ApiConfig, type ApiStatus, type Provider } from "@/lib/api";
import { usePrefs } from "@/lib/prefs";
import {
  TIERS,
  advise,
  bytes,
  fitOf,
  gb,
  gpuName,
  isModelLink,
  jobsFor,
  reloadAi,
  saveSetup,
  setupStatus,
  startPlan,
  systemInfo,
  tourDone,
  usePlan,
  type Advice,
  type Backend,
  type Mode,
  type Pick,
  type SetupStatus,
  type SystemInfo,
} from "@/lib/setup";
import { cn } from "@/lib/utils";

type Step = "hello" | "mode" | "local" | "online" | "ready";

/** The steps a choice of mode walks through. */
function stepsFor(mode: Mode): Step[] {
  if (mode === "local") return ["hello", "mode", "local", "ready"];
  if (mode === "both") return ["hello", "mode", "local", "online", "ready"];
  return ["hello", "mode", "online", "ready"];
}

const PINK = "var(--pastel-pink)";

function Heading({ title, sub }: { title: string; sub?: ReactNode }) {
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

/* This PC, and where the AI runs */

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

const MODE_CARDS: { id: Mode; icon: LucideIcon; color: string; title: string; text: string; tags: string[] }[] = [
  { id: "local", icon: Monitor, color: "var(--pastel-lavender)", title: "On This PC", text: "Everything runs on your graphics card. Private, free, and it works offline.", tags: ["Private", "Free", "Works Offline"] },
  { id: "both", icon: Sparkles, color: "var(--pastel-pink)", title: "PC + Online", text: "Your PC keeps the memory and the world. An online model you choose writes the story.", tags: ["Top Writing", "World Building", "API Key"] },
  { id: "online", icon: Cloud, color: "var(--pastel-sky)", title: "Online Only", text: "Nothing big to download. An online model does it all, while World Building rests for now.", tags: ["Any PC", "No Downloads", "API Key"] },
];

function ModeStep({ mode, setMode, system, looking, advice }: { mode: Mode; setMode: (m: Mode) => void; system: SystemInfo | null; looking: boolean; advice: Advice | null }) {
  return (
    <>
      <Heading
        title="Where Should the AI Run?"
        sub={
          <>
            WUPI looked at your PC to suggest the best fit.
            <span className="block">You can change this anytime in Settings.</span>
          </>
        }
      />
      <PcStrip system={system} looking={looking} />
      <div className="grid grid-cols-3 gap-3" role="radiogroup" aria-label="Where the AI Runs">
        {MODE_CARDS.map((m, i) => {
          const on = m.id === mode;
          return (
            <button
              key={m.id}
              type="button"
              role="radio"
              aria-checked={on}
              onClick={() => setMode(m.id)}
              className="welcome-mode welcome-tile glass relative flex flex-col items-start rounded-3xl p-5 text-left outline-none"
              data-on={on}
              style={{ "--c": m.color, animationDelay: `${120 + i * 70}ms` } as CSSProperties}
            >
              {advice?.mode === m.id && <span className="plan-badge">For Your PC</span>}
              <span className="flex w-full items-start justify-between">
                <span className="welcome-chip">
                  <m.icon strokeWidth={1.9} />
                </span>
                <span className="welcome-tick" aria-hidden>
                  <Check strokeWidth={3} />
                </span>
              </span>
              <span className="mt-4 font-display text-[17px] font-semibold tracking-wide">{m.title}</span>
              <span className="mt-1.5 text-[14px] leading-relaxed text-muted-foreground">{m.text}</span>
              <span className="mt-auto flex flex-wrap gap-1.5 pt-4">
                {m.tags.map((t) => (
                  <span key={t} className="welcome-tag">
                    {t}
                  </span>
                ))}
              </span>
            </button>
          );
        })}
      </div>
      <p className="mx-auto mt-5 min-h-10 max-w-xl text-center text-[13.5px] leading-relaxed text-muted-foreground">
        {advice && mode === advice.mode ? advice.why : mode === "online" ? "Stories you play are sent to the online provider you pick." : advice?.mode === "online" ? "Heads up: this PC may struggle to run the storyteller itself." : ""}
      </p>
    </>
  );
}

/* What gets downloaded */

function LocalStep({
  status,
  system,
  backend,
  pick,
  setPick,
  link,
  setLink,
  advice,
  refresh,
  onBusy,
}: {
  status: SetupStatus;
  system: SystemInfo | null;
  backend: Backend;
  pick: Pick;
  setPick: (p: Pick) => void;
  link: string;
  setLink: (l: string) => void;
  advice: Advice | null;
  refresh: () => void;
  onBusy: (b: boolean) => void;
}) {
  const [own, setOwn] = useState(false);
  return (
    <>
      <Heading title="Here's What WUPI Needs" sub="Picked for your PC. It all downloads in the background, so you can finish setting up and take the tour while it does." />
      {own ? (
        <div className="glass rounded-3xl px-6 py-1">
          <LocalSetup color={PINK} status={status} onChanged={refresh} onBusy={onBusy} />
        </div>
      ) : (
        <LocalPlan
          status={status}
          system={system}
          backend={backend}
          pick={pick}
          onPick={setPick}
          link={link}
          onLink={setLink}
          recommended={advice?.mode === "local" ? advice.tier : null}
          onChanged={refresh}
        />
      )}
      <div className="mt-3 flex justify-center">
        <button type="button" className="setup-link" onClick={() => setOwn((v) => !v)}>
          {own ? "Back to the Easy Way" : "I Have My Own Model Files"}
        </button>
      </div>
    </>
  );
}

/* The online model */

const CONN: Record<ApiStatus["state"], { label: string; color: string }> = {
  off: { label: "Waiting for a Key", color: "var(--muted-foreground)" },
  checking: { label: "Connecting", color: "var(--pastel-butter)" },
  connected: { label: "Connected", color: "var(--pastel-mint)" },
  failed: { label: "Not Connected", color: "var(--destructive)" },
};

/** Where each provider hands out keys. */
const KEY_PAGES: Partial<Record<Provider, string>> = {
  openrouter: "https://openrouter.ai/keys",
  openai: "https://platform.openai.com/api-keys",
  deepseek: "https://platform.deepseek.com/api_keys",
};

function Line({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-h-16 items-center justify-between gap-6 border-b border-[var(--border)] py-3 last:border-b-0">
      <span className="shrink-0 font-display text-[15px] font-medium tracking-wide">{label}</span>
      <div className="flex min-w-0 flex-1 items-center justify-end gap-3">{children}</div>
    </div>
  );
}

function OnlineStep({ mode, config, setConfig }: { mode: Mode; config: ApiConfig | null; setConfig: (c: ApiConfig) => void }) {
  const [status, setStatus] = useState<ApiStatus | null>(null);
  const [showKey, setShowKey] = useState(false);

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

  if (!config) return <Heading title="Connect an Online Model" sub="Only in the WUPI App" />;
  const set = (patch: Partial<ApiConfig>) => setConfig({ ...config, ...patch });
  const s = CONN[status?.state ?? "off"];
  const keyPage = KEY_PAGES[config.provider];

  return (
    <>
      <Heading
        title="Connect an Online Model"
        sub={
          mode === "online"
            ? "Pick a provider, paste your key and the model's name. This model narrates your stories and keeps track of what happens in them."
            : "Pick a provider, paste your key and the model's name, then choose what it takes over. Your PC does the rest."
        }
      />
      <div className="glass rounded-3xl px-6 py-1">
        <Line label="Provider">
          <Segmented
            size="sm"
            value={config.provider}
            onChange={(provider) => set({ provider, baseUrl: PROVIDERS.find((p) => p.id === provider)?.url || config.baseUrl })}
            options={PROVIDERS.map((p) => ({ id: p.id, label: p.label, color: PINK }))}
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
            type={showKey ? "text" : "password"}
            value={config.key}
            placeholder="Paste Your Key"
            spellCheck={false}
            autoComplete="off"
            onChange={(e) => set({ key: e.target.value })}
          />
          <Button variant="glass" size="icon" aria-label={showKey ? "Hide Key" : "Show Key"} onClick={() => setShowKey((v) => !v)}>
            {showKey ? <EyeOff /> : <Eye />}
          </Button>
          {keyPage && (
            <Button variant="glass" size="icon" aria-label="Get a Key" onClick={() => void openUrl(keyPage).catch(() => window.open(keyPage, "_blank"))}>
              <ExternalLink />
            </Button>
          )}
        </Line>
        <Line label="Model">
          <Input className="max-w-sm" aria-label="Model" value={config.model} placeholder="Model Name" spellCheck={false} onChange={(e) => set({ model: e.target.value })} />
        </Line>
        {mode === "both" && (
          <>
            <Line label="Narration">
              <Toggle label="Narration" checked={config.narration} onChange={(narration) => set({ narration })} />
            </Line>
            <Line label="Tracking">
              <Toggle label="Tracking" checked={config.tracking} onChange={(tracking) => set({ tracking })} />
            </Line>
          </>
        )}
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

/* All set: the tour, or straight in */

function Ready({ mode, name, downloading, onTour, onSkip, busy }: { mode: Mode; name: string; downloading: boolean; onTour: () => void; onSkip: () => void; busy: boolean }) {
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
          : mode === "online"
            ? "Your online model is ready. Want a quick tour of WUPI before your first story?"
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
 * The first-run setup, on its own screen over the sky: a name, where the AI runs (suggested from
 * this PC's graphics card, processor and memory), the downloads that needs (started here, kept
 * going in the background), an online model's key, then the tour or straight in.
 * `onDone(tour)` hands over to the app.
 */
export function Setup({ onDone }: { onDone: (tour: boolean) => void }) {
  const { prefs } = usePrefs();
  const plan = usePlan();
  const [status, setStatus] = useState<SetupStatus | null>(null);
  const [system, setSystem] = useState<SystemInfo | null>(null);
  const [looking, setLooking] = useState(true);
  const [advice, setAdvice] = useState<Advice | null>(null);
  const [mode, setMode] = useState<Mode>("local");
  const [pick, setPick] = useState<Pick>("best");
  const [link, setLink] = useState("");
  const [step, setStep] = useState<Step>("hello");
  const [busy, setBusy] = useState(false);
  const [finishing, setFinishing] = useState(false);
  const [config, setConfig] = useState<ApiConfig | null>(null);
  const configChanged = useRef(false);
  const picked = useRef(false);

  const refresh = useCallback(() => void setupStatus().then((s) => s && setStatus(s)), []);

  useEffect(() => {
    void setupStatus().then((s) => {
      if (!s) return;
      setStatus(s);
      setMode(s.mode);
    });
    void getApi().then(setConfig);
    void systemInfo().then((sys) => {
      setLooking(false);
      if (!sys) return;
      setSystem(sys);
      const a = advise(sys);
      setAdvice(a);
      setPick(a.mode === "local" ? a.tier : (TIERS.find((t) => fitOf(t, sys) !== "no")?.id ?? "lightest"));
      // The suggestion is the starting choice, unless one was already made.
      if (!picked.current) setMode(a.mode);
    });
  }, []);

  // A finished download changes what's on this PC.
  useEffect(() => {
    if (plan.finished) refresh();
  }, [plan.finished, refresh]);

  // Saved a moment after the last change, so typing a key doesn't reconnect on every letter.
  useEffect(() => {
    if (!config || !configChanged.current) return;
    const t = window.setTimeout(() => void setApi(config).catch(() => {}), 600);
    return () => window.clearTimeout(t);
  }, [config]);

  const editConfig = (c: ApiConfig) => {
    configChanged.current = true;
    setConfig(c);
  };

  // An online model narrates and tracks unless the user turns that off (PC + Online only).
  const pickMode = (m: Mode) => {
    picked.current = true;
    setMode(m);
    if (m !== "local" && config && (!config.narration || !config.tracking)) editConfig({ ...config, narration: true, tracking: true });
  };

  if (!status) return null;

  const backend: Backend = system?.backend ?? status.gpu;
  const steps = stepsFor(mode);
  const at = Math.max(0, steps.indexOf(step));
  const jobs = jobsFor(status, backend, pick, link);
  const needsDownload = step === "local" && jobs.length > 0 && !plan.running && !plan.finished;
  const onlineReady = !!config && !!config.key.trim() && !!config.model.trim() && !!config.baseUrl.trim();
  // A storyteller of your own needs its link (or a file chosen) before going on.
  const customReady = pick !== "custom" || status.narrator.ok || isModelLink(link) || plan.running;
  const canNext = !busy && !finishing && (step !== "online" || onlineReady) && (step !== "local" || customReady);

  const go = (by: number) => {
    const next = steps[at + by];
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
    if (config && configChanged.current) await setApi(config).catch(() => {});
    await saveSetup(mode, true).catch(() => {});
    if (!tour) await tourDone();
    if (!plan.running) void reloadAi();
    onDone(tour);
  };

  return (
    <div className="setup-screen fixed inset-0 z-[80] grid place-items-center p-8" role="dialog" aria-modal="true" aria-label="Set Up WUPI">
      {/* One height for every step, so the buttons below never move. */}
      <div className="welcome-panel glass-strong relative flex h-[50rem] max-h-full w-[60rem] max-w-full flex-col rounded-[2.25rem]">
        <Button variant="ghost" size="icon" className="absolute top-5 right-5 z-10" aria-label="Set Up Later" disabled={busy || finishing} onClick={() => void finish(true)}>
          <X />
        </Button>

        <div key={step} className="page-enter scroll-area flex min-h-0 flex-1 flex-col overflow-y-auto px-14 pt-10 pb-2">
          <div className="my-auto">
            {step === "hello" && <Hello />}
            {step === "mode" && <ModeStep mode={mode} setMode={pickMode} system={system} looking={looking} advice={advice} />}
            {step === "local" && (
              <LocalStep
                status={status}
                system={system}
                backend={backend}
                pick={pick}
                setPick={setPick}
                link={link}
                setLink={setLink}
                advice={advice}
                refresh={refresh}
                onBusy={setBusy}
              />
            )}
            {step === "online" && <OnlineStep mode={mode} config={config} setConfig={editConfig} />}
            {step === "ready" && <Ready mode={mode} name={prefs.callName} downloading={plan.running} busy={finishing} onTour={() => void finish(true)} onSkip={() => void finish(false)} />}
          </div>
        </div>

        <div className="flex items-center justify-between gap-4 px-10 pt-2 pb-8">
          <Button variant="glass" size="icon-lg" aria-label="Back" disabled={at === 0 || busy || finishing} className={at === 0 ? "invisible" : undefined} onClick={() => go(-1)}>
            <ArrowLeft />
          </Button>
          <div className="flex items-center gap-2" aria-hidden>
            {steps.map((s, i) => (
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
