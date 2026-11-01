import type { ButtonHTMLAttributes } from "react";
import { cn } from "@/lib/utils";

type Variant = "primary" | "glass" | "ghost";
type Size = "sm" | "md" | "lg" | "icon" | "icon-lg";

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  size?: Size;
}

const VARIANTS: Record<Variant, string> = {
  primary:
    "bg-primary text-primary-foreground shadow-[0_2px_14px_-4px_color-mix(in_oklch,var(--primary)_70%,transparent)] hover:brightness-105 hover:shadow-[0_2px_18px_-3px_color-mix(in_oklch,var(--primary)_80%,transparent)]",
  glass: "glass text-foreground hover:border-[var(--border-strong)] hover:bg-white/[0.06]",
  ghost: "text-muted-foreground hover:bg-white/[0.05] hover:text-foreground",
};

const SIZES: Record<Size, string> = {
  sm: "h-8 gap-1.5 rounded-xl px-3 text-[13px]",
  md: "h-10 gap-2 rounded-2xl px-4 text-sm",
  lg: "h-12 gap-2.5 rounded-2xl px-6 text-[15px]",
  icon: "size-10 rounded-2xl [&_svg]:!size-[18px] hover:scale-[1.07]",
  "icon-lg": "size-12 rounded-2xl [&_svg]:!size-5 hover:scale-[1.07]",
};

export function Button({ variant = "glass", size = "md", className, type = "button", ...props }: ButtonProps) {
  return (
    <button
      type={type}
      className={cn(
        "inline-flex shrink-0 items-center justify-center font-display font-medium tracking-wide outline-none select-none",
        "transition-[transform,filter,box-shadow,background-color,border-color,color] duration-200 [transition-timing-function:var(--ease-spring)] active:scale-[0.95]",
        "disabled:pointer-events-none disabled:opacity-50 [&_svg]:size-4 [&_svg]:shrink-0",
        VARIANTS[variant],
        SIZES[size],
        className,
      )}
      {...props}
    />
  );
}
