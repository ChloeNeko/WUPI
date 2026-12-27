import { Check, ChevronDown } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { cn } from "@/lib/utils";

interface SelectProps<T extends string> {
  value: T;
  options: { id: T; label: string }[];
  onChange: (id: T) => void;
  /** For screen readers: what's being picked. */
  label: string;
  color?: string;
  /** Opens above the button instead of below it, for one near the bottom of a panel. */
  up?: boolean;
  className?: string;
}

/** A dropdown: the choice on a glass button, the others in a frosted panel. */
export function Select<T extends string>({ value, options, onChange, label, color = "var(--primary)", up, className }: SelectProps<T>) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const current = options.find((o) => o.id === value) ?? options[0];

  useEffect(() => {
    if (!open) return;
    const away = (e: PointerEvent) => {
      if (!box.current?.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setOpen(false);
      }
    };
    window.addEventListener("pointerdown", away);
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("pointerdown", away);
      window.removeEventListener("keydown", key);
    };
  }, [open]);

  return (
    <div ref={box} className={cn("relative", className)}>
      <button
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={label}
        onClick={() => setOpen((o) => !o)}
        className="glass flex h-11 w-full items-center justify-between gap-2.5 rounded-2xl px-4 font-display text-[14px] font-medium tracking-wide text-foreground/90 outline-none transition-colors hover:text-foreground"
      >
        {current?.label}
        <ChevronDown className={cn("size-4 text-muted-foreground transition-transform duration-300", open && "rotate-180")} strokeWidth={2.2} />
      </button>
      <div
        role="listbox"
        aria-label={label}
        data-open={open}
        inert={!open}
        className={cn("pop-menu glass-strong absolute right-0 left-0 z-50 rounded-3xl p-1.5", up ? "bottom-[calc(100%+8px)]" : "top-[calc(100%+8px)]")}
        style={{ transformOrigin: up ? "50% 100%" : "50% 0" }}
      >
        {options.map((o) => {
          const on = o.id === value;
          return (
            <button
              key={o.id}
              type="button"
              role="option"
              aria-selected={on}
              onClick={() => {
                onChange(o.id);
                setOpen(false);
              }}
              className={cn(
                "flex h-10 w-full items-center justify-between gap-1.5 rounded-2xl px-3 text-left font-display text-[14px] font-medium tracking-wide outline-none transition-colors",
                on ? "text-foreground" : "text-muted-foreground hover:bg-white/[0.06] hover:text-foreground focus-visible:bg-white/[0.06]",
              )}
              style={on ? { background: `color-mix(in oklch, ${color} 12%, transparent)` } : undefined}
            >
              {o.label}
              {on && <Check className="size-4 shrink-0" style={{ color }} strokeWidth={2.6} />}
            </button>
          );
        })}
      </div>
    </div>
  );
}
