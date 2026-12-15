import { Download, FolderOpen, LoaderCircle, RefreshCw, RotateCcw, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/common/Button";
import { Input, Toggle } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { TagInput } from "@/components/common/TagInput";
import { LocalPlan } from "@/components/onboarding/LocalPlan";
import { LocalSetup } from "@/components/settings/LocalSetup";
import { Divider, Light, Note, Nothing, Reveal, Row, SliderRow, Status, Value, size, type Loaded } from "@/components/settings/parts";
import {
  LOCAL_DEFAULTS,
  LOCAL_SAMPLERS,
  PROVIDERS,
  SAMPLERS,
  SAMPLER_DEFAULTS,
  apiStatus,
  checkApi,
  forgetPhrase,
  getApi,
  getLocal,
  getPhrases,
  resolveThinking,
  setApi,
  setLocal,
  thinkingChoices,
  type ApiConfig,
  type ApiStatus,
  type LocalConfig,
} from "@/lib/api";
import { openFolder } from "@/lib/narrator";
import {
  MODES,
  TIERS,
  advise,
  applySetup,
  fitOf,
  gb,
  gpuName,
  isModelLink,
  jobsFor,
  setupStatus,
  startPlan,
  systemInfo,
  usePlan,
  type Mode,
  type Pick,
  type SetupStatus,
  type SystemInfo,
  type TierId,
} from "@/lib/setup";

const BACKEND: Record<string, string> = { cuda: "CUDA", vulkan: "Vulkan", cpu: "CPU" };

/**
 * Settings that save a moment after the last change (so dragging a slider or typing a key
 * doesn't write on every step), and once more if Settings closes before then. Null until loaded.
 */
function useSaved<T>(load: () => Promise<T | null>, save: (v: T) => Promise<void>): [T | null, (v: T) => void] {
  const [value, setValue] = useState<T | null>(null);
  const pending = useRef<T | null>(null);
  const timer = useRef(0);
  const saveRef = useRef(save);
  saveRef.current = save;
  useEffect(() => {
    void load().then(setValue);
    // Loaded once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(
    () => () => {
      window.clearTimeout(timer.current);
      if (pending.current) void saveRef.current(pending.current).catch(() => {});
    },
    [],
  );
  const change = useCallback((v: T) => {
    setValue(v);
    pending.current = v;
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      pending.current = null;
      void saveRef.current(v).catch(() => {});
    }, 600);
  }, []);
  return [value, change];
}

/**
 * Where the AI runs and everything about it in one place: the storyteller and memory, the
 * models on this PC with the local narrator's sampler and banned words, and an online model.
 */
export function AiSection({ color, loaded }: { color: string; loaded: Loaded }) {
  const { info, reload } = loaded;
  const [status, setStatus] = useState<SetupStatus | null>(null);
  const [system, setSystem] = useState<SystemInfo | null>(null);
  const [pick, setPick] = useState<Pick>("best");
  const [link, setLink] = useState("");
  const [recommended, setRecommended] = useState<TierId | null>(null);
  const [own, setOwn] = useState(false);
  const [checked, setChecked] = useState(false);
  const [applying, setApplying] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const plan = usePlan();

  const refresh = useCallback(() => {
    void setupStatus().then((s) => {
      setStatus(s);
      setChecked(true);
    });
  }, []);
  useEffect(refresh, [refresh]);

  useEffect(() => {
    void systemInfo().then((sys) => {
      if (!sys) return;
      setSystem(sys);
      const a = advise(sys);
      setRecommended(a.mode === "local" ? a.tier : null);
      setPick(a.mode === "local" ? a.tier : (TIERS.find((t) => fitOf(t, sys) !== "no")?.id ?? "lightest"));
    });
  }, []);

  // Downloads that finished change what's on this PC (and the AI has started on them). The
  // engine info's reload is a new function every render, so it's read through a ref.
  const reloadRef = useRef(reload);
  reloadRef.current = reload;
  useEffect(() => {
    if (!plan.finished) return;
    refresh();
    reloadRef.current();
  }, [plan.finished, refresh]);

  if (!status) return <Nothing loading={!checked} error={null} />;
  const backend = system?.backend ?? status.gpu;
  const jobs = jobsFor(status, backend, pick, link);
  const online = status.mode === "online";

  // Saves the choice and starts the AI again on it.
  const apply = async (mode: Mode) => {
    setApplying(true);
    setError(null);
    try {
      await applySetup(mode, true);
    } catch (e) {
      setError(String(e));
    } finally {
      setApplying(false);
      refresh();
      reload();
    }
  };
  // A new engine or model file takes effect once the AI starts again on it.
  const changed = () => {
    refresh();
    if (status.mode !== "online") void apply(status.mode);
  };

  const problem = error ?? (!status.running && !applying ? status.error : null);
  const runsOn = info && !online ? BACKEND[info.backend] : null;
  return (
    <>
      <Row label="AI Runs">
        {applying && <LoaderCircle className="size-[18px] animate-spin text-muted-foreground" aria-hidden />}
        <Segmented value={status.mode} onChange={(m) => m !== status.mode && void apply(m)} options={MODES.map((m) => ({ ...m, color, disabled: applying || busy }))} />
      </Row>
      {problem && <Note error>{problem}</Note>}
      {info && (
        <>
          <Row label="Storyteller">
            <Value>{info.model || (online ? "No Model Set" : "")}</Value>
            {runsOn && <span className="shrink-0 rounded-lg bg-white/[0.05] px-2 py-0.5 font-display text-[12px] font-medium tracking-wide text-faint">{runsOn}</span>}
            <Status state={info.narrator} />
          </Row>
          <Row label="Memory">
            <Value>{online ? "Keyword Search" : info.memoryModel}</Value>
            <Status state={info.embedder} />
          </Row>
          {info.error && <Note error>{info.error}</Note>}
        </>
      )}

      {!online && (
        <>
          <Divider>This PC</Divider>
          {system && (
            <Row label="Hardware">
              <Value>{[gpuName(system) && `${gpuName(system)}${system.gpu?.vram ? `, ${gb(system.gpu.vram)}` : ""}`, `${gb(system.ram)} Memory`].filter(Boolean).join("  ·  ")}</Value>
            </Row>
          )}
          {own ? (
            <LocalSetup color={color} status={status} onBusy={setBusy} onChanged={changed} />
          ) : (
            <div className="settings-row border-b border-[var(--border)] py-5">
              <LocalPlan
                status={status}
                system={system}
                backend={backend}
                pick={pick}
                onPick={setPick}
                link={link}
                onLink={setLink}
                recommended={recommended}
                onChanged={changed}
              />
              {jobs.length > 0 && !plan.running && !plan.error && (pick !== "custom" || status.narrator.ok || isModelLink(link)) && (
                <div className="mt-1 flex justify-end">
                  <Button variant="primary" size="icon-lg" aria-label="Download Everything" onClick={() => void startPlan(jobs)}>
                    <Download />
                  </Button>
                </div>
              )}
            </div>
          )}
          <Row label="My Own Model Files">
            <Toggle label="My Own Model Files" checked={own} onChange={setOwn} />
          </Row>
          {status.folder && <Note>Without a choice here, WUPI uses the engine and models in {status.folder}</Note>}
          {info && (
            <Row label="Models">
              <Value>{size(info.modelBytes + info.memoryModelBytes)}</Value>
              <Button variant="glass" size="icon" aria-label="Open Models Folder" onClick={() => openFolder("models")}>
                <FolderOpen />
              </Button>
            </Row>
          )}
          <LocalTuning color={color} />
        </>
      )}

      <Divider>Online</Divider>
      <OnlineModel color={color} />
    </>
  );
}

/** The local narrator's banned words, and its sampler folded away. */
function LocalTuning({ color }: { color: string }) {
  const [config, change] = useSaved<LocalConfig>(getLocal, setLocal);
  if (!config) return null;
  const set = (patch: Partial<LocalConfig>) => change({ ...config, ...patch });
  return (
    <>
      <Row label="Banned Words">
        <div className="w-full max-w-md">
          <TagInput value={config.bannedWords} color={color} onChange={(bannedWords) => set({ bannedWords: bannedWords.map((w) => w.toLowerCase()) })} />
        </div>
      </Row>
      <LearnedPhrases color={color} />
      <Reveal label="Sampler">
        {LOCAL_SAMPLERS.map((p) => (
          <SliderRow key={p.key} label={p.label} value={config[p.key]} min={p.min} max={p.max} step={p.step} color={color} onChange={(v) => set({ [p.key]: v })} />
        ))}
        <Row label="Reset Sampler">
          <Button variant="glass" size="icon" aria-label="Reset Sampler" onClick={() => set(LOCAL_DEFAULTS)}>
            <RotateCcw />
          </Button>
        </Row>
      </Reveal>
    </>
  );
}

/** Phrases learned from rerolls and edits. They can only be taken off: one taken off is never
 *  learned again. */
function LearnedPhrases({ color }: { color: string }) {
  const [phrases, setPhrases] = useState<string[] | null>(null);
  useEffect(() => {
    void getPhrases().then(setPhrases);
  }, []);
  if (!phrases) return null;
  const forget = (p: string) => {
    setPhrases(phrases.filter((x) => x !== p));
    void forgetPhrase(p)
      .then(setPhrases)
      .catch(() => void getPhrases().then(setPhrases));
  };
  return (
    <Row label="Learned Phrases">
      {phrases.length === 0 ? (
        <Value>None Yet</Value>
      ) : (
        <div className="flex w-full max-w-md flex-wrap justify-end gap-1.5">
          {phrases.map((p) => (
            <span
              key={p}
              className="flex h-7 items-center gap-1 rounded-xl pr-1 pl-2.5 font-display text-[13px] font-medium"
              style={{ color, background: `color-mix(in oklch, ${color} 14%, transparent)` }}
            >
              {p}
              <button
                type="button"
                aria-label={`Forget ${p}`}
                onClick={() => forget(p)}
                className="grid size-5 place-items-center rounded-lg opacity-70 outline-none transition-opacity hover:opacity-100"
              >
                <X className="size-3.5" strokeWidth={2.4} />
              </button>
            </span>
          ))}
        </div>
      )}
    </Row>
  );
}

const API_STATE: Record<ApiStatus["state"], { label: string; color: string }> = {
  off: { label: "Using Local Model", color: "var(--muted-foreground)" },
  checking: { label: "Connecting", color: "var(--pastel-butter)" },
  connected: { label: "Connected", color: "var(--pastel-mint)" },
  failed: { label: "Not Connected", color: "var(--destructive)" },
};

/** An online model for narration and tracking. Saves as you go and reconnects after a change. */
function OnlineModel({ color }: { color: string }) {
  const [config, change] = useSaved<ApiConfig>(getApi, setApi);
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

  if (!config) return <Note>Only in the WUPI App</Note>;

  const set = (patch: Partial<ApiConfig>) => change({ ...config, ...patch });
  const s = API_STATE[status?.state ?? "off"];
  const custom = config.provider === "custom";
  // What the connected model takes. Thinking and the sampler only show once that's known, and
  // only what it takes.
  const caps = status?.state === "connected" ? status.caps : null;
  const choices = caps ? thinkingChoices(caps.thinking) : [];
  const level = caps ? resolveThinking(config.thinking, caps.thinking) : null;
  const samplers = caps ? SAMPLERS.filter((p) => caps.params.includes(p.param)) : [];

  return (
    <>
      <Row label="Status">
        <Light color={s.color} label={s.label} pulse={status?.state === "checking"} />
        <Button variant="glass" size="icon" aria-label="Reconnect" disabled={status?.state === "checking"} onClick={checkApi}>
          {status?.state === "checking" ? <LoaderCircle className="animate-spin" /> : <RefreshCw />}
        </Button>
      </Row>
      {status?.state === "failed" && status.error && <Note error>{status.error}</Note>}
      <Row label="Provider">
        <Segmented
          value={config.provider}
          onChange={(provider) => set({ provider, baseUrl: PROVIDERS.find((p) => p.id === provider)?.url || config.baseUrl })}
          options={PROVIDERS.map((p) => ({ id: p.id, label: p.label, color }))}
        />
      </Row>
      <Row label="Address" dim={!custom}>
        {/* Each provider has its own address; only Custom takes one typed in. */}
        <Input
          className="max-w-md disabled:cursor-default disabled:opacity-45"
          aria-label="Address"
          value={config.baseUrl}
          disabled={!custom}
          placeholder="https://"
          spellCheck={false}
          onChange={(e) => set({ baseUrl: e.target.value })}
        />
      </Row>
      <Row label="API Key">
        <Input className="max-w-md" aria-label="API Key" type="password" value={config.key} placeholder="Paste Your Key" spellCheck={false} autoComplete="off" onChange={(e) => set({ key: e.target.value })} />
      </Row>
      <Row label="Model">
        <Input className="max-w-md" aria-label="Model" value={config.model} placeholder="Model Name" spellCheck={false} onChange={(e) => set({ model: e.target.value })} />
      </Row>
      <Row label="Narration">
        <Toggle label="Narration" checked={config.narration} onChange={(narration) => set({ narration })} />
      </Row>
      <Row label="Tracking">
        <Toggle label="Tracking" checked={config.tracking} onChange={(tracking) => set({ tracking })} />
      </Row>
      {(choices.length > 1 || samplers.length > 0) && (
        <Reveal label="Advanced">
          {choices.length > 1 && (
            <Row label="Thinking">
              <Segmented
                size="sm"
                value={choices.find((c) => c.level === level)?.id ?? choices[0].id}
                onChange={(thinking) => set({ thinking })}
                options={choices.map((c) => ({ id: c.id, label: c.label, color }))}
              />
            </Row>
          )}
          {samplers.map((p) => (
            <SliderRow key={p.param} label={p.label} value={config[p.key] as number} min={p.min} max={p.max} step={p.step} color={color} onChange={(v) => set({ [p.key]: v })} />
          ))}
          {samplers.length > 0 && (
            <Row label="Reset Sampler">
              <Button variant="glass" size="icon" aria-label="Reset Sampler" onClick={() => set(SAMPLER_DEFAULTS)}>
                <RotateCcw />
              </Button>
            </Row>
          )}
        </Reveal>
      )}
    </>
  );
}
