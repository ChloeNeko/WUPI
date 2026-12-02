import { ArrowLeft, ArrowRight, Cat, Check, Cloud, Eye, EyeOff, Globe, Layers, LoaderCircle, Monitor, Play, Sparkles, X, type LucideIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { PawLogo } from "@/components/brand/PawLogo";
import { Button } from "@/components/common/Button";
import { Input, Toggle } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { LocalSetup } from "@/components/settings/LocalSetup";
import { PROVIDERS, apiStatus, getApi, setApi, type ApiConfig, type ApiStatus } from "@/lib/api";
import { usePrefs } from "@/lib/prefs";
import { BACKENDS, applySetup, setupStatus, type Mode, type SetupStatus } from "@/lib/setup";
import { cn } from "@/lib/utils";

type Step = "hello" | "how" | "mode" | "local" | "online" | "ready";

/** The steps a choice of mode walks through. */
function stepsFor(mode: Mode): Step[] {
  if (mode === "local") return ["hello", "how", "mode", "local", "ready"];
  if (mode === "both") return ["hello", "how", "mode", "local", "online", "ready"];
  return ["hello", "how", "mode", "online", "ready"];
}

const PINK = "var(--pastel-pink)";

function Heading({ title, sub }: { title: string; sub?: string }) {
  return (
    <div className="mb-6 text-center">
      <h2 className="font-display text-[28px] font-semibold tracking-wide">{title}</h2>
      {sub && <p className="mx-auto mt-2 max-w-lg text-[15px] leading-relaxed text-muted-foreground">{sub}</p>}
    </div>
  );
}

/* Step 1: hello, and a name */

function Hello() {
  const { prefs, setPrefs } = usePrefs();
  return (
    <div className="flex flex-col items-center text-center">
      <div className="welcome-logo relative mb-5">
        <PawLogo className="relative size-24" />
      </div>
      <h2 className="font-display text-[34px] font-semibold tracking-wide">Welcome to WUPI</h2>
      <p className="mt-1 font-display text-[13px] tracking-[0.16em] text-faint">World User Performance Interface</p>
      <p className="mt-5 max-w-lg text-[15px] leading-relaxed text-muted-foreground">
        Your own storyteller. Make characters and worlds, then step into a story that remembers everything and keeps the world alive around you.
      </p>
      <label htmlFor="welcome-name" className="mt-8 font-display text-[15px] font-medium tracking-wide">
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

/* Step 2: how it works */

const HOW: { icon: LucideIcon; color: string; title: string; text: string }[] = [
  { icon: Layers, color: "var(--pastel-lavender)", title: "Make Cards", text: "Characters, worlds and you, each written as a card. Cards you already have can be imported." },
  { icon: Play, color: "var(--pastel-pink)", title: "Play a Story", text: "Pick a card and begin. The narrator writes the scene, and you decide what happens next." },
  { icon: Globe, color: "var(--pastel-sky)", title: "A Living World", text: "WUPI keeps track of places, people, items and time, so the story stays true to itself." },
  { icon: Cat, color: "var(--pastel-mint)", title: "Ask WUPI", text: "The cat in the corner knows the app inside out. Ask it anything, anytime." },
];

function How() {
  return (
    <>
      <Heading title="How It Works" sub="Four things to know, and you're ready." />
      <div className="grid grid-cols-2 gap-3">
        {HOW.map((h, i) => (
          <div key={h.title} className="welcome-tile glass rounded-3xl p-5" style={{ "--c": h.color, animationDelay: `${80 + i * 70}ms` } as CSSProperties}>
            <span className="welcome-chip">
              <h.icon strokeWidth={1.9} />
            </span>
            <p className="mt-4 font-display text-[16px] font-semibold tracking-wide">{h.title}</p>
            <p className="mt-1.5 text-[14px] leading-relaxed text-muted-foreground">{h.text}</p>
          </div>
        ))}
      </div>
    </>
  );
}

/* Step 3: where the AI runs */

const MODES: { id: Mode; icon: LucideIcon; color: string; title: string; text: string; tags: string[] }[] = [
  {
    id: "local",
    icon: Monitor,
    color: "var(--pastel-lavender)",
    title: "On This PC",
    text: "Everything runs on your graphics card. Private, free, and it works offline.",
    tags: ["Private", "Free", "Strong GPU"],
  },
  {
    id: "both",
    icon: Sparkles,
    color: "var(--pastel-pink)",
    title: "PC + Online",
    text: "Your PC keeps the memory and the world. An online model you choose writes the story.",
    tags: ["Big Models", "API Key", "Strong GPU"],
  },
  {
    id: "online",
    icon: Cloud,
    color: "var(--pastel-sky)",
    title: "Online Only",
    text: "Nothing to download. An online model does it all, while World Building rests for now.",
    tags: ["Any PC", "API Key"],
  },
];

function ModeStep({ mode, setMode, status }: { mode: Mode; setMode: (m: Mode) => void; status: SetupStatus }) {
  const gpu = BACKENDS.find((b) => b.id === status.gpu)?.label ?? "";
  return (
    <>
      <Heading title="Where Should the AI Run?" sub="You can change this anytime in Settings." />
      <div className="grid grid-cols-3 gap-3" role="radiogroup" aria-label="Where the AI Runs">
        {MODES.map((m, i) => {
          const on = m.id === mode;
          return (
            <button
              key={m.id}
              type="button"
              role="radio"
              aria-checked={on}
              onClick={() => setMode(m.id)}
              className="welcome-mode welcome-tile glass flex flex-col items-start rounded-3xl p-5 text-left outline-none"
              data-on={on}
              style={{ "--c": m.color, animationDelay: `${80 + i * 70}ms` } as CSSProperties}
            >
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
      <p className="mt-5 min-h-5 text-center text-[13px] text-faint">
        {mode === "local" ? (gpu ? `Graphics Found: ${gpu}` : "") : "Stories you play are sent to the online provider you pick."}
      </p>
    </>
  );
}

/* Step 4: the local model */

function LocalStep({ status, refresh, onBusy }: { status: SetupStatus; refresh: () => void; onBusy: (busy: boolean) => void }) {
  return (
    <>
      <Heading
        title="Set Up Your PC"
        sub="Three parts: the engine that runs models, a story model that writes, and a small memory model. Pick model files you have, or paste a Hugging Face link."
      />
      <div className="glass rounded-3xl px-6 py-1">
        <LocalSetup color={PINK} status={status} onChanged={refresh} onBusy={onBusy} />
      </div>
      {status.folder && <p className="mt-3 text-center text-[13px] text-faint">Using the engine and models in {status.folder}</p>}
    </>
  );
}

/* Step 5: the online model */

const CONN: Record<ApiStatus["state"], { label: string; color: string }> = {
  off: { label: "Waiting for a Key", color: "var(--muted-foreground)" },
  checking: { label: "Connecting", color: "var(--pastel-butter)" },
  connected: { label: "Connected", color: "var(--pastel-mint)" },
  failed: { label: "Not Connected", color: "var(--destructive)" },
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

  return (
    <>
      <Heading
        title="Connect an Online Model"
        sub={mode === "online" ? "This model narrates your stories and keeps track of what happens in them." : "Choose what the online model takes over. Your PC does the rest."}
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
    </>
  );
}

/* Last step */

function Ready({ mode, name, error }: { mode: Mode; name: string; error: string | null }) {
  return (
    <div className="flex flex-col items-center text-center">
      <span className="welcome-done mb-6 grid size-20 place-items-center rounded-[1.75rem]">
        <Check className="size-10" strokeWidth={2.6} />
      </span>
      <h2 className="font-display text-[30px] font-semibold tracking-wide">You're All Set{name.trim() ? `, ${name.trim()}` : ""}</h2>
      <p className="mt-3 max-w-md text-[15px] leading-relaxed text-muted-foreground">
        {mode === "online"
          ? "Your online model is ready to tell stories. Head to Cards to make your first character, or open one you already have."
          : "The story model wakes up when WUPI starts, which takes a minute the first time. Head to Cards to make your first character while it does."}
      </p>
      <p className="mt-4 text-[13px] text-faint">Everything here lives in Settings too, under Local and API.</p>
      {error && <p className="mt-4 max-w-md text-[13px] leading-relaxed text-destructive">{error}</p>}
    </div>
  );
}

/**
 * The first-run welcome: what WUPI is, how it works, where its AI runs, and setting that up (the
 * engine and models, or an online model's key) without a trip to Settings. Shows until it's
 * finished or closed; either way WUPI then starts its AI on what was chosen.
 */
export function Welcome() {
  const { prefs } = usePrefs();
  const [status, setStatus] = useState<SetupStatus | null>(null);
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<Mode>("local");
  const [step, setStep] = useState<Step>("hello");
  const [busy, setBusy] = useState(false);
  const [finishing, setFinishing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [config, setConfig] = useState<ApiConfig | null>(null);
  const configChanged = useRef(false);

  const refresh = useCallback(() => void setupStatus().then((s) => s && setStatus(s)), []);

  useEffect(() => {
    void setupStatus().then((s) => {
      if (!s || s.done) return;
      setStatus(s);
      setMode(s.mode);
      setOpen(true);
    });
  }, []);

  // The online model's settings, loaded once the welcome opens.
  useEffect(() => {
    if (open) void getApi().then(setConfig);
  }, [open]);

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
    setMode(m);
    if (m !== "local" && config && (!config.narration || !config.tracking)) editConfig({ ...config, narration: true, tracking: true });
  };

  if (!open || !status) return null;

  const steps = stepsFor(mode);
  const at = Math.max(0, steps.indexOf(step));
  const localReady = status.engine.ok && status.narrator.ok && status.embed.ok;
  const onlineReady = !!config && !!config.key.trim() && !!config.model.trim() && !!config.baseUrl.trim();
  const canNext = !busy && (step !== "local" || localReady) && (step !== "online" || onlineReady);

  const finish = async () => {
    if (finishing) return;
    setFinishing(true);
    setError(null);
    try {
      if (config && configChanged.current) await setApi(config);
      await applySetup(mode, true);
      setOpen(false);
    } catch (e) {
      setError(String(e));
      setFinishing(false);
    }
  };

  const go = (by: number) => {
    const next = steps[at + by];
    if (!next) return;
    if (next === "local") refresh();
    setStep(next);
  };

  return (
    <div className="welcome fixed inset-0 z-[80] grid place-items-center p-8" role="dialog" aria-modal="true" aria-label="Welcome to WUPI">
      {/* One height for every step, so the buttons below never move. */}
      <div className="welcome-panel glass-strong relative flex h-[42rem] max-h-full w-[52rem] flex-col rounded-[2.25rem]">
        <Button variant="ghost" size="icon" className="absolute top-5 right-5 z-10" aria-label="Skip Setup" disabled={busy || finishing} onClick={() => void finish()}>
          <X />
        </Button>

        <div key={step} className="page-enter scroll-area flex min-h-0 flex-1 flex-col overflow-y-auto px-14 pt-12 pb-4">
          <div className="my-auto">
            {step === "hello" && <Hello />}
            {step === "how" && <How />}
            {step === "mode" && <ModeStep mode={mode} setMode={pickMode} status={status} />}
            {step === "local" && <LocalStep status={status} refresh={refresh} onBusy={setBusy} />}
            {step === "online" && <OnlineStep mode={mode} config={config} setConfig={editConfig} />}
            {step === "ready" && <Ready mode={mode} name={prefs.callName} error={error} />}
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
            <Button variant="primary" size="icon-lg" aria-label="Start Playing" disabled={finishing} onClick={() => void finish()}>
              {finishing ? <LoaderCircle className="animate-spin" /> : <Check />}
            </Button>
          ) : (
            <Button variant="primary" size="icon-lg" aria-label="Next" disabled={!canNext} onClick={() => go(1)}>
              <ArrowRight />
            </Button>
          )}
        </div>
      </div>
    </div>
  );
}
