import { Check } from "lucide-react";
import type { CSSProperties } from "react";
import { KIND_BY_ID, type Card } from "@/lib/cards/cards";
import { cn } from "@/lib/utils";

interface CardChipsProps {
  cards: Card[];
  /** Ids of the ones picked. */
  picked: string[];
  onToggle: (id: string) => void;
  /** The pastel a picked chip takes. Left out, each takes its own kind's. */
  color?: string;
  /** Shown when there's nothing to pick from. */
  empty: string;
}

/** Cards to pick from, each a small chip with its picture: a Group's Members, a World's
 *  Characters, a character's World or Scenario. */
export function CardChips({ cards, picked, onToggle, color, empty }: CardChipsProps) {
  if (cards.length === 0) return <p className="pl-1 font-display text-sm text-faint">{empty}</p>;
  return (
    <div className="flex flex-wrap gap-2">
      {cards.map((c) => {
        const on = picked.includes(c.id);
        const kind = KIND_BY_ID[c.kind];
        const tint = color ?? kind.color;
        return (
          <button
            key={c.id}
            type="button"
            aria-pressed={on}
            onClick={() => onToggle(c.id)}
            className={cn(
              "flex h-10 items-center gap-2 rounded-2xl border pr-3.5 pl-1.5 font-display text-sm font-medium outline-none transition-all duration-200",
              on ? "text-foreground" : "border-[var(--input)] bg-white/[0.03] text-muted-foreground hover:text-foreground",
            )}
            style={
              on
                ? ({
                    borderColor: `color-mix(in oklch, ${tint} 45%, transparent)`,
                    background: `color-mix(in oklch, ${tint} 14%, transparent)`,
                  } as CSSProperties)
                : undefined
            }
          >
            <span className="grid size-7 place-items-center overflow-hidden rounded-lg bg-white/[0.06]">
              {c.image ? (
                <img src={c.image} alt="" className="size-full object-cover" draggable={false} />
              ) : on ? (
                <Check className="size-4" style={{ color: tint }} />
              ) : (
                <kind.icon className="size-4" />
              )}
            </span>
            {c.name || "Untitled"}
          </button>
        );
      })}
    </div>
  );
}
