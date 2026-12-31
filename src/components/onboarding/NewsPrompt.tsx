import { ArrowLeft, ArrowRight, Check, Download, X } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Button } from "@/components/common/Button";
import { LocalStep, StorytellerStep, useStoryteller } from "@/components/onboarding/Setup";
import {
  jobsFor,
  needsStoryteller,
  pickReady,
  reloadAi,
  saveSetup,
  setupStatus,
  startPlan,
  startingPick,
  systemInfo,
  usePlan,
  type Backend,
  type Pick,
  type SetupStatus,
  type SystemInfo,
} from "@/lib/app/setup";

type Step = "local" | "storyteller";

const STEPS: Step[] = ["local", "storyteller"];

/** Anything the local AI runs on missing (deleted, never downloaded, an engine for an older
    llama.cpp), or a WUPI still running online only from before 0.2.1. */
const missingLocal = (s: SetupStatus) => !s.engine.ok || !s.embed.ok || !s.narrator.ok || s.mode === "online";

/**
 * The local model WUPI must have: it keeps track of everything and holds the memory, and tells the
 * story unless an online storyteller does. Shown at launch whenever any of it is missing, and
 * then it can't be put off: it closes once the downloads are going (they carry on in the
 * background) and the storyteller step is done. Also What's New in 0.2.1, once, for a WUPI set up
 * by an older version, which the X can put off. The same two steps as the first-run setup: what
 * this PC needs, then the storyteller.
 */
export function NewsPrompt() {
  const plan = usePlan();
  const [status, setStatus] = useState<SetupStatus | null>(null);
  const [system, setSystem] = useState<SystemInfo | null>(null);
  const [looking, setLooking] = useState(true);
  const [pick, setPick] = useState<Pick>("low");
  const [step, setStep] = useState<Step>("local");
  const [shown, setShown] = useState(false);
  const [finishing, setFinishing] = useState(false);
  /** Something the local AI needs is missing: the popup can't be put off. */
  const [required, setRequired] = useState(false);
  /** The downloads this popup started hold a part the AI runs on, so they restart it themselves. */
  const [startedAi, setStartedAi] = useState(false);
  /** The local model when the popup opened, to tell whether another file was chosen since. */
  const [firstModel, setFirstModel] = useState<string | null>(null);
  const storyteller = useStoryteller();

  const refresh = useCallback(() => void setupStatus().then((s) => s && setStatus(s)), []);

  useEffect(() => {
    void setupStatus().then((s) => {
      if (!s || !(s.news || missingLocal(s))) return;
      setRequired(missingLocal(s));
      setStatus(s);
      setPick(startingPick(s));
      setFirstModel(s.narrator.path);
      setShown(true);
      void systemInfo().then((sys) => {
        setLooking(false);
        if (sys) setSystem(sys);
        // Now this PC is known: the model it runs best, unless one is set up already.
        setPick(startingPick(s, sys));
      });
    });
  }, []);

  useEffect(() => {
    if (plan.finished) refresh();
  }, [plan.finished, refresh]);

  if (!shown || !status) return null;

  const backend: Backend = system?.backend ?? status.gpu;
  const at = STEPS.indexOf(step);
  const jobs = jobsFor(status, backend, pick);
  const needsDownload = step === "local" && jobs.length > 0 && !plan.running && !plan.finished;
  // Required, the local step only moves on once everything is in or downloading.
  const covered = !required || plan.running || plan.finished || jobs.length > 0 || (status.engine.ok && status.embed.ok && status.narrator.ok);
  const canNext = !finishing && (step !== "local" || (!looking && pickReady(status, pick) && covered));

  const next = () => {
    if (needsDownload) {
      setStartedAi(jobs.some((j) => j.id !== "stable"));
      void startPlan(jobs);
    }
    setStep("storyteller");
  };

  /** Saved, so it isn't shown again. A WUPI that ran online only moves onto the local model, and
      one whose model file was swapped here starts on the new one: once the downloads it needs
      are in (they restart the AI), else right away. */
  const finish = async () => {
    if (finishing) return;
    setFinishing(true);
    await storyteller.flush();
    await saveSetup(storyteller.ready ? "both" : "local", true).catch(() => {});
    const swapped = status.narrator.path !== firstModel;
    if ((status.mode === "online" || swapped) && !(plan.running && startedAi)) void reloadAi();
    setShown(false);
  };

  return (
    <div className="setup-screen fixed inset-0 z-[84] grid place-items-center p-8" role="dialog" aria-modal="true" aria-label={required ? "WUPI Needs a Local Model" : "What's New in WUPI 0.2.1"}>
      <div className="welcome-panel glass-strong relative flex h-[50rem] max-h-full w-[60rem] max-w-full flex-col rounded-[2.25rem]">
        {!required && (
          <Button variant="ghost" size="icon" className="absolute top-5 right-5 z-10" aria-label="Later" disabled={finishing} onClick={() => setShown(false)}>
            <X />
          </Button>
        )}

        <div key={step} className="page-enter scroll-area flex min-h-0 flex-1 flex-col overflow-y-auto px-14 pt-10 pb-2">
          <div className="my-auto">
            {step === "local" && (
              <LocalStep
                title={required ? "WUPI Needs a Local Model" : "What's New in 0.2.1"}
                sub={
                  required
                    ? "Your local model keeps track of everything in your stories and remembers them, even when an online storyteller writes them. Pick one and it downloads in the background."
                    : "WUPI now runs one local model that keeps track of everything in your stories, and it sets up the rest by itself. Here's what your PC needs; it downloads in the background."
                }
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
          </div>
        </div>

        <div className="flex items-center justify-between gap-4 px-10 pt-2 pb-8">
          <Button variant="glass" size="icon-lg" aria-label="Back" disabled={at === 0 || finishing} className={at === 0 ? "invisible" : undefined} onClick={() => setStep("local")}>
            <ArrowLeft />
          </Button>
          <div className="flex items-center gap-2" aria-hidden>
            {STEPS.map((s, i) => (
              <span key={s} className="welcome-dot" data-on={i === at} data-past={i < at} />
            ))}
          </div>
          {step === "local" ? (
            <Button variant="primary" size="icon-lg" aria-label={needsDownload ? "Download and Continue" : "Next"} disabled={!canNext} onClick={next}>
              {needsDownload ? <Download /> : <ArrowRight />}
            </Button>
          ) : (
            <Button variant="primary" size="icon-lg" aria-label="Done" disabled={finishing || (needsStoryteller(pick) && !storyteller.ready)} onClick={() => void finish()}>
              <Check />
            </Button>
          )}
        </div>
      </div>
    </div>
  );
}
