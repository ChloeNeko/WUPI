import { BookOpenText, Brain, Check, Cpu, FolderOpen, LoaderCircle, RotateCcw, X, type LucideIcon } from "lucide-react";
import { useState, type CSSProperties, type ReactNode } from "react";
import { Button } from "@/components/common/Button";
import { Input } from "@/components/common/Field";
import {
  BACKENDS,
  ENGINE_BYTES,
  FIT_LABEL,
  FIT_NOTE,
  MEMORY_MODEL,
  STORYTELLER_MODEL,
  TIERS,
  bytes,
  cancelPlan,
  fitOf,
  isModelLink,
  pickModel,
  planNow,
  rate,
  retryPlan,
  timeLeft,
  usePlan,
  type Backend,
  type PartId,
  type Pick,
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

/** A storyteller of the player's own: a link to download, or a .gguf already on this PC. */
function CustomModel({ link, onLink, locked, onChosen }: { link: string; onLink: (l: string) => void; locked: boolean; onChosen: () => void }) {
  const [choosing, setChoosing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const choose = async () => {
    setChoosing(true);
    setError(null);
    try {
      if (await pickModel("narrator")) onChosen();
    } catch (e) {
      const why = String(e);
      setError(why.charAt(0).toUpperCase() + why.slice(1));
    } finally {
      setChoosing(false);
    }
  };

  const bad = !!link.trim() && !isModelLink(link);
  return (
    <>
      <div className="mt-3.5 flex items-center gap-3">
        <Input
          aria-label="Storyteller Link"
          placeholder="Paste a Hugging Face Link to a .gguf File"
          spellCheck={false}
          value={link}
          disabled={locked}
          onChange={(e) => onLink(e.target.value)}
        />
        <Button variant="glass" size="icon" aria-label="Choose a File on Your PC" disabled={locked || choosing} onClick={() => void choose()}>
          {choosing ? <LoaderCircle className="animate-spin" /> : <FolderOpen />}
        </Button>
      </div>
      <p className={cn("mt-3 text-[13px] leading-relaxed text-faint", (error || bad) && "text-destructive")}>
        {error ??
          (bad
            ? "That link needs to go straight to a .gguf file (on Hugging Face, open the file and copy its link)."
            : "Any GGUF model works. Paste its link and it downloads with the rest, or pick a file you already have with the folder.")}
      </p>
    </>
  );
}

/**
 * What WUPI downloads to run on this PC, said simply: the engine, the memory and the storyteller
 * (four sizes to pick from, each marked by how it runs here, or a model of the player's own).
 * Shared by the setup and Settings > Local; the download itself is started by whoever shows it
 * (lib/setup startPlan). `onChanged` runs when a model file on this PC was chosen.
 */
export function LocalPlan({
  status,
  system,
  backend,
  pick,
  onPick,
  link,
  onLink,
  recommended,
  onChanged,
}: {
  status: SetupStatus;
  system: SystemInfo | null;
  backend: Backend;
  pick: Pick;
  onPick: (p: Pick) => void;
  link: string;
  onLink: (l: string) => void;
  recommended: TierId | null;
  onChanged: () => void;
}) {
  const plan = usePlan();
  const t = pick === "custom" ? null : (TIERS.find((x) => x.id === pick) ?? TIERS[0]);
  const card = BACKENDS.find((b) => b.id === backend)?.label ?? "";
  const custom = pick === "custom" && !status.narrator.ok;
  const need = (status.engine.ok ? 0 : ENGINE_BYTES[backend]) + (status.narrator.ok || !t ? 0 : t.bytes) + (status.embed.ok ? 0 : MEMORY_MODEL.bytes);
  const tight = !!system && system.free > 0 && need + 2 * 1024 ** 3 > system.free;
  const locked = plan.running;

  return (
    <div className="flex flex-col gap-3">
      <Part
        id="engine"
        icon={Cpu}
        color="var(--pastel-sky)"
        title="The Engine"
        text={backend === "cpu" ? "llama.cpp, the program that runs the AI on your processor." : `llama.cpp, the program that runs the AI on your ${card} graphics card.`}
        size={ENGINE_BYTES[backend]}
        ready={status.engine.ok}
      />
      <Part
        id="embed"
        icon={Brain}
        color="var(--pastel-lavender)"
        title="The Memory"
        text={`${MEMORY_MODEL.name}, a small helper that lets WUPI remember what happened long ago.`}
        size={MEMORY_MODEL.bytes}
        ready={status.embed.ok}
      />
      <Part
        id="narrator"
        icon={BookOpenText}
        color="var(--pastel-pink)"
        title="The Storyteller"
        text={
          status.narrator.ok
            ? "The AI that writes your stories and plays everyone in them."
            : custom
              ? "A model of your own writes your stories and plays everyone in them."
              : `${STORYTELLER_MODEL}, the AI that writes your stories and plays everyone in them.`
        }
        size={t?.bytes ?? 0}
        ready={status.narrator.ok}
      >
        {!status.narrator.ok && (
          <>
            <p className="mt-3.5 text-[13px] leading-relaxed text-muted-foreground">
              Every size is the same storyteller, compressed more or less to fit. Bigger writes better; smaller fits more PCs.
            </p>
            <div className="mt-3 grid grid-cols-5 gap-2" role="radiogroup" aria-label="Storyteller Size">
              {TIERS.map((x) => {
                const fit = system ? fitOf(x, system) : null;
                return (
                  <button
                    key={x.id}
                    type="button"
                    role="radio"
                    aria-checked={x.id === pick}
                    disabled={locked}
                    onClick={() => onPick(x.id)}
                    className="plan-tier relative flex flex-col items-start rounded-2xl px-3.5 pt-3 pb-3 text-left outline-none disabled:pointer-events-none"
                    data-on={x.id === pick}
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
              <button
                type="button"
                role="radio"
                aria-checked={pick === "custom"}
                disabled={locked}
                onClick={() => onPick("custom")}
                className="plan-tier relative flex flex-col items-start rounded-2xl px-3.5 pt-3 pb-3 text-left outline-none disabled:pointer-events-none"
                data-on={pick === "custom"}
              >
                <span className="font-display text-[14px] font-semibold tracking-wide">Custom</span>
                <span className="text-[12px] text-muted-foreground">Your Own Model</span>
                <span className="mt-2 text-[11.5px] leading-snug text-faint">From a Link or File</span>
              </button>
            </div>
            {t ? (
              <p className="mt-3 text-[13px] leading-relaxed text-faint">
                <span className="text-muted-foreground">
                  {t.label} ({t.quant}):
                </span>{" "}
                {t.blurb} {system ? FIT_NOTE[fitOf(t, system)] : ""}
              </p>
            ) : (
              <CustomModel link={link} onLink={onLink} locked={locked} onChosen={onChanged} />
            )}
          </>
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
            <span className={cn("text-muted-foreground", tight && "text-destructive")}>
              {custom ? (need > 0 ? `${bytes(need)} Plus Your Model to Download` : "Your Model to Download") : need > 0 ? `${bytes(need)} to Download` : "Everything Is on Your PC"}
            </span>
            {system && system.free > 0 && <span className={cn("text-faint", tight && "text-destructive")}>{bytes(system.free)} Free on Your Drive</span>}
          </>
        )}
      </div>
    </div>
  );
}
