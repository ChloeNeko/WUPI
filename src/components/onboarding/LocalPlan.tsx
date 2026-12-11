import { BookOpenText, Brain, Check, Cpu, LoaderCircle, RotateCcw, X, type LucideIcon } from "lucide-react";
import type { CSSProperties, ReactNode } from "react";
import { Button } from "@/components/common/Button";
import {
  BACKENDS,
  ENGINE_BYTES,
  FIT_LABEL,
  FIT_NOTE,
  MEMORY_MODEL,
  TIERS,
  bytes,
  cancelPlan,
  fitOf,
  planShare,
  retryPlan,
  usePlan,
  type Backend,
  type PartId,
  type SetupStatus,
  type SystemInfo,
  type TierId,
} from "@/lib/setup";
import { cn } from "@/lib/utils";

const FIT_COLOR = { gpu: "var(--pastel-mint)", shared: "var(--pastel-butter)", no: "var(--destructive)" } as const;

/** One part: what it is in plain words, its size, and how its download is going. */
function Part({ id, icon: Icon, color, title, text, size, ready, children }: { id: PartId; icon: LucideIcon; color: string; title: string; text: string; size: number; ready: boolean; children?: ReactNode }) {
  const plan = usePlan();
  const part = plan.parts.find((p) => p.id === id);
  const active = part?.state === "active";
  const done = ready || part?.state === "done";
  const pct = part && part.bytes > 0 ? Math.min(100, (part.done / part.bytes) * 100) : 0;
  return (
    <div className="plan-part rounded-3xl px-5 py-4" style={{ "--c": color } as CSSProperties}>
      <div className="flex items-center gap-4">
        <span className="welcome-chip shrink-0">
          <Icon strokeWidth={1.9} />
        </span>
        <div className="min-w-0 flex-1">
          <p className="font-display text-[16px] font-semibold tracking-wide">{title}</p>
          <p className="text-[13.5px] leading-relaxed text-muted-foreground">{text}</p>
        </div>
        {done ? (
          <span className="flex shrink-0 items-center gap-1.5 font-display text-[13px] font-medium tracking-wide text-[var(--pastel-mint)]">
            <Check className="size-4" strokeWidth={2.8} />
            {ready ? "On Your PC" : "Downloaded"}
          </span>
        ) : (
          <span className="shrink-0 font-display text-[14px] font-medium tabular-nums tracking-wide text-muted-foreground">
            {active ? `${Math.floor(pct)}%` : bytes(size)}
          </span>
        )}
      </div>
      {active && (
        <div className="setup-bar mt-4 h-1.5 overflow-hidden rounded-full" style={{ "--c": color } as CSSProperties}>
          <div className="h-full rounded-full" style={{ width: `${pct}%` }} />
        </div>
      )}
      {children}
    </div>
  );
}

/**
 * What WUPI downloads to run on this PC, said simply: the engine, the storyteller (with sizes to
 * pick from, each marked by how it runs here) and the memory. Shared by the setup and Settings >
 * Local; the download itself is started by whoever shows it (lib/setup startPlan).
 */
export function LocalPlan({
  status,
  system,
  backend,
  tier,
  onTier,
  recommended,
}: {
  status: SetupStatus;
  system: SystemInfo | null;
  backend: Backend;
  tier: TierId;
  onTier: (t: TierId) => void;
  recommended: TierId | null;
}) {
  const plan = usePlan();
  const t = TIERS.find((x) => x.id === tier) ?? TIERS[0];
  const card = BACKENDS.find((b) => b.id === backend)?.label ?? "";
  const need = (status.engine.ok ? 0 : ENGINE_BYTES[backend]) + (status.narrator.ok ? 0 : t.bytes) + (status.embed.ok ? 0 : MEMORY_MODEL.bytes);
  const tight = !!system && system.free > 0 && need + 2 * 1024 ** 3 > system.free;
  const locked = plan.running;

  return (
    <div className="flex flex-col gap-3">
      <Part
        id="engine"
        icon={Cpu}
        color="var(--pastel-sky)"
        title="The Engine"
        text={backend === "cpu" ? "Runs the AI on your processor." : `Runs the AI on your ${card} graphics card.`}
        size={ENGINE_BYTES[backend]}
        ready={status.engine.ok}
      />
      <Part id="narrator" icon={BookOpenText} color="var(--pastel-pink)" title="The Storyteller" text="The AI that writes your stories and plays everyone in them." size={t.bytes} ready={status.narrator.ok}>
        {!status.narrator.ok && (
          <div className="mt-3.5 grid grid-cols-4 gap-2" role="radiogroup" aria-label="Storyteller Size">
            {TIERS.map((x) => {
              const fit = system ? fitOf(x, system) : null;
              const on = x.id === tier;
              return (
                <button
                  key={x.id}
                  type="button"
                  role="radio"
                  aria-checked={on}
                  disabled={locked}
                  onClick={() => onTier(x.id)}
                  className="plan-tier relative flex flex-col items-start rounded-2xl px-3.5 pt-3 pb-3 text-left outline-none disabled:pointer-events-none"
                  data-on={on}
                >
                  {x.id === recommended && <span className="plan-badge">For Your PC</span>}
                  <span className="font-display text-[14px] font-semibold tracking-wide">{x.label}</span>
                  <span className="text-[12px] text-muted-foreground tabular-nums">{bytes(x.bytes)}</span>
                  {fit && (
                    <span className="mt-2 flex items-start gap-1.5 text-[11.5px] leading-snug text-faint">
                      <span className="mt-[5px] size-1.5 shrink-0 rounded-full" style={{ background: FIT_COLOR[fit], boxShadow: `0 0 6px ${FIT_COLOR[fit]}` }} />
                      {FIT_LABEL[fit]}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        )}
        {!status.narrator.ok && (
          <p className="mt-3 text-[13px] leading-relaxed text-faint">
            {t.blurb} {system ? FIT_NOTE[fitOf(t, system)] : ""}
          </p>
        )}
      </Part>
      <Part
        id="embed"
        icon={Brain}
        color="var(--pastel-lavender)"
        title="The Memory"
        text="A small helper that lets WUPI remember what happened long ago."
        size={MEMORY_MODEL.bytes}
        ready={status.embed.ok}
      />

      <div className="flex min-h-10 items-center justify-between gap-4 px-2 text-[13px]">
        {plan.error ? (
          <>
            <span className="text-destructive">{plan.error}</span>
            <Button variant="glass" size="icon" aria-label="Try Again" onClick={retryPlan}>
              <RotateCcw />
            </Button>
          </>
        ) : plan.running ? (
          <>
            <span className="flex items-center gap-2 text-muted-foreground">
              <LoaderCircle className="size-4 animate-spin" />
              Downloading, {Math.floor(planShare(plan) * 100)}% Done
            </span>
            <Button variant="glass" size="icon" aria-label="Pause Download" onClick={cancelPlan}>
              <X />
            </Button>
          </>
        ) : (
          <>
            <span className={cn("text-muted-foreground", tight && "text-destructive")}>
              {need > 0 ? `${bytes(need)} to Download` : "Everything Is on Your PC"}
            </span>
            {system && system.free > 0 && <span className={cn("text-faint", tight && "text-destructive")}>{bytes(system.free)} Free on Your Drive</span>}
          </>
        )}
      </div>
    </div>
  );
}
