import { ChevronLeft, ChevronRight, ChevronUp, Pencil, RefreshCw, Save, Trash2, WandSparkles, X, type LucideIcon } from "lucide-react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
} from "react";
import { SendIcon } from "@/components/chat/SendIcon";
import { KIND_BY_ID, type Card } from "@/lib/cards";
import { messageText, useChats, withText, type Chat, type ChatMessage } from "@/lib/chats";
import { smartQuotes, snapToWords, toParagraphs, type Mark } from "@/lib/chatText";
import { narrate, rewritePassage, suggestChoices, type NarratorContext } from "@/lib/narrator";
import { usePrefs } from "@/lib/prefs";
import { cn } from "@/lib/utils";

export interface ChatPlayer {
  name: string;
  description: string;
  image: string | null;
}

interface ChatScreenProps {
  initial: Chat;
  card: Card;
  player: ChatPlayer;
}

type Choices = { key: string | null; status: "none" | "loading" | "ready"; list: string[] };
type Selection = { id: string; start: number; end: number; x: number; y: number; note: string; busy: boolean; placed: boolean };
type Pending = { id: string; fresh: boolean } | null;

const POP_HALF = 176;

function lastIndexWhere<T>(list: T[], test: (x: T) => boolean) {
  for (let i = list.length - 1; i >= 0; i--) if (test(list[i])) return i;
  return -1;
}

function Portrait({ image, icon: Icon, className }: { image: string | null; icon: LucideIcon; className: string }) {
  return (
    <div className={cn("chat-av", className)} aria-hidden>
      {image ? <img src={image} alt="" draggable={false} /> : <Icon strokeWidth={2} />}
    </div>
  );
}

function Dots() {
  return (
    <div className="chat-dots" aria-hidden>
      <span />
      <span />
      <span />
    </div>
  );
}

function Paragraphs({ text, speech, marks }: { text: string; speech: string; marks?: Mark[] }) {
  return (
    <>
      {toParagraphs(text, marks).map((segs, i) => (
        <p key={i}>
          {segs.map((s) => (
            <span key={s.offset} data-o={s.offset} className={cn(s.speech && speech, s.marks)}>
              {s.text}
            </span>
          ))}
        </p>
      ))}
    </>
  );
}

function ToolButton({ label, onClick, className, children }: { label: string; onClick: () => void; className?: string; children: ReactNode }) {
  return (
    <button type="button" aria-label={label} className={cn("chat-ib", className)} onClick={onClick}>
      {children}
    </button>
  );
}

/** The play screen: the story so far, the choices drawer and the message box. */
export function ChatScreen({ initial, card, player }: ChatScreenProps) {
  const { prefs, setPrefs } = usePrefs();
  const { saveChat } = useChats();
  const kind = KIND_BY_ID[card.kind];
  const narratorName = card.name.trim() || "Untitled";

  const [chat, setChat] = useState<Chat>(initial);
  const [pending, setPending] = useState<Pending>(null);
  const [thinking, setThinking] = useState(false);
  const [stream, setStream] = useState<{ id: string; text: string } | null>(null);
  const [choices, setChoices] = useState<Choices>({ key: null, status: "none", list: [] });
  const [picked, setPicked] = useState(-1);
  const [draft, setDraft] = useState("");
  const [editing, setEditing] = useState<{ id: string; draft: string } | null>(null);
  const [sel, setSel] = useState<Selection | null>(null);
  const [fresh, setFresh] = useState<{ id: string; start: number; end: number } | null>(null);
  const [trashAsk, setTrashAsk] = useState<number | null>(null);
  const [armed, setArmed] = useState<string | null>(null);

  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const stick = useRef(true);
  const abortRef = useRef<AbortController | null>(null);
  const mimicRef = useRef<number | null>(null);
  const followRef = useRef(0);
  const baseline = useRef(initial);
  const latest = useRef(chat);
  latest.current = chat;

  const drawerOpen = prefs.choicesOpen;
  const story = prefs.chatStyle !== "bubbles";
  const busy = thinking || stream !== null;
  const messages = chat.messages;
  const last = messages[messages.length - 1];
  const lastNarrator = lastIndexWhere(messages, (m) => m.role === "narrator");

  /* Saving: quietly after changes settle, and once more when leaving. */
  useEffect(() => {
    if (busy || chat === baseline.current) return;
    const t = window.setTimeout(() => {
      saveChat(chat);
      baseline.current = chat;
    }, 300);
    return () => window.clearTimeout(t);
  }, [chat, busy, saveChat]);

  useEffect(
    () => () => {
      abortRef.current?.abort();
      if (mimicRef.current !== null) window.clearTimeout(mimicRef.current);
      cancelAnimationFrame(followRef.current);
      if (latest.current !== baseline.current) saveChat(latest.current);
    },
    [saveChat],
  );

  const ctxFor = useCallback(
    (history: ChatMessage[]): NarratorContext => ({
      card,
      player: { name: player.name, description: player.description },
      history: history.map((m) => ({ role: m.role, text: messageText(m) })).filter((h) => h.text.trim()),
    }),
    [card, player.name, player.description],
  );

  /* Choices: made fresh for every narrator message, only while the drawer is open. */
  const lastKey = last && last.role === "narrator" ? `${last.id}:${last.current}:${messageText(last).length}` : null;
  useEffect(() => {
    if (!drawerOpen || busy || !lastKey || choices.key === lastKey) return;
    const ctrl = new AbortController();
    setChoices({ key: lastKey, status: "loading", list: [] });
    setPicked(-1);
    suggestChoices(ctxFor(latest.current.messages), ctrl.signal)
      .then((list) =>
        setChoices((c) => (c.key === lastKey ? { key: lastKey, status: list.length ? "ready" : "none", list: list.map(smartQuotes) } : c)),
      )
      .catch(() => {});
    return () => {
      ctrl.abort();
      setChoices((c) => (c.key === lastKey && c.status === "loading" ? { key: null, status: "none", list: [] } : c));
    };
    // choices.key is read, not tracked: new choices are only needed when the story changes.
  }, [drawerOpen, busy, lastKey, ctxFor]);

  /* Keep the newest message in view. */
  useLayoutEffect(() => {
    if (!stick.current || editing || sel) return;
    const el = listRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  });
  const follow = (ms: number) => {
    const end = performance.now() + ms;
    const tick = () => {
      const el = listRef.current;
      if (stick.current && el) el.scrollTop = el.scrollHeight;
      if (performance.now() < end) followRef.current = requestAnimationFrame(tick);
    };
    cancelAnimationFrame(followRef.current);
    followRef.current = requestAnimationFrame(tick);
  };

  /* Place the rewrite popup over the first line of the highlight. */
  useLayoutEffect(() => {
    if (!sel || sel.placed || !wrapRef.current) return;
    const span = wrapRef.current.querySelector(".chat-sel");
    if (!span) return;
    const w = wrapRef.current.getBoundingClientRect();
    const r = span.getClientRects()[0] ?? span.getBoundingClientRect();
    const x = Math.max(POP_HALF, Math.min(Math.max(POP_HALF, w.width - POP_HALF), r.left - w.left + r.width / 2));
    setSel({ ...sel, x, y: r.top - w.top, placed: true });
  }, [sel]);

  /* Esc closes the delete warning. */
  useEffect(() => {
    if (trashAsk === null) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setTrashAsk(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [trashAsk]);

  const clearTransient = () => {
    setSel(null);
    setFresh(null);
    setEditing(null);
    setArmed(null);
  };

  /* Typing a picked choice into the box, like the player would. */
  const stopMimic = () => {
    if (mimicRef.current !== null) {
      window.clearTimeout(mimicRef.current);
      mimicRef.current = null;
    }
  };
  const mimic = (full: string) => {
    stopMimic();
    setDraft("");
    let i = 0;
    const step = () => {
      i += 1;
      setDraft(full.slice(0, i));
      const el = inputRef.current;
      if (el) el.scrollTop = el.scrollHeight;
      if (i >= full.length) {
        mimicRef.current = null;
        if (el) {
          el.focus();
          el.setSelectionRange(full.length, full.length);
        }
        return;
      }
      const ch = full[i - 1];
      let d = 9 + Math.random() * 20;
      if (".!?".includes(ch)) d += 200;
      else if (",;:".includes(ch)) d += 100;
      mimicRef.current = window.setTimeout(step, d);
    };
    mimicRef.current = window.setTimeout(step, 200);
  };

  /* The narrator writes into a new message, or into a new version of an existing one. */
  const runNarrator = async (history: ChatMessage[], target: { id: string; fresh: boolean }) => {
    const ctrl = new AbortController();
    abortRef.current = ctrl;
    stick.current = true;
    setPending(target);
    setThinking(true);
    let text = "";
    let started = false;
    try {
      for await (const chunk of narrate(ctxFor(history), ctrl.signal)) {
        text += chunk;
        if (!started) {
          started = true;
          setThinking(false);
          if (target.fresh) {
            setChat((c) => ({ ...c, messages: [...c.messages, { id: target.id, role: "narrator", versions: [""], current: 0 }] }));
          }
        }
        setStream({ id: target.id, text });
      }
    } catch {
      /* stopped early */
    }
    if (ctrl.signal.aborted) return;
    const final = smartQuotes(text.trim());
    setThinking(false);
    setStream(null);
    setPending(null);
    setChat((c) => {
      const i = c.messages.findIndex((m) => m.id === target.id);
      if (i < 0) return c;
      const m = c.messages[i];
      const list = c.messages.slice();
      if (!final) {
        if (target.fresh) return { ...c, messages: c.messages.filter((x) => x.id !== target.id) };
        const versions = m.versions.filter((_, j) => j !== m.current);
        list[i] = { ...m, versions, current: Math.max(0, versions.length - 1) };
      } else {
        list[i] = withText(m, final);
      }
      return { ...c, messages: list };
    });
  };

  const send = () => {
    if (busy) return;
    const text = smartQuotes(draft.trim());
    let history = messages;
    if (text) {
      history = [...messages, { id: crypto.randomUUID(), role: "player", versions: [text], current: 0 }];
      setChat((c) => ({ ...c, messages: history }));
      setDraft("");
    } else if (!last || last.role !== "player") {
      return;
    }
    stopMimic();
    setPicked(-1);
    clearTransient();
    void runNarrator(history, { id: crypto.randomUUID(), fresh: true });
  };

  const reroll = () => {
    if (busy || !last || last.role !== "narrator" || last.intro) return;
    const history = messages.slice(0, -1);
    setChat((c) => ({
      ...c,
      messages: c.messages.map((m) => (m.id === last.id ? { ...m, versions: [...m.versions, ""], current: m.versions.length } : m)),
    }));
    stopMimic();
    setPicked(-1);
    clearTransient();
    void runNarrator(history, { id: last.id, fresh: false });
  };

  const setVersion = (id: string, j: number) => {
    if (busy) return;
    setChat((c) => ({ ...c, messages: c.messages.map((m) => (m.id === id ? { ...m, current: j } : m)) }));
    clearTransient();
  };
  const stepVersion = (m: ChatMessage, d: number) => setVersion(m.id, (m.current + d + m.versions.length) % m.versions.length);

  const startEdit = (m: ChatMessage) => {
    if (busy) return;
    clearTransient();
    setEditing({ id: m.id, draft: messageText(m) });
  };
  const saveEdit = () => {
    if (!editing) return;
    const text = smartQuotes(editing.draft.trim());
    if (text) setChat((c) => ({ ...c, messages: c.messages.map((m) => (m.id === editing.id ? withText(m, text) : m)) }));
    setEditing(null);
  };
  const onEditKey = (e: ReactKeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      setEditing(null);
    } else if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      saveEdit();
    }
  };

  /* Deleting the newest message takes a second click. Anything older asks first, then takes everything below too. */
  const cutFrom = (i: number) => {
    stopMimic();
    setChat((c) => ({ ...c, messages: c.messages.slice(0, i) }));
    setTrashAsk(null);
    setPicked(-1);
    clearTransient();
  };
  const trash = (i: number, id: string) => {
    if (busy) return;
    if (i === messages.length - 1) {
      if (armed === id) return cutFrom(i);
      setArmed(id);
      window.setTimeout(() => setArmed((a) => (a === id ? null : a)), 2600);
      return;
    }
    clearTransient();
    setTrashAsk(i);
  };

  /* Highlight to rewrite, on the narrator's newest message. */
  const onSelect = (e: ReactMouseEvent<HTMLDivElement>, m: ChatMessage) => {
    const box = e.currentTarget;
    const s = window.getSelection();
    if (!s || s.rangeCount === 0 || s.isCollapsed) {
      if (sel && !sel.busy) setSel(null);
      return;
    }
    const r = s.getRangeAt(0);
    let a: number | null = null;
    let b = 0;
    for (const sp of Array.from(box.querySelectorAll<HTMLElement>("[data-o]"))) {
      if (!r.intersectsNode(sp)) continue;
      const o = Number(sp.dataset.o);
      const startHere = sp.contains(r.startContainer) && r.startContainer.nodeType === Node.TEXT_NODE ? o + r.startOffset : o;
      const endHere = sp.contains(r.endContainer) && r.endContainer.nodeType === Node.TEXT_NODE ? o + r.endOffset : o + (sp.textContent?.length ?? 0);
      if (a === null) a = startHere;
      b = endHere;
    }
    if (a === null || b <= a) return setSel(null);
    const [start, end] = snapToWords(messageText(m), a, b);
    if (end <= start) return setSel(null);
    s.removeAllRanges();
    setFresh(null);
    setSel({ id: m.id, start, end, x: 0, y: 0, note: "", busy: false, placed: false });
  };
  const onThreadDown = (e: ReactMouseEvent) => {
    if (!sel || sel.busy) return;
    const t = e.target as HTMLElement;
    if (t.closest(".chat-rw") || t.closest(".chat-selectable")) return;
    setSel(null);
  };
  const rewrite = async () => {
    if (!sel || sel.busy) return;
    const s = sel;
    const idx = messages.findIndex((x) => x.id === s.id);
    if (idx < 0) return setSel(null);
    setSel({ ...s, busy: true });
    const full = messageText(messages[idx]);
    const selected = full.slice(s.start, s.end);
    let rep = selected;
    try {
      rep = smartQuotes(
        (await rewritePassage(ctxFor(messages.slice(0, idx)), { before: full.slice(0, s.start), selected, after: full.slice(s.end) }, s.note.trim())) || selected,
      );
    } catch {
      /* keep the original */
    }
    const out = full.slice(0, s.start) + rep + full.slice(s.end);
    setChat((c) => ({ ...c, messages: c.messages.map((x) => (x.id === s.id ? withText(x, out) : x)) }));
    setSel(null);
    const mark = { id: s.id, start: s.start, end: s.start + rep.length };
    setFresh(mark);
    window.setTimeout(() => setFresh((f) => (f === mark ? null : f)), 2500);
  };

  /* Choices drawer */
  const toggleDrawer = () => {
    if (drawerOpen) {
      stopMimic();
      setPicked(-1);
    }
    setPrefs({ choicesOpen: !drawerOpen });
    follow(600);
  };
  const pick = (i: number) => {
    if (busy || choices.status !== "ready") return;
    setPicked(i);
    mimic(choices.list[i]);
  };

  const lastIsNarrator = last?.role === "narrator";
  const showShimmer = busy || choices.status === "loading";
  const showChoices = !showShimmer && lastIsNarrator && choices.status === "ready" && choices.key === lastKey;
  const canSend = !busy && (draft.trim().length > 0 || last?.role === "player");
  const mode = story ? "is-story" : "is-bubbles";

  const tools = (m: ChatMessage, i: number) => {
    if (editing?.id === m.id) {
      return (
        <>
          <ToolButton label="Save" className="is-save" onClick={saveEdit}>
            <Save />
          </ToolButton>
          <ToolButton label="Cancel" onClick={() => setEditing(null)}>
            <X strokeWidth={2.4} />
          </ToolButton>
        </>
      );
    }
    if (busy) return null;
    return (
      <>
        {m.role === "narrator" && i === messages.length - 1 && !m.intro && (
          <ToolButton label="Reroll" onClick={reroll}>
            <RefreshCw />
          </ToolButton>
        )}
        <ToolButton label="Edit" onClick={() => startEdit(m)}>
          <Pencil />
        </ToolButton>
        {!m.intro && (
          <ToolButton label="Delete" className={cn("chat-trash", armed === m.id && "is-armed")} onClick={() => trash(i, m.id)}>
            <Trash2 />
          </ToolButton>
        )}
      </>
    );
  };

  const editBox = (extra?: string) =>
    editing && (
      <textarea
        className={cn("chat-edit", extra)}
        aria-label="Edit Message"
        autoFocus
        value={editing.draft}
        onFocus={(e) => e.currentTarget.setSelectionRange(e.currentTarget.value.length, e.currentTarget.value.length)}
        onChange={(e) => setEditing({ ...editing, draft: e.target.value })}
        onKeyDown={onEditKey}
      />
    );

  const renderNarrator = (m: ChatMessage, i: number) => {
    const isEditing = editing?.id === m.id;
    const newest = i === lastNarrator;
    const selectable = newest && !busy && !editing;
    const waiting = thinking && pending?.id === m.id && !pending.fresh;
    const text = stream?.id === m.id ? stream.text : messageText(m);
    const marks: Mark[] = [];
    if (sel?.id === m.id) marks.push({ start: sel.start, end: sel.end, className: sel.busy ? "chat-sel is-busy" : "chat-sel" });
    if (fresh?.id === m.id) marks.push({ start: fresh.start, end: fresh.end, className: "chat-fresh" });

    return (
      <article
        key={m.id}
        className={cn("chat-msg chat-ai", mode, trashAsk !== null && i >= trashAsk && "is-doomed", isEditing && "is-editing")}
      >
        <Portrait image={card.image} icon={kind.icon} className="is-narrator" />
        <div className="chat-body">
          <div className="chat-head">
            <div className="chat-name">{narratorName}</div>
            <div className="chat-tools">{tools(m, i)}</div>
          </div>
          {waiting ? (
            <Dots />
          ) : isEditing ? (
            editBox()
          ) : (
            <div className="chat-textwrap" ref={newest ? wrapRef : undefined}>
              <div className={cn("chat-text", selectable && "chat-selectable")} onMouseUp={selectable ? (e) => onSelect(e, m) : undefined}>
                <Paragraphs text={text} speech="chat-speech" marks={marks} />
              </div>
              {sel?.id === m.id && sel.placed && (
                <div className="chat-rw" style={{ left: Math.round(sel.x), top: Math.round(sel.y) }}>
                  <input
                    className="chat-rw-input"
                    type="text"
                    autoFocus
                    placeholder="Add Instructions (Optional)"
                    aria-label="Rewrite Instructions"
                    value={sel.note}
                    disabled={sel.busy}
                    onChange={(e) => setSel({ ...sel, note: e.target.value })}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        void rewrite();
                      } else if (e.key === "Escape") {
                        e.preventDefault();
                        setSel(null);
                      }
                    }}
                  />
                  <button type="button" className="chat-rw-go" aria-label="Rewrite" disabled={sel.busy} onClick={() => void rewrite()}>
                    <WandSparkles strokeWidth={2.1} />
                  </button>
                </div>
              )}
            </div>
          )}
          {m.versions.length > 1 && !isEditing && (
            <div className="chat-cycle">
              <button type="button" className="chat-cy" aria-label="Previous Version" disabled={busy} onClick={() => stepVersion(m, -1)}>
                <ChevronLeft strokeWidth={2.6} />
              </button>
              {m.versions.map((_, j) => (
                <button
                  key={j}
                  type="button"
                  className={cn("chat-dot", j === m.current && "is-on")}
                  aria-label={`Version ${j + 1}`}
                  aria-current={j === m.current}
                  disabled={busy}
                  onClick={() => setVersion(m.id, j)}
                />
              ))}
              <button type="button" className="chat-cy" aria-label="Next Version" disabled={busy} onClick={() => stepVersion(m, 1)}>
                <ChevronRight strokeWidth={2.6} />
              </button>
            </div>
          )}
        </div>
      </article>
    );
  };

  const renderPlayer = (m: ChatMessage, i: number) => {
    const isEditing = editing?.id === m.id;
    return (
      <article
        key={m.id}
        className={cn("chat-msg chat-player", mode, trashAsk !== null && i >= trashAsk && "is-doomed", isEditing && "is-editing")}
      >
        <div className="chat-tools">{tools(m, i)}</div>
        {isEditing ? (
          editBox("is-player")
        ) : (
          <div className="chat-pb chat-text">
            <Paragraphs text={messageText(m)} speech="chat-speech-p" />
          </div>
        )}
        <div className="chat-pav" aria-hidden>
          {player.image ? <img src={player.image} alt="" draggable={false} /> : (player.name.trim()[0] ?? "?").toUpperCase()}
        </div>
      </article>
    );
  };

  return (
    <div className="chat-root" style={{ "--c": kind.color } as CSSProperties}>
      <div
        ref={listRef}
        className="chat-scroll"
        onMouseDown={onThreadDown}
        onScroll={(e) => {
          const el = e.currentTarget;
          stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 90;
        }}
      >
        <div className="chat-thread">
          {messages.map((m, i) => (m.role === "narrator" ? renderNarrator(m, i) : renderPlayer(m, i)))}
          {thinking && pending?.fresh && (
            <article className={cn("chat-msg chat-ai", mode)} aria-label={`${narratorName} Is Writing`}>
              <Portrait image={card.image} icon={kind.icon} className="is-narrator" />
              <div className="chat-body">
                <div className="chat-head">
                  <div className="chat-name">{narratorName}</div>
                </div>
                <Dots />
              </div>
            </article>
          )}
        </div>
      </div>

      <div className="chat-dock">
        <div className={cn("chat-unit", drawerOpen && "is-open")}>
          <button type="button" className="chat-tab" aria-label="Choices" aria-expanded={drawerOpen} onClick={toggleDrawer}>
            <ChevronUp strokeWidth={2.8} />
          </button>

          <div className="chat-drawer">
            <div className="chat-clip">
              <div className="chat-inner">
                {drawerOpen && showShimmer && [0, 1, 2].map((k) => <div key={k} className="chat-shim" aria-hidden />)}
                {drawerOpen &&
                  showChoices &&
                  choices.list.map((c, i) => (
                    <button
                      key={`${choices.key}-${i}`}
                      type="button"
                      className={cn("chat-opt", `opt-${i % 3}`, picked === i && "is-picked", picked >= 0 && picked !== i && "is-dim")}
                      onClick={() => pick(i)}
                    >
                      <span className="chat-gem" aria-hidden />
                      <span>
                        <Paragraphs text={c} speech="chat-speech-o" />
                      </span>
                    </button>
                  ))}
              </div>
            </div>
          </div>

          <div className="chat-row">
            <textarea
              ref={inputRef}
              className="chat-input"
              rows={1}
              aria-label="Message"
              placeholder="Type a Message..."
              value={draft}
              onChange={(e) => {
                stopMimic();
                setDraft(e.target.value);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  send();
                }
              }}
            />
            <button type="button" className="chat-send" aria-label="Send" disabled={!canSend} onClick={send}>
              <SendIcon />
            </button>
          </div>
        </div>
      </div>

      {trashAsk !== null && (
        <div className="chat-modal" onMouseDown={() => setTrashAsk(null)}>
          <div
            className="chat-dialog"
            role="dialog"
            aria-modal="true"
            aria-label="Delete Messages"
            onMouseDown={(e) => e.stopPropagation()}
          >
            <Trash2 className="chat-dialog-icon" strokeWidth={2} aria-hidden />
            <div className="chat-dialog-title">Delete This and Everything Below?</div>
            <div className="chat-dialog-row">
              <button type="button" className="chat-db" aria-label="Cancel" autoFocus onClick={() => setTrashAsk(null)}>
                <X strokeWidth={2.4} />
              </button>
              <button type="button" className="chat-db is-danger" aria-label="Delete" onClick={() => cutFrom(trashAsk)}>
                <Trash2 />
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
