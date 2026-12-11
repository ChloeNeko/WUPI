import { useId, type ButtonHTMLAttributes, type CSSProperties } from "react";
import { cn } from "@/lib/utils";

interface BubblyPlusProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** Pastel the plus is painted in. */
  color?: string;
  size?: number;
}

/** A thick, gummy plus with no circle behind it. Grows, tilts and glows on hover. */
export function BubblyPlus({ color = "var(--primary)", size = 56, className, style, ...props }: BubblyPlusProps) {
  const id = useId();
  return (
    <button
      type="button"
      className={cn("bubbly-plus grid place-items-center outline-none", className)}
      style={{ "--c": color, width: size, height: size, ...style } as CSSProperties}
      {...props}
    >
      <svg viewBox="0 0 48 48" className="size-full overflow-visible" aria-hidden>
        <defs>
          <linearGradient id={id} x1="0" y1="0" x2="1" y2="1">
            <stop offset="0" style={{ stopColor: `color-mix(in oklch, ${color} 75%, white)` }} />
            <stop offset="1" style={{ stopColor: color }} />
          </linearGradient>
        </defs>
        <g fill={`url(#${id})`}>
          <rect x="17" y="5" width="14" height="38" rx="7" />
          <rect x="5" y="17" width="38" height="14" rx="7" />
        </g>
        {/* Glossy highlights */}
        <rect x="20.5" y="8.5" width="4" height="8" rx="2" fill="white" opacity="0.5" />
        <rect x="8.5" y="20.5" width="7" height="3.6" rx="1.8" fill="white" opacity="0.35" />
      </svg>
    </button>
  );
}
