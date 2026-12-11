import type { CSSProperties, ReactNode } from "react";
import { Plus, type LucideIcon } from "lucide-react";
import { cn } from "@/lib/utils";

interface ArtCardProps {
  name: string;
  image: string | null;
  icon: LucideIcon;
  color: string;
  badge?: string;
  /** Small lines under the name, like who a save is played as and where it stands. */
  caption?: ReactNode;
  onClick: () => void;
  /** A control in the top right corner, like Play. Sits beside the card button, not inside it. */
  action?: ReactNode;
}

/** Portrait card with cover art, used for cards and player cards. */
export function ArtCard({ action, ...props }: ArtCardProps) {
  if (!action) return <ArtCardFace {...props} />;
  return (
    <div className="art-wrap relative">
      <ArtCardFace {...props} />
      <div className="art-action absolute top-3 right-3 z-10">{action}</div>
    </div>
  );
}

function ArtCardFace({ name, image, icon: Icon, color, badge, caption, onClick }: Omit<ArtCardProps, "action">) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="art-card group relative aspect-[3/4] w-full overflow-hidden rounded-3xl border border-[var(--border)] text-left outline-none"
      style={{ "--c": color } as CSSProperties}
    >
      {image ? (
        <img
          src={image}
          alt=""
          draggable={false}
          className="absolute inset-0 size-full object-cover transition-transform duration-500 [transition-timing-function:var(--ease-out)] group-hover:scale-[1.04]"
        />
      ) : (
        <div
          className="absolute inset-0 grid place-items-center bg-white/[0.025]"
          style={{ background: `radial-gradient(80% 60% at 50% 35%, color-mix(in oklch, ${color} 20%, transparent), transparent)` }}
        >
          <Icon className="size-16 opacity-40" style={{ color }} strokeWidth={1.4} />
        </div>
      )}

      <div className="absolute inset-x-0 bottom-0 h-1/2 bg-gradient-to-t from-[oklch(0.12_0.014_295/92%)] via-[oklch(0.12_0.014_295/45%)] to-transparent" />

      {badge && (
        <span
          className="absolute top-3 left-3 flex h-7 items-center gap-1.5 rounded-xl px-2.5 font-display text-[11px] font-semibold tracking-wide"
          style={{ color, background: "oklch(0.15 0.014 295 / 78%)" }}
        >
          <Icon className="size-3.5" strokeWidth={2.2} />
          {badge}
        </span>
      )}

      <span className="absolute inset-x-4 bottom-4 flex flex-col gap-1.5">
        <span className="truncate font-display text-lg font-semibold tracking-wide">{name || "Untitled"}</span>
        {caption}
      </span>
    </button>
  );
}

interface AddCardProps {
  label: string;
  icon: LucideIcon;
  color: string;
  onClick: () => void;
  className?: string;
}

/** Inviting portrait slot for adding something new. */
export function AddCard({ label, icon: Icon, color, onClick, className }: AddCardProps) {
  return (
    <button
      type="button"
      aria-label={label}
      onClick={onClick}
      className={cn("add-card group relative aspect-[3/4] w-full rounded-3xl p-px text-left outline-none", className)}
      style={{ "--c": color } as CSSProperties}
    >
      <span className="add-card-ring absolute inset-0 rounded-3xl" aria-hidden />
      <span className="relative flex size-full flex-col items-center justify-center gap-5 overflow-hidden rounded-[calc(1.5rem-1px)] bg-[oklch(0.17_0.015_295/92%)]">
        <span
          aria-hidden
          className="absolute inset-0 opacity-50 transition-opacity duration-500 group-hover:opacity-100"
          style={{ background: `radial-gradient(70% 50% at 50% 42%, color-mix(in oklch, ${color} 18%, transparent), transparent)` }}
        />

        <span
          className="relative grid size-16 place-items-center rounded-full transition-[transform,box-shadow] duration-500 [transition-timing-function:var(--ease-spring)] group-hover:scale-110"
          style={{
            color,
            background: `color-mix(in oklch, ${color} 15%, transparent)`,
            boxShadow: `0 0 0 1px color-mix(in oklch, ${color} 35%, transparent), 0 0 28px -6px color-mix(in oklch, ${color} 55%, transparent)`,
          }}
        >
          <Icon className="size-7" strokeWidth={1.9} />
          <span
            className="absolute -right-1 -bottom-1 grid size-6 place-items-center rounded-full text-[var(--primary-foreground)] transition-transform duration-500 [transition-timing-function:var(--ease-spring)] group-hover:rotate-90"
            style={{ background: color, boxShadow: `0 0 0 3px oklch(0.17 0.015 295), 0 0 12px -2px ${color}` }}
          >
            <Plus className="size-3.5" strokeWidth={3} />
          </span>
        </span>
        <span className="relative font-display text-base font-semibold tracking-wide text-foreground/85 transition-colors group-hover:text-foreground">
          {label}
        </span>
      </span>
    </button>
  );
}
