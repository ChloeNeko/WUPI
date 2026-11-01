import { Save } from "lucide-react";
import type { ButtonHTMLAttributes, CSSProperties } from "react";
import { cn } from "@/lib/utils";

interface SaveButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  color?: string;
  /** Plays a little pop to confirm a save. */
  saved?: boolean;
  size?: number;
}

/** A bare save slot icon, no circle. Grows and glows on hover. */
export function SaveButton({ color = "var(--primary)", saved, size = 26, className, style, ...props }: SaveButtonProps) {
  return (
    <button
      type="button"
      aria-label={saved ? "Saved" : "Save"}
      data-saved={saved}
      className={cn("save-icon grid size-11 place-items-center outline-none disabled:pointer-events-none", className)}
      style={{ "--c": color, ...style } as CSSProperties}
      {...props}
    >
      <Save style={{ width: size, height: size }} strokeWidth={2.1} />
    </button>
  );
}
