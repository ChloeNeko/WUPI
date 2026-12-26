import { Hourglass, Pin, X } from "lucide-react";
import { useRef, useState } from "react";
import { SendIcon } from "@/components/chat/SendIcon";
import { composing } from "@/lib/utils";

export interface NudgeProps {
  /** Nudges waiting for the player's next message. */
  pending: string[];
  /** Nudges kept until cleared. */
  kept: string[];
  onAdd: (text: string) => void;
  onDropPending: (i: number) => void;
  onDropKept: (i: number) => void;
}

/**
 * Writing a nudge, above the tools button (ToolsMenu): the player says what they want of the
 * story from outside it, in their own words. The engine works out what it's about (ai/nudge.rs),
 * so there's nothing to pick. Waiting and kept nudges show above the box.
 */
export function NudgePanel({ pending, kept, onAdd, onDropPending, onDropKept }: NudgeProps) {
  const [draft, setDraft] = useState("");
  const boxRef = useRef<HTMLTextAreaElement>(null);
  const count = pending.length + kept.length;

  const submit = () => {
    const text = draft.trim();
    if (!text) return;
    onAdd(text);
    setDraft("");
    boxRef.current?.focus();
  };

  return (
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
            }
          }}
        />
        <button type="button" className="chat-nudge-go" aria-label="Add Nudge" disabled={!draft.trim()} onClick={submit}>
          <SendIcon />
        </button>
      </div>
    </div>
  );
}
