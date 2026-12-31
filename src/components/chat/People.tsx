import { BookOpen, X } from "lucide-react";
import { createContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { messageText, type ChatMessage } from "@/lib/story/chats";
import { log } from "@/lib/app/log";
import { namesIn, namesOf, type Called, type Names } from "@/lib/story/names";
import { peopleKnown, personKnown, type Acquaintance } from "@/lib/story/narrator";
import { lineAt } from "@/lib/story/search";
import { tintOf } from "@/lib/story/speakers";
import { showMessage } from "@/lib/utils";

/** The names the story's words make clickable. */
export const NamesContext = createContext<Names | null>(null);

/** Who the player character knows by name, asked again each time the world has moved (`stamp`).
 *  The same people keep the same value, so the messages are only read again when someone's new. */
export function useNames(chatId: string, on: boolean, stamp: unknown, messages: ChatMessage[]): Names | null {
  const [called, setCalled] = useState<{ key: string; list: Called[] }>({ key: "[]", list: [] });
  useEffect(() => {
    if (!on) return;
    let live = true;
    peopleKnown(chatId)
      .then((list) => {
        const key = JSON.stringify(list);
        if (live) setCalled((c) => (c.key === key ? c : { key, list }));
      })
      .catch((e) => log("warn", `[screen] couldn't ask who is known: ${String(e)}`));
    return () => {
      live = false;
    };
  }, [chatId, on, stamp]);
  const texts = useRef(messages);
  texts.current = messages;
  return useMemo(() => (on ? namesOf(called.list, texts.current.map(messageText)) : null), [on, called]);
}

export interface Picked {
  who: number;
  /** The name as it was clicked, and where. */
  name: string;
  at: DOMRect;
}

const WIDTH = 340;
const SHOWN = 4;

/** What the player character knows about someone, beside their name in the story. */
export function PersonCard({ chatId, picked, names, messages, image, onChronicle, onClose }: {
  chatId: string; picked: Picked; names: Names; messages: ChatMessage[]; image: (name: string) => string | null; onChronicle: (who: number) => void; onClose: () => void;
}) {
  const { who, at } = picked;
  const [known, setKnown] = useState<Acquaintance | null>(null);
  const [failed, setFailed] = useState(false);
  const box = useRef<HTMLElement>(null);
  useEffect(() => {
    let live = true;
    personKnown(chatId, who).then((k) => live && setKnown(k), () => live && setFailed(true));
    return () => {
      live = false;
    };
  }, [chatId, who]);

  // Everything the story has said of them is there to read: the name in full once it has been
  // written in full, and the first words about them.
  const { name, first } = useMemo(() => {
    let name = picked.name;
    let first: { id: string; line: string } | null = null;
    for (const m of messages) {
      const text = messageText(m);
      for (const h of namesIn(text, names)) {
        if (h.who !== who) continue;
        const said = text.slice(h.start, h.end);
        if (said.length > name.length) name = said;
        if (!first && m.role === "narrator") first = { id: m.id, line: lineAt(text, h.start, said.length, 70, 210) };
      }
    }
    return { name, first };
  }, [messages, names, who, picked.name]);

  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    const away = (e: Event) => {
      if (!box.current?.contains(e.target as Node)) close.current();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      close.current();
    };
    window.addEventListener("mousedown", away);
    window.addEventListener("scroll", away, true);
    window.addEventListener("resize", away);
    window.addEventListener("keydown", key, true);
    return () => {
      window.removeEventListener("mousedown", away);
      window.removeEventListener("scroll", away, true);
      window.removeEventListener("resize", away);
      window.removeEventListener("keydown", key, true);
    };
  }, []);

  /* Under the name, or over it when there's more room there. */
  const [style, setStyle] = useState<CSSProperties>({ visibility: "hidden" });
  useLayoutEffect(() => {
    const below = window.innerHeight - at.bottom;
    const over = below < 320 && at.top > below;
    setStyle({
      left: Math.max(16, Math.min(window.innerWidth - WIDTH - 16, at.left + at.width / 2 - WIDTH / 2)),
      ...(over ? { bottom: below + (at.bottom - at.top) + 10 } : { top: at.bottom + 10 }),
      maxHeight: Math.min(460, (over ? at.top : below) - 26),
    });
  }, [at]);

  const go = (id: string) => {
    onClose();
    showMessage(id);
  };
  const line = (id: string, key: string | number, text: string, when?: string) => (
    <button key={key} type="button" className="chat-who-line" disabled={!document.getElementById(`turn-${id}`)} onClick={() => go(id)}>
      {when && <small>{when}</small>}
      {text}
    </button>
  );
  const picture = image(name);
  const seen = known?.seen;
  const status = known && (known.now ?? (seen && `Last seen ${seen.at}${seen.place ? `, ${seen.place}` : ""}`));
  return (
    <aside ref={box} className="chat-who" role="dialog" aria-label={name} style={{ width: WIDTH, ...style }}>
      <header>
        <span className="chat-who-face" style={{ "--tint": tintOf(name) } as CSSProperties} aria-hidden>
          {picture ? <img src={picture} alt="" draggable={false} /> : name[0]?.toUpperCase()}
        </span>
        <div>
          <strong>{name}</strong>
          <small role="status">{failed ? "Couldn't be read just now" : status}</small>
        </div>
        <button type="button" className="chat-db" aria-label="Close" onClick={onClose}>
          <X strokeWidth={2.4} />
        </button>
      </header>
      <div className="chat-who-body">
        {!!known?.threads.length && (
          <>
            <h3>Still open</h3>
            {known.threads.slice(0, SHOWN).map((t, i) => (
              <p key={i}>
                {t.text}
                {t.due && <small>{t.due}</small>}
              </p>
            ))}
          </>
        )}
        {!!known?.happened.length && (
          <>
            <h3>What happened</h3>
            {known.happened.slice(0, SHOWN).map((h, i) => line(h.turn, i, h.text, h.at))}
          </>
        )}
        {first && (
          <>
            <h3>First in the story</h3>
            {line(first.id, "first", first.line, known?.met?.at)}
          </>
        )}
      </div>
      <button type="button" className="chat-who-more" onClick={() => onChronicle(who)}>
        <BookOpen strokeWidth={2.2} aria-hidden />
        Chronicle
      </button>
    </aside>
  );
}
