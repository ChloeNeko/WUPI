import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { KIND_BY_ID, type Card } from "@/lib/cards/cards";
import { useDismiss } from "@/lib/hooks";
import { unsaved, type Unsaved } from "@/lib/app/unsaved";

/** How long its name shows the first time, so it's clear what the little picture is. */
const HELLO_MS = 2600;
let greeted = false;

/**
 * The way back into the story just left for another page: its card's picture in the bottom left
 * corner, across from the cat, on every page. Its name slides out on hover, and by itself the first time WUPI shows it. The story
 * opens as it was, words not sent yet included (lib/story/storyPlace). From an editor with changes not
 * saved yet, it asks about them first.
 */
export function StoryReturn({ card, onReturn }: { card: Card; onReturn: () => void }) {
  const kind = KIND_BY_ID[card.kind];
  const label = `Back to ${card.name.trim() || "Your Story"}`;
  const [hello, setHello] = useState(!greeted);
  const [ask, setAsk] = useState<Unsaved | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const close = useCallback(() => setAsk(null), []);
  useDismiss(root, !!ask, close);

  useEffect(() => {
    if (!hello) return;
    const t = window.setTimeout(() => {
      greeted = true;
      setHello(false);
    }, HELLO_MS);
    return () => window.clearTimeout(t);
  }, [hello]);

  const back = () => {
    const changes = ask ? null : unsaved();
    if (ask) setAsk(null);
    else if (changes) setAsk(changes);
    else onReturn();
  };

  return (
    <div ref={root} data-open={hello || !!ask} className="story-return" style={{ "--c": kind.color } as CSSProperties}>
      <button type="button" aria-label={label} className="story-return-go" onClick={back}>
        <span className="story-return-face">
          {card.image ? <img src={card.image} alt="" draggable={false} /> : <kind.icon className="size-[22px]" strokeWidth={1.9} aria-hidden />}
        </span>
        <span className="story-return-name" aria-hidden>
          <span>{ask ? "Unsaved Changes" : label}</span>
        </span>
      </button>
      {ask && (
        <span className="story-return-ask">
          <button
            type="button"
            className="is-save"
            disabled={!ask.canSave}
            onClick={() => {
              if (ask.save()) setAsk(null);
              else onReturn();
            }}
          >
            Save
          </button>
          <button type="button" onClick={onReturn}>
            Discard
          </button>
        </span>
      )}
    </div>
  );
}
