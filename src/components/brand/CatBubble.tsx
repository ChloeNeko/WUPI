import { useId } from "react";
import { cn } from "@/lib/utils";

/** A chat bubble with cat ears and a little face. */
export function CatBubble({ className }: { className?: string }) {
  const id = useId();
  const ink = "oklch(0.24 0.04 320)";
  return (
    <svg viewBox="0 0 64 64" className={cn("size-14", className)} aria-hidden>
      <defs>
        <linearGradient id={id} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" style={{ stopColor: "var(--pastel-pink)" }} />
          <stop offset="1" style={{ stopColor: "var(--pastel-lavender)" }} />
        </linearGradient>
      </defs>
      <g fill={`url(#${id})`} stroke={`url(#${id})`} strokeWidth="4" strokeLinejoin="round">
        <polygon points="12,22 15,7 27,16" />
        <polygon points="52,22 49,7 37,16" />
        <rect x="6" y="15" width="52" height="37" rx="17" />
        <polygon points="42,48 49.5,55 47.5,45" />
      </g>
      <polygon points="15.5,18 17,11.5 22,15.5" fill="var(--pastel-pink)" opacity="0.65" />
      <polygon points="48.5,18 47,11.5 42,15.5" fill="var(--pastel-pink)" opacity="0.65" />
      <ellipse cx="18.5" cy="38" rx="3.6" ry="2.2" fill="var(--magenta)" opacity="0.3" />
      <ellipse cx="45.5" cy="38" rx="3.6" ry="2.2" fill="var(--magenta)" opacity="0.3" />
      <path d="M21 31.5 q3 -3.6 6 0" fill="none" stroke={ink} strokeWidth="2.6" strokeLinecap="round" />
      <path d="M37 31.5 q3 -3.6 6 0" fill="none" stroke={ink} strokeWidth="2.6" strokeLinecap="round" />
      <path d="M27.5 37.5 q2.25 2.8 4.5 0 q2.25 2.8 4.5 0" fill="none" stroke={ink} strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}
