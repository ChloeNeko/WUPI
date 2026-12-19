import type { InputHTMLAttributes, ReactNode, TextareaHTMLAttributes } from "react";
import { cn } from "@/lib/utils";

const FIELD =
  "w-full rounded-2xl border border-[var(--input)] bg-white/[0.03] px-4 text-[15px] text-foreground outline-none " +
  "placeholder:text-faint transition-[border-color,background-color,box-shadow] duration-200 " +
  "hover:border-[var(--border-strong)] focus:border-[color-mix(in_oklch,var(--primary)_55%,transparent)] " +
  "focus:bg-white/[0.05] focus:shadow-[0_0_0_4px_color-mix(in_oklch,var(--primary)_12%,transparent)]";

export function Input({ className, ...props }: InputHTMLAttributes<HTMLInputElement>) {
  return <input className={cn(FIELD, "h-11", className)} {...props} />;
}

export function Textarea({ className, ...props }: TextareaHTMLAttributes<HTMLTextAreaElement>) {
  return <textarea className={cn(FIELD, "min-h-32 resize-none py-3 leading-relaxed", className)} {...props} />;
}

/** `action` sits at the right end of the label row (the Designer's wand). */
export function Field({ label, htmlFor, action, children }: { label: string; htmlFor?: string; action?: ReactNode; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-2">
      <div className={cn("flex items-center gap-2", action ? "min-h-7" : undefined)}>
        <label htmlFor={htmlFor} className="flex-1 pl-1 font-display text-[13px] font-medium tracking-wide text-muted-foreground">
          {label}
        </label>
        {action}
      </div>
      {children}
    </div>
  );
}

interface ToggleProps {
  checked: boolean;
  onChange: (v: boolean) => void;
  label: string;
  disabled?: boolean;
}

export function Toggle({ checked, onChange, label, disabled }: ToggleProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cn(
        "relative h-7 w-12 shrink-0 rounded-full border outline-none transition-[background-color,border-color,opacity] duration-300 disabled:pointer-events-none disabled:opacity-35",
        checked
          ? "border-[color-mix(in_oklch,var(--primary)_50%,transparent)] bg-[color-mix(in_oklch,var(--primary)_30%,transparent)]"
          : "border-[var(--input)] bg-white/[0.05]",
      )}
    >
      <span
        className={cn(
          "absolute top-1/2 left-1 size-5 -translate-y-1/2 rounded-full transition-all duration-300 [transition-timing-function:var(--ease-spring)]",
          checked ? "translate-x-5 bg-primary shadow-[0_0_12px_var(--primary)]" : "bg-muted-foreground/70",
        )}
      />
    </button>
  );
}
