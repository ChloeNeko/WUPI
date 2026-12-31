import { ChevronDown, LoaderCircle, X, type LucideIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Button } from "@/components/common/Button";
import { engineInfo, type EngineInfo } from "@/lib/story/narrator";
import { cn } from "@/lib/utils";

/** A setting on one line: what it is on the left, the control or the value on the right. */
export function Row({ label, dim, className, children }: { label: ReactNode; dim?: boolean; className?: string; children: ReactNode }) {
  return (
    <div className={cn("settings-row flex min-h-16 items-center justify-between gap-6 border-b border-[var(--border)] py-4 last:border-b-0", className)}>
      <span className={cn("shrink-0 font-display text-[15px] font-medium tracking-wide transition-opacity duration-300", dim && "opacity-40")}>{label}</span>
      <div className="flex min-w-0 flex-1 items-center justify-end gap-3">{children}</div>
    </div>
  );
}

export function Value({ children, className }: { children: ReactNode; className?: string }) {
  return <span className={cn("truncate text-[15px] text-muted-foreground", className)}>{children}</span>;
}

/** A line of words between rows: a note, or what went wrong. */
export function Note({ children, error }: { children: ReactNode; error?: boolean }) {
  return <p className={cn("settings-row border-b border-[var(--border)] py-4 text-sm leading-relaxed break-words last:border-b-0", error ? "text-destructive" : "text-muted-foreground")}>{children}</p>;
}

/** Splits a section into groups, named in the middle of the line. */
export function Divider({ children }: { children: ReactNode }) {
  return <div className="settings-divider">{children}</div>;
}

/** 19132894048 is "17.8 GB". */
export function size(bytes: number) {
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  if (bytes >= 1024 ** 2) return `${Math.round(bytes / 1024 ** 2)} MB`;
  return `${Math.max(bytes > 0 ? 1 : 0, Math.round(bytes / 1024))} KB`;
}

/** Two decimals at most, no trailing zeros: 1, 0.95, 64. */
const shown = (n: number) => String(Math.round(n * 100) / 100);

/** A number on a slider, with the number beside it. */
export function SliderRow({ label, value, min, max, step, color, onChange }: { label: string; value: number; min: number; max: number; step: number; color: string; onChange: (v: number) => void }) {
  return (
    <Row label={label}>
      <input
        type="range"
        aria-label={label}
        className="zoom-slider w-full max-w-xs"
        style={{ "--c": color } as CSSProperties}
        min={min}
        max={max}
        step={step}
        value={value}
        onChange={(e) => onChange(Number(e.target.value))}
      />
      <span className="w-12 text-right font-display text-[14px] font-medium tabular-nums tracking-wide text-muted-foreground">{shown(value)}</span>
    </Row>
  );
}

/** Settings most people never need, folded away until asked for. */
export function Reveal({ label, children }: { label: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="settings-row border-b border-[var(--border)] last:border-b-0">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className="group flex min-h-16 w-full items-center justify-between gap-6 py-4 text-left outline-none"
      >
        <span className="font-display text-[15px] font-medium tracking-wide text-muted-foreground transition-colors group-hover:text-foreground">{label}</span>
        <span className="grid size-9 place-items-center rounded-xl text-muted-foreground transition-colors group-hover:bg-white/[0.05] group-hover:text-foreground">
          <ChevronDown className={cn("size-[18px] transition-transform duration-300", open && "rotate-180")} strokeWidth={2.2} />
        </span>
      </button>
      <div className={cn("grid transition-[grid-template-rows] duration-300 ease-out", open ? "grid-rows-[1fr]" : "grid-rows-[0fr]")} inert={!open}>
        <div className="overflow-hidden">
          <div className="mb-4 rounded-2xl border border-[var(--border)] bg-white/[0.02] px-5">{children}</div>
        </div>
      </div>
    </div>
  );
}

/** An icon button that asks for a second click before it does something that can't be undone. */
export function ConfirmButton({ label, confirmLabel, disabled, onConfirm, children }: { label: string; confirmLabel: string; disabled?: boolean; onConfirm: () => void; children: ReactNode }) {
  const [asking, setAsking] = useState(false);
  useEffect(() => {
    if (!asking) return;
    const t = window.setTimeout(() => setAsking(false), 3000);
    return () => window.clearTimeout(t);
  }, [asking]);
  return (
    <Button
      variant="glass"
      size="icon"
      aria-label={asking ? confirmLabel : label}
      disabled={disabled}
      className={cn(
        asking
          ? "animate-pulse bg-[color-mix(in_oklch,var(--destructive)_18%,transparent)] text-destructive hover:bg-[color-mix(in_oklch,var(--destructive)_26%,transparent)] hover:text-destructive"
          : "hover:text-destructive",
      )}
      onClick={() => {
        if (!asking) return setAsking(true);
        setAsking(false);
        onConfirm();
      }}
    >
      {children}
    </Button>
  );
}

/**
 * A warning before something that can't be undone: what it does, then Cancel or the action.
 * Clicking outside it cancels too.
 */
export function Warning({ icon: Icon, title, text, action, onCancel, onConfirm }: { icon: LucideIcon; title: string; text: string; action: string; onCancel: () => void; onConfirm: () => void }) {
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCancel();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [onCancel]);
  // On the page itself: Settings' frosted panels would hold a fixed layer inside them.
  return createPortal(
    <div className="chat-modal" style={{ zIndex: 92 }} onMouseDown={onCancel}>
      <div className="chat-dialog max-w-md" role="alertdialog" aria-modal="true" aria-label={title} onMouseDown={(e) => e.stopPropagation()}>
        <Icon className="chat-dialog-icon" strokeWidth={2} aria-hidden />
        <div className="chat-dialog-title">{title}</div>
        <p className="-mt-1 text-center text-[14px] leading-relaxed text-muted-foreground">{text}</p>
        <div className="chat-dialog-row">
          <button type="button" className="chat-db" aria-label="Cancel" autoFocus onClick={onCancel}>
            <X strokeWidth={2.4} />
          </button>
          <button type="button" className="chat-db is-danger" aria-label={action} onClick={onConfirm}>
            <Icon />
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

/**
 * Settings that save a moment after the last change (so dragging a slider or typing a key
 * doesn't write on every step), and once more if Settings closes before then. Null until loaded.
 */
export function useSaved<T>(load: () => Promise<T | null>, save: (v: T) => Promise<void>): [T | null, (v: T) => void] {
  const [value, setValue] = useState<T | null>(null);
  const pending = useRef<T | null>(null);
  const timer = useRef(0);
  const saveRef = useRef(save);
  saveRef.current = save;
  useEffect(() => {
    void load().then(setValue);
    // Loaded once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(
    () => () => {
      window.clearTimeout(timer.current);
      if (pending.current) void saveRef.current(pending.current).catch(() => {});
    },
    [],
  );
  const change = useCallback((v: T) => {
    setValue(v);
    pending.current = v;
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      pending.current = null;
      void saveRef.current(v).catch(() => {});
    }, 600);
  }, []);
  return [value, change];
}

/* What the backend knows about the engine and the disk, shared by Local and Storage. */

export type Loaded = { info: EngineInfo | null; error: string | null; loading: boolean; reload: () => void };

/** The engine's state and what's on disk. Keeps asking while the model is still loading. */
export function useEngineInfo(): Loaded {
  const [state, setState] = useState<{ info: EngineInfo | null; error: string | null; loading: boolean }>({ info: null, error: null, loading: true });
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let live = true;
    let timer = 0;
    engineInfo()
      .then((info) => {
        if (!live) return;
        setState({ info, error: null, loading: false });
        if (info && info.narrator !== "ready") timer = window.setTimeout(() => setTick((n) => n + 1), info.narrator === "starting" ? 1500 : 6000);
      })
      .catch((e) => live && setState({ info: null, error: String(e), loading: false }));
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [tick]);
  return { ...state, reload: () => setTick((n) => n + 1) };
}

export const STATE: Record<EngineInfo["narrator"], { label: string; color: string }> = {
  ready: { label: "Ready", color: "var(--pastel-mint)" },
  starting: { label: "Waking Up", color: "var(--pastel-butter)" },
  failed: { label: "Asleep", color: "var(--destructive)" },
};

/** A colored light and a word. */
export function Light({ color, label, pulse }: { color: string; label: string; pulse?: boolean }) {
  return (
    <span className="flex shrink-0 items-center gap-2 font-display text-[14px] font-medium tracking-wide" style={{ color }}>
      <span className={cn("size-2 rounded-full", pulse && "animate-pulse")} style={{ background: color, boxShadow: `0 0 10px ${color}` }} />
      {label}
    </span>
  );
}

export function Status({ state }: { state: EngineInfo["narrator"] }) {
  const s = STATE[state];
  return <Light color={s.color} label={s.label} pulse={state === "starting"} />;
}

/** Waiting for the backend, or there isn't one. */
export function Nothing({ loading, error }: { loading: boolean; error: string | null }) {
  return (
    <div className="grid min-h-72 place-items-center px-6 text-center">
      {loading ? (
        <LoaderCircle className="size-6 animate-spin text-muted-foreground" aria-hidden />
      ) : (
        <div className="flex max-w-lg flex-col items-center gap-3">
          <p className="font-display text-lg font-medium tracking-wide text-muted-foreground">{error ? "The Engine Could Not Start" : "Only in the WUPI App"}</p>
          {error && <p className="text-sm leading-relaxed text-faint">{error}</p>}
        </div>
      )}
    </div>
  );
}
