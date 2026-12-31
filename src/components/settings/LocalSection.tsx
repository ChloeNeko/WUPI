import { Download, Leaf, Pause, Puzzle, RotateCcw, Sparkles, X, type LucideIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { BubblyPlus } from "@/components/common/BubblyPlus";
import { Button } from "@/components/common/Button";
import { CustomModel } from "@/components/settings/CustomModel";
import { Note, Nothing, Reveal, Row, SliderRow, Status, useSaved, type Loaded } from "@/components/settings/parts";
import { LOCAL_SAMPLERS, getLocal, getLocalDefaults, setLocal, type LocalConfig } from "@/lib/app/api";
import {
  PICKS,
  applySetup,
  bytes,
  cancelPlan,
  jobsFor,
  planPick,
  planShare,
  retryPlan,
  setupStatus,
  startPlan,
  startingPick,
  switchModel,
  systemInfo,
  usePlan,
  type Pick,
  type SetupStatus,
  type SystemInfo,
} from "@/lib/app/setup";
import { cn, composing } from "@/lib/utils";

/** Everything ready for the local model to run: the engine, the memory and the model itself. */
const complete = (s: SetupStatus) => s.engine.ok && s.embed.ok && s.narrator.ok;

const ICONS: Record<Pick, LucideIcon> = { low: Leaf, high: Sparkles, custom: Puzzle };

/**
 * The AI on this PC: the local model with its state and the choice of another at the top, then its
 * banned words and, folded away, its sampler. A choice already on this PC is used as soon as it's
 * clicked; any other shows its download. The engines and the memory come along by themselves.
 */
export function LocalSection({ color, loaded }: { color: string; loaded: Loaded }) {
  const { info, reload } = loaded;
  const [status, setStatus] = useState<SetupStatus | null>(null);
  const [system, setSystem] = useState<SystemInfo | null>(null);
  const [pick, setPick] = useState<Pick>("low");
  const [checked, setChecked] = useState(false);
  const [switching, setSwitching] = useState(false);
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
      setSwitching(true);
      try {
        // A WUPI still running online only (set up before 0.2.1) moves onto its local model,
        // keeping the online model as its storyteller.
        await applySetup(s.mode === "local" ? "local" : "both", true);
      } catch (e) {
        setError(String(e));
      } finally {
        await refresh();
        setSwitching(false);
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
    // The choice to start from needs this PC: the model on its way or set up now, else the one it
    // runs best.
    void systemInfo().then(async (sys) => {
      if (sys) setSystem(sys);
      const s = await loading;
      if (s) setPick(planPick() ?? startingPick(s, sys));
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

  if (!status || !system) return <Nothing loading={!checked || (!!status && !system)} error={null} />;
  const online = status.mode === "online";
  const locked = plan.running || switching;

  // The model in use changed. It takes effect once the AI starts again on it; with something else
  // still missing, that's when its download is in.
  const changed = async () => {
    const s = await refresh();
    if (s?.pick) setPick(s.pick);
    if (s && complete(s)) await apply(s);
  };

  const choose = async (p: Pick) => {
    setPick(p);
    setError(null);
    // Nothing to change to: it's in use already (a model WUPI also has, kept elsewhere, is both).
    if (p === status.pick || !status[p].ok || status[p].path === status.narrator.path) return;
    setSwitching(true);
    try {
      await switchModel(p);
      await changed();
    } catch (e) {
      const why = String(e);
      setError(why.charAt(0).toUpperCase() + why.slice(1));
      void refresh();
    } finally {
      setSwitching(false);
    }
  };

  const start = (link?: string) => void startPlan(jobsFor(status, system.backend, pick, link));
  const need = jobsFor(status, system.backend, pick).reduce((n, j) => n + j.bytes, 0);
  const tight = system.free > 0 && need + 2 * 1024 ** 3 > system.free;
  // A download paused or cut off, for the choice on screen.
  const halted = !plan.running && !plan.finished && plan.parts.length > 0 && (planPick(plan) ?? pick) === pick;
  const problem = error ?? info?.error ?? (!status.running && !online && !switching ? status.error : null);

  return (
    <>
      <div className="settings-row border-b border-[var(--border)] pt-4 pb-6">
        <div className="flex min-h-10 items-center justify-between gap-6">
          <span className="shrink-0 font-display text-[15px] font-medium tracking-wide">Local Model</span>
          <Status state={switching ? "starting" : online ? "failed" : (info?.narrator ?? (loaded.loading ? "starting" : "failed"))} />
        </div>
        <div className="mt-3 grid grid-cols-3 gap-3" role="radiogroup" aria-label="Local Model">
          {PICKS.map((p) => {
            const Icon = ICONS[p.id];
            return (
              <button
                key={p.id}
                type="button"
                role="radio"
                aria-checked={pick === p.id}
                disabled={locked}
                onClick={() => void choose(p.id)}
                className="plan-tier flex h-24 flex-col items-center justify-center gap-2.5 rounded-3xl font-display text-[15px] font-semibold tracking-wide outline-none disabled:pointer-events-none"
                data-on={pick === p.id}
              >
                <Icon className="plan-tier-icon size-[22px]" strokeWidth={1.9} aria-hidden />
                {p.label}
              </button>
            );
          })}
        </div>
        {plan.running ? (
          <div className="mt-4 flex items-center gap-4">
            <div className="setup-bar h-2 min-w-0 flex-1 overflow-hidden rounded-full" style={{ "--c": "var(--pastel-pink)" } as CSSProperties}>
              <div className="h-full rounded-full" style={{ width: `${planShare(plan) * 100}%` }} />
            </div>
            <span className="w-10 text-right font-display text-[14px] font-medium tabular-nums text-muted-foreground">{Math.floor(planShare(plan) * 100)}%</span>
            <Button variant="glass" size="icon" aria-label="Pause Download" onClick={cancelPlan}>
              <Pause />
            </Button>
          </div>
        ) : (
          <>
            {pick === "custom" && <CustomModel className="page-enter mt-4" disabled={locked} onFile={() => void changed()} onLink={start} />}
            {halted ? (
              <div className="mt-4 flex items-center justify-end gap-4">
                {plan.error && <span className="min-w-0 text-[13.5px] leading-relaxed text-destructive">{plan.error}</span>}
                <Button variant="glass" size="icon" aria-label="Continue the Download" onClick={retryPlan}>
                  {plan.error ? <RotateCcw /> : <Download />}
                </Button>
              </div>
            ) : (
              need > 0 &&
              !switching && (
                <div className="page-enter mt-4 flex items-center justify-end gap-4">
                  <span className={cn("font-display text-[14px] font-medium tracking-wide tabular-nums", tight ? "text-destructive" : "text-muted-foreground")}>{bytes(need)}</span>
                  <Button variant="primary" size="icon" aria-label="Download" onClick={() => start()}>
                    <Download />
                  </Button>
                </div>
              )
            )}
          </>
        )}
      </div>
      {problem && <Note error>{problem}</Note>}
      {/* Low and High share local.gguf. Refresh even when only the preset changed. */}
      <LocalTuning key={`${status.pick}:${status.narrator.path}:${status.narrator.size}`} color={color} />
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
      <BannedWords words={config.bannedWords} color={color} onChange={(bannedWords) => set({ bannedWords })} />
      <Reveal label="Advanced">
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

/** Words the local model never writes, as chips under their name. The plus opens a small one to type
 *  the next in; Enter, Space or a comma adds it and stays for another. */
function BannedWords({ words, color, onChange }: { words: string[]; color: string; onChange: (words: string[]) => void }) {
  const [draft, setDraft] = useState<string | null>(null);
  const add = (raw: string) => {
    const fresh = raw.toLowerCase().split(/[\s,.]+/).filter((w, i, all) => w && !words.includes(w) && all.indexOf(w) === i);
    if (fresh.length) onChange([...words, ...fresh]);
  };
  const typing = draft !== null;
  return (
    <div className="settings-row border-b border-[var(--border)] py-4">
      <div className="flex min-h-9 items-center justify-between gap-6">
        <span className="font-display text-[15px] font-medium tracking-wide">Banned Words</span>
        {/* Kept from taking the focus, so a word half typed is added by its own blur first. */}
        <BubblyPlus color={color} size={34} aria-label="Ban a Word" onMouseDown={(e) => e.preventDefault()} onClick={() => setDraft((d) => d ?? "")} />
      </div>
      {(words.length > 0 || typing) && (
        <div className="mt-3 flex flex-wrap gap-2">
          {words.map((w) => (
            <span key={w} className="word-chip" style={{ "--c": color } as CSSProperties}>
              {w}
              <button type="button" aria-label={`Allow ${w}`} onClick={() => onChange(words.filter((x) => x !== w))}>
                <X strokeWidth={2.6} />
              </button>
            </span>
          ))}
          {typing && (
            <span className="word-chip is-new" style={{ "--c": color } as CSSProperties}>
              <input
                aria-label="Word to Ban"
                autoFocus
                spellCheck={false}
                value={draft}
                size={Math.max(8, draft.length + 1)}
                onChange={(e) => {
                  const v = e.target.value;
                  if (!/[\s,.]/.test(v)) return setDraft(v);
                  add(v);
                  setDraft("");
                }}
                onKeyDown={(e) => {
                  if (composing(e)) return;
                  if (e.key === "Enter") {
                    e.preventDefault();
                    add(draft);
                    setDraft("");
                  } else if (e.key === "Escape") {
                    e.preventDefault();
                    setDraft(null);
                  } else if (e.key === "Backspace" && !draft && words.length) onChange(words.slice(0, -1));
                }}
                onBlur={() => {
                  add(draft);
                  setDraft(null);
                }}
              />
            </span>
          )}
        </div>
      )}
    </div>
  );
}
