import type { CSSProperties, ReactNode } from "react";
import type { LucideIcon } from "lucide-react";
import { cn } from "@/lib/utils";

export function Page({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cn("page-enter mx-auto w-full max-w-6xl px-10 pt-20 pb-20", className)}>{children}</div>;
}

interface PageHeaderProps {
  title: string;
  icon: LucideIcon;
  color: string;
  actions?: ReactNode;
  /** Shown before the icon, e.g. a back button. */
  leading?: ReactNode;
}

export function PageHeader({ title, icon: Icon, color, actions, leading }: PageHeaderProps) {
  return (
    <div className="mb-8 flex items-center justify-between gap-6">
      <div className="flex min-w-0 items-center gap-4">
        {leading}
        <span
          className="grid size-12 place-items-center rounded-2xl border"
          style={{
            color,
            background: `color-mix(in oklch, ${color} 12%, transparent)`,
            borderColor: `color-mix(in oklch, ${color} 30%, transparent)`,
            boxShadow: `0 0 28px -8px color-mix(in oklch, ${color} 50%, transparent)`,
          }}
        >
          <Icon className="size-[22px]" strokeWidth={1.9} />
        </span>
        <h1 className="truncate font-display text-[2rem] font-semibold tracking-wide">{title}</h1>
      </div>
      {actions && <div className="flex items-center gap-2.5">{actions}</div>}
    </div>
  );
}

export function SectionTitle({ children, action }: { children: ReactNode; action?: ReactNode }) {
  return (
    <div className="mb-4 flex items-center justify-between">
      <h2 className="font-display text-[13px] font-semibold uppercase tracking-[0.18em] text-muted-foreground">
        {children}
      </h2>
      {action}
    </div>
  );
}

interface EmptyStateProps {
  icon: LucideIcon;
  title: string;
  color?: string;
  action?: ReactNode;
  className?: string;
}

export function EmptyState({ icon: Icon, title, color = "var(--primary)", action, className }: EmptyStateProps) {
  return (
    <div
      className={cn(
        "glass flex flex-col items-center justify-center gap-4 rounded-3xl px-8 py-16 text-center",
        className,
      )}
    >
      <span
        className="grid size-14 place-items-center rounded-full"
        style={{ color, background: `color-mix(in oklch, ${color} 10%, transparent)` } as CSSProperties}
      >
        <Icon className="size-6" strokeWidth={1.8} />
      </span>
      <p className="font-display text-lg font-medium text-muted-foreground">{title}</p>
      {action}
    </div>
  );
}
