import { Brain, Check, Cpu, FolderOpen, LoaderCircle, RotateCcw, Sparkles, X, type LucideIcon } from "lucide-react";
import { useState, type CSSProperties, type ReactNode } from "react";
import { Button } from "@/components/common/Button";
import {
  ENGINE_BYTES,
  LOCAL_MODEL,
  MEMORY_MODEL,
  QWEN_MODEL,
  STABLE_BYTES,
  VENDOR_LABEL,
  bytes,
  cancelPlan,
  fileName,
  isGemma,
  isQwen,
  pickModel,
  planNow,
  rate,
  recommendedPick,
  retryPlan,
  timeLeft,
  usePlan,
  vendorOf,
  type Backend,
  type PartId,
  type Pick,
  type SetupStatus,
  type SystemInfo,
} from "@/lib/setup";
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
      <span className="text-[12.5px] text-muted-foreground">{sub}</span>
    </button>
  );
}

/**
 * What WUPI needs to run on this PC, said simply: the engines and the memory, which come by
 * themselves for the graphics card WUPI found, and the local model, the one choice: Gemma 4
 * (E4B), which only keeps track, Qwen 4 (35B), which also tells the story, or a .gguf already on
 * this PC. The one this PC runs best is marked. Shared by the setup, the 0.2.1 popup and Settings > Local; the
 * download itself is started by whoever shows it (lib/setup startPlan). `onChanged` runs when a
 * model file on this PC was chosen.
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
  const [choosing, setChoosing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const vendor = vendorOf(system, backend);
  const gemma = isGemma(status);
  const qwen = isQwen(status);
  const own = pick === "own";
  const best = recommendedPick(system);
  // The local model picked, still to download.
  const model = pick === "gemma" && !gemma ? LOCAL_MODEL.bytes : pick === "qwen" && !qwen ? QWEN_MODEL.bytes : 0;
  const engines = (status.engine.ok ? 0 : ENGINE_BYTES[backend]) + (status.stable.ok ? 0 : STABLE_BYTES[backend]);
  const need = engines + (status.embed.ok ? 0 : MEMORY_MODEL.bytes) + model;
  const tight = !!system && system.free > 0 && need + 2 * 1024 ** 3 > system.free;
  const locked = plan.running;

  const choose = async () => {
    setChoosing(true);
    setError(null);
    try {
      if (await pickModel("narrator")) onChanged();
    } catch (e) {
      const why = String(e);
      setError(why.charAt(0).toUpperCase() + why.slice(1));
    } finally {
      setChoosing(false);
    }
  };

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
          pick === "gemma"
            ? "Keeps track of everything in your stories behind the scenes, while an online storyteller tells the story."
            : "Keeps track of everything in your stories behind the scenes. It tells the story too, unless you connect a storyteller."
        }
        size={pick === "gemma" ? LOCAL_MODEL.bytes : pick === "qwen" ? QWEN_MODEL.bytes : 0}
        ready={own ? status.narrator.ok : pick === "qwen" ? qwen : gemma}
      >
        <div className="mt-4 grid grid-cols-3 gap-2" role="radiogroup" aria-label="Your Local Model">
          <Choice
            on={pick === "gemma"}
            disabled={locked}
            onClick={() => onPick("gemma")}
            title={LOCAL_MODEL.name}
            sub={`Tracker Only · ${gemma ? "On Your PC" : bytes(LOCAL_MODEL.bytes)}`}
            badge={best === "gemma" ? "Recommended" : undefined}
          />
          <Choice
            on={pick === "qwen"}
            disabled={locked}
            onClick={() => onPick("qwen")}
            title={QWEN_MODEL.name}
            sub={`Tracker and Storyteller · ${qwen ? "On Your PC" : bytes(QWEN_MODEL.bytes)}`}
            badge={best === "qwen" ? "Recommended" : undefined}
          />
          <Choice on={own} disabled={locked} onClick={() => onPick("own")} title="My Own Model" sub="A .gguf File on Your PC" />
        </div>
        {own && (
          <div className="mt-3 flex items-center gap-3">
            <span className={cn("min-w-0 flex-1 truncate text-[13.5px]", status.narrator.ok ? "text-muted-foreground" : "text-faint")}>
              {status.narrator.ok ? fileName(status.narrator.path) : "No File Chosen Yet"}
            </span>
            <Button variant="glass" size="icon" aria-label="Choose a File on Your PC" disabled={locked || choosing} onClick={() => void choose()}>
              {choosing ? <LoaderCircle className="animate-spin" /> : <FolderOpen />}
            </Button>
          </div>
        )}
        {error && <p className="mt-2 text-[13px] leading-relaxed text-destructive">{error}</p>}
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
