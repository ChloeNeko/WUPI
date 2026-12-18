import { Hourglass, Pin, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { NudgeIcon } from "@/components/chat/NudgeIcon";
import { SendIcon } from "@/components/chat/SendIcon";
import { cn, composing } from "@/lib/utils";

interface NudgeProps {
  /** Nudges waiting for the player's next message. */
  pending: string[];
  /** Nudges kept until cleared. */
  kept: string[];
  disabled: boolean;
  onAdd: (text: string) => void;
  onDropPending: (i: number) => void;
  onDropKept: (i: number) => void;
}

/**
 * The nudge button beside the message box and its little panel: the player writes what they
 * want of the story from outside it, in their own words. The engine works out what it's about
 * (ai/nudge.rs), so there's nothing to pick. Waiting and kept nudges show above the box.
 */
export function Nudge({ pending, kept, disabled, onAdd, onDropPending, onDropKept }: NudgeProps) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState("");
  const rootRef = useRef<HTMLDivElement>(null);
  const boxRef = useRef<HTMLTextAreaElement>(null);
  const count = pending.length + kept.length;

  // Closes on a click anywhere else, and on Escape wherever the focus is.
  useEffect(() => {
    if (!open) return;
    const away = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      e.preventDefault();
      setOpen(false);
    };
    document.addEventListener("mousedown", away);
    window.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("mousedown", away);
      window.removeEventListener("keydown", key);
    };
  }, [open]);

  useEffect(() => {
    if (disabled) setOpen(false);
  }, [disabled]);

  const submit = () => {
    const text = draft.trim();
    if (!text) return;
    onAdd(text);
    setDraft("");
    boxRef.current?.focus();
  };

  return (
    <div className="chat-nudge" ref={rootRef}>
      {open && (
        <div className="chat-nudge-pop" role="dialog" aria-label="Nudge">
          {count > 0 && (
            <ul className="chat-nudge-list">
              {kept.map((t, i) => (
                <li key={`k${i}`} className="chat-nudge-chip is-kept">
                  <Pin className="chat-nudge-mark" strokeWidth={2.2} aria-label="Kept" />
                  <span className="chat-nudge-text">{t}</span>
                  <button type="button" className="chat-nudge-x" aria-label="Remove" onClick={() => onDropKept(i)}>
                    <X strokeWidth={2.4} />
                  </button>
                </li>
              ))}
              {pending.map((t, i) => (
                <li key={`p${i}`} className="chat-nudge-chip">
                  <Hourglass className="chat-nudge-mark" strokeWidth={2.2} aria-label="Next Message" />
                  <span className="chat-nudge-text">{t}</span>
                  <button type="button" className="chat-nudge-x" aria-label="Remove" onClick={() => onDropPending(i)}>
                    <X strokeWidth={2.4} />
                  </button>
                </li>
              ))}
            </ul>
          )}
          <div className="chat-nudge-row">
            <textarea
              ref={boxRef}
              className="chat-nudge-input"
              rows={1}
              autoFocus
              aria-label="Nudge"
              placeholder="Nudge the Story..."
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (composing(e)) return;
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  submit();
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  setOpen(false);
                }
              }}
            />
            <button type="button" className="chat-nudge-go" aria-label="Add Nudge" disabled={!draft.trim()} onClick={submit}>
              <SendIcon />
            </button>
          </div>
        </div>
      )}
      <button
        type="button"
        className={cn("chat-nudge-btn", open && "is-open", count > 0 && "is-set")}
        aria-label="Nudge"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen((o) => !o)}
      >
        <NudgeIcon />
        {count > 0 && <span className="chat-nudge-count">{count}</span>}
      </button>
    </div>
  );
}
