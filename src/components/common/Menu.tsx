import type { ComponentType, CSSProperties, ReactNode } from "react";
import { cn } from "@/lib/utils";

interface PopMenuProps {
  open: boolean;
  className?: string;
  /** Where the menu grows from. */
  origin?: "left" | "right" | "center" | "below";
  children: ReactNode;
}

/** Frosted dropdown panel with a springy entrance. */
export function PopMenu({ open, className, origin = "left", children }: PopMenuProps) {
  return (
    <div
      data-open={open}
      data-origin={origin}
      // Closed, it's only faded out: inert keeps Tab and Enter off its items too.
      inert={!open}
      className={cn("pop-menu glass-strong absolute z-50 rounded-3xl p-2", className)}
      style={{ transformOrigin: origin === "left" ? "20px 0" : origin === "right" ? "calc(100% - 20px) 0" : origin === "below" ? "20px 100%" : "50% 0" }}
    >
      {children}
    </div>
  );
}

interface MenuItemProps {
  icon: ComponentType<{ className?: string; strokeWidth?: number }>;
  label: string;
  color: string;
  onClick: () => void;
  spin?: boolean;
  selected?: boolean;
  disabled?: boolean;
  /** How many are waiting inside, shown at the end of the row. */
  count?: number;
  className?: string;
}

export function MenuItem({ icon: Icon, label, color, onClick, spin, selected, disabled, count, className }: MenuItemProps) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      data-selected={selected}
      className={cn("menu-item group flex h-11 w-full items-center gap-3 rounded-2xl px-2 text-left outline-none disabled:opacity-40", className)}
      style={{ "--c": color } as CSSProperties}
    >
      <span className="menu-chip grid size-8 shrink-0 place-items-center rounded-xl">
        <Icon className={cn("size-[17px]", spin && "animate-spin")} strokeWidth={2} />
      </span>
      <span className="truncate font-display text-[14px] font-medium tracking-wide text-foreground/90 transition-colors group-hover:text-foreground">
        {label}
      </span>
      {!!count && <span className="ml-auto pr-2 font-display text-[12px] font-semibold text-[var(--c)]">{count}</span>}
    </button>
  );
}

export function MenuDivider() {
  return <div className="mx-3 my-1.5 h-px bg-[var(--border)]" />;
}
