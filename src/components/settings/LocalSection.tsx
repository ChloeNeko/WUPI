import { Download, FolderOpen, RotateCcw, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/common/Button";
import { TagInput } from "@/components/common/TagInput";
import { LocalPlan } from "@/components/onboarding/LocalPlan";
import { Divider, Note, Nothing, Reveal, Row, SliderRow, Status, Value, size, useSaved, type Loaded } from "@/components/settings/parts";
import { LOCAL_SAMPLERS, getLocal, getLocalDefaults, getPhrases, forgetPhrase, setLocal, type LocalConfig } from "@/lib/api";
import { openFolder } from "@/lib/narrator";
import {
  applySetup,
  gb,
  gpuName,
  jobsFor,
  needsStoryteller,
  pickReady,
  setupStatus,
  startPlan,
  startingPick,
  systemInfo,
  usePlan,
  type Pick,
  type SetupStatus,
  type SystemInfo,
} from "@/lib/setup";

const BACKEND: Record<string, string> = { cuda: "CUDA", vulkan: "Vulkan", cpu: "CPU" };

/** Everything ready for the local model to run: the engine, the memory and the model itself. */
const complete = (s: SetupStatus) => s.engine.ok && s.embed.ok && s.narrator.ok;

/**
 * The AI on this PC: the local model and the memory with their state, what WUPI needs here (the
 * engines and memory by themselves, and the local model: Gemma E4B or one of the player's own),
 * and the local model's banned words, learned phrases and sampler.
 */
export function LocalSection({ color, loaded }: { color: string; loaded: Loaded }) {
  const { info, reload } = loaded;
  const [status, setStatus] = useState<SetupStatus | null>(null);
  const [system, setSystem] = useState<SystemInfo | null>(null);
  const [pick, setPick] = useState<Pick>("gemma");
  const [checked, setChecked] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const plan = usePlan();

  const refresh = useCallback(async () => {
    const s = await setupStatus();
    setStatus(s);
    setChecked(true);
    return s;
  }, []);

  // Saves how the AI runs and starts it again on what's set up now.
  const apply = useCallback(
    async (s: SetupStatus) => {
      setError(null);
      try {
        // A WUPI still running online only (set up before 0.2.1) moves onto its local model,
        // keeping the online model as its storyteller.
        await applySetup(s.mode === "local" ? "local" : "both", true);
      } catch (e) {
        setError(String(e));
      } finally {
        void refresh();
        reload();
      }
    },
    [refresh, reload],
  );

  useEffect(() => {
    const loading = refresh();
    void loading.then((s) => {
      // Still online only (set up before 0.2.1) with all of the local model already here: WUPI
      // moves onto it.
      if (s && s.mode === "online" && complete(s)) void apply(s);
    });
    // The model to start from needs this PC: the one set up now, else the one it runs best.
    void systemInfo().then(async (sys) => {
      if (sys) setSystem(sys);
      const s = await loading;
      if (s) setPick(startingPick(s, sys));
    });
    // Once, on opening.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Downloads that finished change what's on this PC (and the AI has started on them). The
  // engine info's reload is a new function every render, so it's read through a ref.
  const reloadRef = useRef(reload);
  reloadRef.current = reload;
  useEffect(() => {
    if (!plan.finished) return;
    void refresh();
    reloadRef.current();
  }, [plan.finished, refresh]);

  if (!status) return <Nothing loading={!checked} error={null} />;
  const backend = system?.backend ?? status.gpu;
  const jobs = jobsFor(status, backend, pick);
  const online = status.mode === "online";

  // A model file chosen on this PC takes effect once the AI starts again on it.
  const changed = () =>
    void refresh().then((s) => {
      if (s && (s.mode !== "online" || complete(s))) void apply(s);
    });

  const problem = error ?? (!status.running && !online ? status.error : null);
  const runsOn = info && !online ? BACKEND[info.backend] : null;
  return (
    <>
      {online && <Note>WUPI is still running online only. Download what it needs below to finish setting up its local model.</Note>}
      {info && !online && (
        <>
          <Row label="Local Model">
            <Value>{info.model}</Value>
            {runsOn && <span className="shrink-0 rounded-lg bg-white/[0.05] px-2 py-0.5 font-display text-[12px] font-medium tracking-wide text-faint">{runsOn}</span>}
            <Status state={info.narrator} />
          </Row>
          <Row label="Memory">
            <Value>{info.memoryModel}</Value>
            <Status state={info.embedder} />
          </Row>
          {info.error && <Note error>{info.error}</Note>}
        </>
      )}
      {problem && <Note error>{problem}</Note>}

      <Divider>This PC</Divider>
      {system && (
        <Row label="Hardware">
          <Value>{[gpuName(system) && `${gpuName(system)}${system.gpu?.vram ? `, ${gb(system.gpu.vram)}` : ""}`, `${gb(system.ram)} Memory`].filter(Boolean).join("  ·  ")}</Value>
        </Row>
      )}
      <div className="settings-row border-b border-[var(--border)] py-5">
        <LocalPlan status={status} system={system} backend={backend} pick={pick} onPick={setPick} onChanged={changed} />
        {jobs.length > 0 && !plan.running && !plan.error && pickReady(status, pick) && (
          <div className="mt-1 flex justify-end">
            <Button variant="primary" size="icon-lg" aria-label="Download Everything" onClick={() => void startPlan(jobs)}>
              <Download />
            </Button>
          </div>
        )}
      </div>
      {needsStoryteller(pick) && status.mode !== "both" && <Note>Gemma 4 (E4B) only keeps track. Connect a storyteller in Settings, under Online.</Note>}
      {status.folder && <Note>Without a choice here, WUPI uses the engine and models in {status.folder}</Note>}
      {info && (
        <Row label="Models">
          <Value>{size(info.modelBytes + info.memoryModelBytes)}</Value>
          <Button variant="glass" size="icon" aria-label="Open Models Folder" onClick={() => openFolder("models")}>
            <FolderOpen />
          </Button>
        </Row>
      )}
      {/* A new local model gets its own sampler (setup.rs): read again when the model changes. */}
      <LocalTuning key={status.narrator.path ?? ""} color={color} />
    </>
  );
}

/** The local model's banned words, and its sampler folded away. */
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
          <Button variant="glass" size="icon" aria-label="Reset Sampler" onClick={() => void getLocalDefaults().then((d) => set(d))}>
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
