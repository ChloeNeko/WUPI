import type { CSSProperties } from "react";
import { sameName, tintOf } from "@/lib/speakers";
import { cn } from "@/lib/utils";

export interface CastPerson {
  name: string;
  image: string | null;
}

/**
 * The story's people as small portraits left of the message box, mirroring the nudge on its
 * right. Folded into a stack until the cursor comes, then fanned out with each name above.
 * Picking some sets who answers the next turn, in the order picked: the first answers the
 * player, each after answers the one before. Sent with words, they answer those; with none,
 * the player passes them the moment. Picked again, a portrait drops out of the order. Only who
 * is here shows: the card's characters and anyone else who matters in the room (ChatScreen).
 */
export function CastRow({
  people,
  picked,
  disabled,
  onToggle,
}: {
  people: CastPerson[];
  picked: string[];
  disabled: boolean;
  onToggle: (name: string) => void;
}) {
  if (people.length === 0) return <span aria-hidden />;
  return (
    <div className={cn("chat-cast", picked.length > 0 && "is-picking")} role="group" aria-label="Who Answers">
      {people.map((p) => {
        const at = picked.findIndex((n) => sameName(n, p.name));
        return (
          <button
            key={p.name}
            type="button"
            className={cn("chat-cast-face", at >= 0 && "is-picked")}
            style={{ "--tint": tintOf(p.name) } as CSSProperties}
            aria-label={p.name}
            aria-pressed={at >= 0}
            disabled={disabled}
            // Keeps the caret in the message box.
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => onToggle(p.name)}
          >
            <span className="chat-cast-pic" aria-hidden>
              {p.image ? <img src={p.image} alt="" draggable={false} /> : (p.name.trim()[0] ?? "?").toUpperCase()}
            </span>
            <span className="chat-cast-name" aria-hidden>
              {p.name}
            </span>
            {at >= 0 && (
              <span className="chat-cast-order" aria-hidden>
                {at + 1}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}

/** Who a cued turn went to, small, under the player's words or on its own when they had none. */
export function CueLine({ cue, people, className }: { cue: string[]; people: CastPerson[]; className?: string }) {
  return (
    <div className={cn("chat-cue", className)} aria-label={`Answered by ${cue.join(", then ")}`}>
      {cue.map((name, i) => {
        const p = people.find((x) => sameName(x.name, name));
        return (
          <span key={`${i}:${name}`} className="chat-cue-who">
            {i > 0 && <span className="chat-cue-then" aria-hidden />}
            <span className="chat-cue-pic" style={{ "--tint": tintOf(name) } as CSSProperties} aria-hidden>
              {p?.image ? <img src={p.image} alt="" draggable={false} /> : (name.trim()[0] ?? "?").toUpperCase()}
            </span>
            <span className="chat-cue-name">{p?.name.trim() || name}</span>
          </span>
        );
      })}
    </div>
  );
}
