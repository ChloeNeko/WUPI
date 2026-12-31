import { Check, Download, LoaderCircle, RotateCcw, Trash2, X } from "lucide-react";
import { useEffect, useState, type CSSProperties } from "react";
import { bytes, discardPlan, planNow, planShare, rate, retryPlan, timeLeft, usePlan } from "@/lib/app/setup";

/**
 * The setup's downloads, still going after it: a small pill at the top right with how far along
 * they are. It says so when they're all in (the AI starts on them by itself), and offers Try
 * Again when one fails. The X cancels them for good, deleting what was half downloaded, after a
 * second click to be sure. Settings > Local has the details.
 */
export function Downloads() {
  const plan = usePlan();
  const [shown, setShown] = useState(false);
  const [asking, setAsking] = useState(false);
  const [cancelling, setCancelling] = useState(false);

  useEffect(() => {
    if (plan.running || plan.error) {
      setShown(true);
      return;
    }
    setAsking(false);
    if (!plan.finished) {
      setShown(false);
      return;
    }
    // "Ready to Play" stays a few seconds, then the pill goes.
    const t = window.setTimeout(() => setShown(false), 5000);
    return () => window.clearTimeout(t);
  }, [plan.running, plan.error, plan.finished]);

  if (!shown || plan.parts.length === 0) return null;
  // The part downloading now, on its own: a percent of the whole queue (a 17 GB storyteller
  // included) barely moves while the engine comes in. Paused, the whole queue.
  const now = planNow(plan);
  const progress = now.part ? now.share : planShare(plan);

  const cancel = async () => {
    setCancelling(true);
    try {
      await discardPlan();
    } finally {
      setCancelling(false);
      setAsking(false);
    }
  };

  if (asking || cancelling) {
    return (
      <div className="downloads glass-strong fixed top-4 right-4 z-[90] flex w-80 flex-col gap-2 rounded-2xl px-4 py-3" role="alertdialog" aria-label="Cancel the Download?">
        <div className="flex items-center gap-2.5">
          <span className="min-w-0 flex-1 font-display text-[13px] font-medium tracking-wide text-[var(--pastel-butter)]">
            {cancelling ? "Cancelling" : "Cancel the Download?"}
          </span>
          {cancelling ? (
            <LoaderCircle className="size-4 animate-spin text-muted-foreground" />
          ) : (
            <>
              <button type="button" aria-label="Keep Downloading" onClick={() => setAsking(false)} className="grid size-7 place-items-center rounded-xl text-muted-foreground outline-none hover:bg-white/[0.06] hover:text-foreground" autoFocus>
                <Download className="size-4" />
              </button>
              <button type="button" aria-label="Cancel and Delete" onClick={() => void cancel()} className="grid size-7 place-items-center rounded-xl text-destructive outline-none hover:bg-white/[0.06]">
                <Trash2 className="size-4" />
              </button>
            </>
          )}
        </div>
        <p className="text-[12px] leading-snug text-muted-foreground">What's half downloaded gets deleted. You can start again anytime in Settings, under Local.</p>
      </div>
    );
  }

  return (
    <div className="downloads glass-strong fixed top-4 right-4 z-[90] flex w-80 flex-col gap-2 rounded-2xl px-4 py-3" role="status" aria-live="polite">
      <div className="flex items-center gap-2.5">
        {plan.error ? (
          <button type="button" aria-label="Try the Download Again" onClick={retryPlan} className="grid size-7 place-items-center rounded-xl text-destructive outline-none hover:bg-white/[0.06]">
            <RotateCcw className="size-4" />
          </button>
        ) : plan.finished ? (
          <Check className="size-4 text-[var(--pastel-mint)]" strokeWidth={2.8} />
        ) : (
          <Download className="downloads-icon size-4 text-[var(--pastel-sky)]" />
        )}
        <span className="min-w-0 flex-1 truncate font-display text-[13px] font-medium tracking-wide">
          {plan.error ? "Download Paused" : plan.finished ? "Ready to Play" : `Downloading ${now.part?.label.replace(/^The /, "the ") ?? "WUPI's AI"}`}
        </span>
        {!plan.finished && <span className="font-display text-[13px] tabular-nums text-muted-foreground">{Math.floor(progress * 100)}%</span>}
        {!plan.finished && (
          <button type="button" aria-label="Cancel the Download" onClick={() => setAsking(true)} className="-mr-1.5 grid size-7 place-items-center rounded-xl text-muted-foreground outline-none hover:bg-white/[0.06] hover:text-foreground">
            <X className="size-4" />
          </button>
        )}
      </div>
      {!plan.finished && (
        <div className="setup-bar h-1.5 overflow-hidden rounded-full" style={{ "--c": plan.error ? "var(--destructive)" : "var(--pastel-sky)" } as CSSProperties}>
          <div className="h-full rounded-full" style={{ width: `${progress * 100}%` }} />
        </div>
      )}
      {/* The part's own progress: which of how many, how much and how fast on one line, how long
          on its own line below, so neither wraps. */}
      {now.part && !plan.error && (
        <div className="flex flex-col gap-0.5 text-[12px] leading-snug tabular-nums text-muted-foreground">
          <p className="truncate">
            {[
              now.count > 1 && `${now.index + 1} of ${now.count}`,
              now.part.bytes > 0 ? `${bytes(now.part.done)} of ${bytes(now.part.bytes)}` : bytes(now.part.done),
              plan.speed > 0 && rate(plan.speed),
            ]
              .filter(Boolean)
              .join(" · ")}
          </p>
          {timeLeft(now.partLeft) && <p className="text-center">{timeLeft(now.partLeft)}</p>}
        </div>
      )}
      {plan.error && <p className="text-[12px] leading-snug text-muted-foreground">{plan.error}</p>}
    </div>
  );
}
