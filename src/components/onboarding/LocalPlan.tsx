import { Brain, Check, Cpu, LoaderCircle, RotateCcw, Sparkles, X, type LucideIcon } from "lucide-react";
import type { CSSProperties, ReactNode } from "react";
import { Button } from "@/components/common/Button";
import { CustomModel } from "@/components/settings/CustomModel";
import {
  ENGINE_BYTES,
  HIGH_MODEL,
  LOW_MODEL,
  MEMORY_MODEL,
  STABLE_BYTES,
  VENDOR_LABEL,
  bytes,
  cancelPlan,
  fileName,
  jobsFor,
  planNow,
  rate,
  recommendedPick,
  retryPlan,
  startPlan,
  timeLeft,
  usePlan,
  vendorOf,
  type Backend,
  type PartId,
  type Pick,
  type SetupStatus,
  type SystemInfo,
} from "@/lib/app/setup";
import { cn } from "@/lib/utils";

/** One thing WUPI needs: what it is in plain words, its size, and how its download is going.
    `ids` are its downloads in the queue (the engines are two). */
function Part({ ids, icon: Icon, color, title, text, size, ready, children }: { ids: PartId[]; icon: LucideIcon; color: string; title: string; text: string; size: number; ready: boolean; children?: ReactNode }) {
  const plan = usePlan();
  const parts = plan.parts.filter((p) => ids.includes(p.id));
  const active = parts.some((p) => p.state === "active");
  const done = ready || (parts.length > 0 && parts.every((p) => p.state === "done"));
  const total = parts.reduce((n, p) => n + p.bytes, 0);
  const pct = total > 0 ? Math.min(100, (parts.reduce((n, p) => n + Math.min(p.done, p.bytes), 0) / total) * 100) : 0;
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
            {active ? `${Math.floor(pct)}%` : size > 0 ? bytes(size) : ""}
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

/** One of the local models to pick from. */
function Choice({ on, disabled, onClick, title, sub, badge }: { on: boolean; disabled: boolean; onClick: () => void; title: string; sub: string; badge?: string }) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={on}
      disabled={disabled}
      onClick={onClick}
      className="plan-tier relative flex flex-col items-start rounded-2xl px-4 pt-3 pb-3 text-left outline-none disabled:pointer-events-none"
      data-on={on}
    >
      {badge && <span className="plan-badge">{badge}</span>}
      <span className="font-display text-[15px] font-semibold tracking-wide">{title}</span>
      <span className="max-w-full truncate text-[12.5px] text-muted-foreground">{sub}</span>
    </button>
  );
}

/**
 * What WUPI needs to run on this PC, said simply: the engines and the memory, which come by
 * themselves for the graphics card WUPI found, and the local model, the one choice: Low, which only
 * keeps track, High, which also tells the story, or Custom, one of the player's own. The one this PC
 * runs best is marked. Shared by the setup and the 0.2.1 popup, which start the download (lib/app/setup
 * startPlan); one from a pasted link starts here. `onChanged` runs when a model file on this PC was
 * chosen.
 */
export function LocalPlan({
  status,
  system,
  backend,
  pick,
  onPick,
  onChanged,
}: {
  status: SetupStatus;
  system: SystemInfo | null;
  backend: Backend;
  pick: Pick;
  onPick: (p: Pick) => void;
  onChanged: () => void;
}) {
  const plan = usePlan();
  const vendor = vendorOf(system, backend);
  const own = pick === "custom";
  const has = (p: Pick) => status.pick === p || status[p].ok;
  const best = recommendedPick(system);
  // The local model picked, still to download.
  const model = own || has(pick) ? 0 : (pick === "low" ? LOW_MODEL : HIGH_MODEL).bytes;
  const engines = (status.engine.ok ? 0 : ENGINE_BYTES[backend]) + (status.stable.ok ? 0 : STABLE_BYTES[backend]);
  const need = engines + (status.embed.ok ? 0 : MEMORY_MODEL.bytes) + model;
  const tight = !!system && system.free > 0 && need + 2 * 1024 ** 3 > system.free;
  const locked = plan.running;

  return (
    <div className="flex flex-col gap-3">
      <Part
        ids={["engine", "stable"]}
        icon={Cpu}
        color="var(--pastel-sky)"
        title="The Engines"
        text={
          vendor === "none"
            ? "What runs the AI, for words and for pictures. WUPI found no graphics card it can use, so these run on your processor."
            : `What runs the AI, for words and for pictures, made for your ${VENDOR_LABEL[vendor]} graphics card.`
        }
        size={engines}
        ready={status.engine.ok && status.stable.ok}
      />
      <Part
        ids={["embed"]}
        icon={Brain}
        color="var(--pastel-lavender)"
        title="The Memory"
        text={`${MEMORY_MODEL.name}, a small helper that lets WUPI remember what happened long ago.`}
        size={MEMORY_MODEL.bytes}
        ready={status.embed.ok}
      />
      <Part
        ids={["narrator"]}
        icon={Sparkles}
        color="var(--pastel-pink)"
        title="Your Local Model"
        text={
          pick === "low"
            ? "Keeps track of everything in your stories behind the scenes, while an online storyteller tells the story."
            : "Keeps track of everything in your stories behind the scenes. It tells the story too, unless you connect a storyteller."
        }
        size={pick === "low" ? LOW_MODEL.bytes : pick === "high" ? HIGH_MODEL.bytes : 0}
        ready={has(pick)}
      >
        <div className="mt-4 grid grid-cols-3 gap-2" role="radiogroup" aria-label="Your Local Model">
          <Choice
            on={pick === "low"}
            disabled={locked}
            onClick={() => onPick("low")}
            title="Low"
            sub={`${LOW_MODEL.name} · ${has("low") ? "On Your PC" : bytes(LOW_MODEL.bytes)}`}
            badge={best === "low" ? "Recommended" : undefined}
          />
          <Choice
            on={pick === "high"}
            disabled={locked}
            onClick={() => onPick("high")}
            title="High"
            sub={`${HIGH_MODEL.name} · ${has("high") ? "On Your PC" : bytes(HIGH_MODEL.bytes)}`}
            badge={best === "high" ? "Recommended" : undefined}
          />
          <Choice on={own} disabled={locked} onClick={() => onPick("custom")} title="Custom" sub={(status.custom.ok && fileName(status.custom.path)) || "Your Own Model"} />
        </div>
        {own && (
          <CustomModel className="mt-3" disabled={locked} onFile={onChanged} onLink={(link) => void startPlan(jobsFor(status, backend, "custom", link))} />
        )}
      </Part>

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
            <span className="flex items-center gap-2 tabular-nums text-muted-foreground">
              <LoaderCircle className="size-4 animate-spin" />
              {(() => {
                const now = planNow(plan);
                return [
                  now.part ? `Downloading ${now.part.label.replace(/^The /, "the ")}${now.count > 1 ? ` (${now.index + 1} of ${now.count})` : ""}` : "Downloading",
                  plan.speed > 0 && rate(plan.speed),
                  now.allLeft > 0 && `${timeLeft(now.allLeft)}${now.count > 1 ? " for Everything" : ""}`,
                ]
                  .filter(Boolean)
                  .join(" · ");
              })()}
            </span>
            <Button variant="glass" size="icon" aria-label="Pause Download" onClick={cancelPlan}>
              <X />
            </Button>
          </>
        ) : (
          <>
            <span className={cn("text-muted-foreground", tight && "text-destructive")}>{need > 0 ? `${bytes(need)} to Download` : "Everything Is on Your PC"}</span>
            {system && system.free > 0 && <span className={cn("text-faint", tight && "text-destructive")}>{bytes(system.free)} Free on Your Drive</span>}
          </>
        )}
      </div>
    </div>
  );
}
