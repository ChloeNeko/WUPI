import type { CSSProperties } from "react";
import { cn } from "@/lib/utils";

interface ChipsProps {
  options: readonly string[];
  /** Selected options. */
  value: string[];
  onToggle: (option: string) => void;
  color?: string;
}

/** Row of pill toggles. */
export function Chips({ options, value, onToggle, color = "var(--primary)" }: ChipsProps) {
  return (
    <div className="flex flex-wrap gap-2">
      {options.map((o) => {
        const on = value.includes(o);
        return (
          <button
            key={o}
            type="button"
            aria-pressed={on}
            onClick={() => onToggle(o)}
            className={cn(
              "h-9 rounded-xl border px-3.5 font-display text-[13px] font-medium tracking-wide outline-none transition-all duration-200",
              on ? "" : "border-[var(--input)] bg-white/[0.03] text-muted-foreground hover:border-[var(--border-strong)] hover:text-foreground",
            )}
            style={
              on
                ? ({
                    color,
                    borderColor: `color-mix(in oklch, ${color} 45%, transparent)`,
                    background: `color-mix(in oklch, ${color} 14%, transparent)`,
                  } as CSSProperties)
                : undefined
            }
          >
            {o}
          </button>
        );
      })}
    </div>
  );
}
