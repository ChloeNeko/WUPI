import { Undo2, WandSparkles } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { useDismiss } from "@/lib/hooks";
import { log } from "@/lib/app/log";
import { cn } from "@/lib/utils";

interface AssistProps {
  /** What the wand does, for screen readers: "Write Description". */
  label: string;
  color?: string;
  /** Writes and applies the field. Returns how to put back what it replaced, if anything. */
  run: (instructions: string) => Promise<(() => void) | void>;
  /** Asks for instructions it can't do without, in these words. */
  ask?: string;
  /** Where the instructions box opens from. */
  align?: "left" | "right";
  disabled?: boolean;
  className?: string;
}

/**
 * The Designer's wand beside a field: optional instructions, then the AI writes it
 * (lib/cards/designer.ts). What it replaced can be taken back with Undo for a little while.
 */
export function Assist({ label, color = "var(--primary)", run, ask, align = "right", disabled, className }: AssistProps) {
  const [open, setOpen] = useState(false);
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [undo, setUndo] = useState<(() => void) | null>(null);
  const ref = useRef<HTMLDivElement>(null);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const close = useCallback(() => {
    if (!busy) setOpen(false);
  }, [busy]);
  useDismiss(ref, open, close);

  // Undo stays a while, then goes: by then the field is the author's again.
  useEffect(() => {
    if (!undo) return;
    const t = window.setTimeout(() => setUndo(null), 12000);
    return () => window.clearTimeout(t);
  }, [undo]);

  const go = async () => {
    if (busy || (ask && !note.trim())) return;
    setBusy(true);
    setFailed(false);
    log("info", `[player] ${label.toLowerCase()} with the AI${note.trim() ? `, asking "${note.trim()}"` : ""}`);
    try {
      // The backend already tries each Designer call three times.
      const back = await run(note.trim());
      if (!alive.current) return;
      setOpen(false);
      setNote("");
      setUndo(() => (typeof back === "function" ? back : null));
    } catch (e) {
      log("warn", `[designer] ${label.toLowerCase()} failed: ${String(e)}`);
      if (alive.current) setFailed(true);
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  return (
    <div ref={ref} className={cn("assist", className)} style={{ "--c": color } as CSSProperties}>
      {undo && !busy && (
        <button
          type="button"
          className="assist-btn"
          aria-label="Undo"
          onClick={() => {
            undo();
            setUndo(null);
          }}
        >
          <Undo2 strokeWidth={2.2} />
        </button>
      )}
      <button
        type="button"
        className={cn("assist-btn", busy && "is-busy")}
        aria-label={label}
        aria-expanded={open}
        data-open={open}
        disabled={disabled}
        onClick={() => setOpen((o) => !o)}
      >
        <WandSparkles strokeWidth={2.1} />
      </button>
      {open && (
        <div className={cn("assist-pop", align === "left" ? "is-left" : "is-right")}>
          <input
            className="chat-rw-input"
            type="text"
            autoFocus
            placeholder={failed ? "Couldn't Write That, Try Again" : (ask ?? "Add Instructions (Optional)")}
            aria-label="Instructions"
            value={note}
            disabled={busy}
            onChange={(e) => setNote(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                void go();
              } else if (e.key === "Escape") {
                e.preventDefault();
                close();
              }
            }}
          />
          <button type="button" className="chat-rw-go" aria-label={label} disabled={busy} onClick={() => void go()}>
            <WandSparkles strokeWidth={2.1} />
          </button>
        </div>
      )}
    </div>
  );
}
