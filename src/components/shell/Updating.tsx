import { RefreshCw, X } from "lucide-react";
import type { CSSProperties } from "react";
import { PawLogo } from "@/components/brand/PawLogo";
import { Button } from "@/components/common/Button";
import { bytes } from "@/lib/app/setup";
import { dismissUpdate, installUpdate, useUpdate } from "@/lib/app/update";
import { cn } from "@/lib/utils";

/**
 * A new WUPI downloading and installing, over everything, the way Discord shows its own. When the
 * installer starts WUPI closes, and it opens again on the new version.
 */
export function Updating() {
  const u = useUpdate();
  if (u.phase !== "downloading" && u.phase !== "installing" && u.phase !== "failed") return null;
  const failed = u.phase === "failed";
  const pct = u.phase === "installing" ? 100 : u.total > 0 ? Math.min(100, (u.done / u.total) * 100) : 0;
  const words = failed
    ? (u.error ?? "The Update Didn't Finish")
    : u.phase === "installing"
      ? "Installing, WUPI Opens Again in a Moment"
      : u.total > 0
        ? `${bytes(u.done)} of ${bytes(u.total)}`
        : "Starting the Download";

  return (
    <div className="fixed inset-0 z-[95] grid place-items-center bg-[oklch(0.1_0.012_295/78%)] p-8 backdrop-blur-md" role="alertdialog" aria-label="Updating WUPI">
      <div className="glass-strong page-enter flex w-[26rem] flex-col items-center gap-4 rounded-[2rem] px-10 pt-10 pb-8 text-center">
        <PawLogo className={cn("size-16", !failed && "update-bob")} />
        <div>
          <p className="font-display text-2xl font-semibold tracking-wide">{failed ? "Update Paused" : "Updating WUPI"}</p>
          {u.version && <p className="mt-1 font-display text-[13px] tracking-[0.14em] text-faint">Version {u.version}</p>}
        </div>
        {!failed && (
          <div className="setup-bar h-2 w-full overflow-hidden rounded-full" style={{ "--c": "var(--pastel-mint)" } as CSSProperties}>
            <div className={cn("h-full rounded-full", u.phase === "installing" && "animate-pulse")} style={{ width: `${pct}%` }} />
          </div>
        )}
        <p className={cn("min-h-5 text-[14px] leading-relaxed", failed ? "text-destructive" : "tabular-nums text-muted-foreground")}>{words}</p>
        {failed && (
          <div className="flex gap-3">
            <Button variant="glass" size="icon-lg" aria-label="Try Again" onClick={() => void installUpdate()} autoFocus>
              <RefreshCw />
            </Button>
            <Button variant="glass" size="icon-lg" aria-label="Not Now" onClick={dismissUpdate}>
              <X />
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}
