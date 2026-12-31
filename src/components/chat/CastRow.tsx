import type { LucideIcon } from "lucide-react";
import type { CSSProperties } from "react";
import { sameName, tintOf } from "@/lib/story/speakers";
import { cn } from "@/lib/utils";

export interface CastPerson {
  /** What a cue holds for them: their name, or NARRATION_CUE for the story's own world. */
  name: string;
  image: string | null;
  /** The World or Scenario itself: shown first, by its own name, image or kind icon. */
  narrator?: { label: string; icon: LucideIcon; color: string };
}

/** A portrait's picture: an image, the kind icon of the story's world, or a first letter. */
function Face({ p, name, size }: { p?: CastPerson; name: string; size: number }) {
  if (p?.image) return <img src={p.image} alt="" draggable={false} />;
  if (p?.narrator) return <p.narrator.icon style={{ width: size, height: size }} strokeWidth={2} />;
  return <>{(name.trim()[0] ?? "?").toUpperCase()}</>;
}

/** What a portrait is called on screen. */
const labelOf = (p: CastPerson) => p.narrator?.label ?? p.name;

/** The tint behind a portrait: the world's own color, or one by name. */
const styleOf = (p: CastPerson | undefined, name: string): CSSProperties =>
  (p?.narrator ? { "--tint": p.narrator.color, "--c": p.narrator.color } : { "--tint": tintOf(name) }) as unknown as CSSProperties;

/**
 * The story's people as small portraits right of the message box, across from the tools on its
 * left. Folded into a stack until the cursor comes, then risen into a column, first at the
 * bottom, each name beside its face.
 * Picking some sets who answers the next turn, in the order picked: the first answers the
 * player, each after answers the one before. Sent with words, they answer those; with none,
 * the player passes them the moment. Picked again, a portrait drops out of the order. Only who
 * is here shows: the card's characters and anyone else who matters in the room (ChatScreen). On
 * a World or Scenario the world itself comes first: picked, the narrator writes the world's own
 * part in that place in the order (what happens next, with no one in particular speaking).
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
    <div className="chat-cast" style={{ "--n": people.length } as CSSProperties} role="group" aria-label="Who Answers">
      <div className="chat-cast-stack">
        {people.map((p, i) => {
          const at = picked.findIndex((n) => sameName(n, p.name));
          return (
            <button
              key={p.name}
              type="button"
              className={cn("chat-cast-face", at >= 0 && "is-picked", p.narrator && "is-narrator")}
              style={{ ...styleOf(p, p.name), "--i": i } as CSSProperties}
              aria-label={p.narrator ? `Scene reply from ${labelOf(p)}` : labelOf(p)}
              title={p.narrator ? `Let ${labelOf(p)} respond` : undefined}
              aria-pressed={at >= 0}
              disabled={disabled}
              // Keeps the caret in the message box.
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => onToggle(p.name)}
            >
              <span className="chat-cast-pic" aria-hidden>
                <Face p={p} name={p.name} size={19} />
              </span>
              <span className="chat-cast-name" aria-hidden>
                {labelOf(p)}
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
    </div>
  );
}

/** Who a cued turn went to, small, under the player's words or on its own when they had none. */
export function CueLine({ cue, people, className }: { cue: string[]; people: CastPerson[]; className?: string }) {
  return (
    <div className={cn("chat-cue", className)} aria-label={`Answered by ${cue.map((n) => { const p = people.find((x) => x.name === n || sameName(x.name, n)); return p ? labelOf(p) : n; }).join(", then ")}`}>
      {cue.map((name, i) => {
        const p = people.find((x) => x.name === name || sameName(x.name, name));
        return (
          <span key={`${i}:${name}`} className="chat-cue-who">
            {i > 0 && <span className="chat-cue-then" aria-hidden />}
            <span className={cn("chat-cue-pic", p?.narrator && "is-narrator")} style={styleOf(p, name)} aria-hidden>
              <Face p={p} name={name} size={12} />
            </span>
            <span className="chat-cue-name">{(p && labelOf(p).trim()) || name}</span>
          </span>
        );
      })}
    </div>
  );
}
