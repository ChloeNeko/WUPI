import { cn } from "@/lib/utils";

export interface SegmentOption<T extends string> {
  id: T;
  label: string;
  color?: string;
  /** Grayed out and can't be picked. */
  disabled?: boolean;
}

interface SegmentedProps<T extends string> {
  options: SegmentOption<T>[];
  value: T;
  onChange: (id: T) => void;
  size?: "sm" | "md";
  className?: string;
}

export function Segmented<T extends string>({ options, value, onChange, size = "md", className }: SegmentedProps<T>) {
  return (
    <div role="tablist" className={cn("glass inline-flex items-center gap-1 rounded-2xl p-1", className)}>
      {options.map((o) => {
        const active = o.id === value;
        const color = o.color ?? "var(--primary)";
        return (
          <button
            key={o.id}
            role="tab"
            type="button"
            aria-selected={active}
            disabled={o.disabled}
            onClick={() => onChange(o.id)}
            className={cn(
              "rounded-xl border border-transparent font-display font-medium tracking-wide outline-none transition-all duration-200 disabled:pointer-events-none disabled:opacity-30",
              size === "md" ? "h-8 px-4 text-[13px]" : "h-7 px-3 text-xs",
              active ? "text-foreground" : "text-muted-foreground hover:text-foreground",
            )}
            style={
              active
                ? {
                    background: `color-mix(in oklch, ${color} 16%, transparent)`,
                    borderColor: `color-mix(in oklch, ${color} 35%, transparent)`,
                    color,
                  }
                : undefined
            }
          >
            {o.label}
          </button>
        );
      })}
    </div>
  );
}
