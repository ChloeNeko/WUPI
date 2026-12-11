import { Check, Download, RotateCcw } from "lucide-react";
import { useEffect, useState, type CSSProperties } from "react";
import { planShare, retryPlan, usePlan } from "@/lib/setup";

/**
 * The setup's downloads, still going after it: a small pill at the top right with how far along
 * they are. It says so when they're all in (the AI starts on them by itself), and offers Try
 * Again when one fails. Settings > Local has the details.
 */
export function Downloads() {
  const plan = usePlan();
  const [shown, setShown] = useState(false);

  useEffect(() => {
    if (plan.running || plan.error) {
      setShown(true);
      return;
    }
    if (!plan.finished) {
      setShown(false);
      return;
    }
    // "Ready to Play" stays a few seconds, then the pill goes.
    const t = window.setTimeout(() => setShown(false), 5000);
    return () => window.clearTimeout(t);
  }, [plan.running, plan.error, plan.finished]);

  if (!shown || plan.parts.length === 0) return null;
  const share = planShare(plan);
  const active = plan.parts.find((p) => p.state === "active");

  return (
    <div className="downloads glass-strong fixed top-4 right-4 z-[90] flex w-72 flex-col gap-2 rounded-2xl px-4 py-3" role="status" aria-live="polite">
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
          {plan.error ? "Download Paused" : plan.finished ? "Ready to Play" : `Downloading ${active?.label.replace(/^The /, "the ") ?? "WUPI's AI"}`}
        </span>
        {!plan.finished && <span className="font-display text-[13px] tabular-nums text-muted-foreground">{Math.floor(share * 100)}%</span>}
      </div>
      {!plan.finished && (
        <div className="setup-bar h-1.5 overflow-hidden rounded-full" style={{ "--c": plan.error ? "var(--destructive)" : "var(--pastel-sky)" } as CSSProperties}>
          <div className="h-full rounded-full" style={{ width: `${share * 100}%` }} />
        </div>
      )}
      {plan.error && <p className="text-[12px] leading-snug text-muted-foreground">{plan.error}</p>}
    </div>
  );
}
