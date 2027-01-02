import { ArrowUp, Check, ChevronDown, Eye, Square, SquarePen, Undo2, X } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { CatBubble } from "@/components/brand/CatBubble";
import { inApp, wupiStep, type AssistantMessage, type Now, type Turn } from "@/lib/assistant/assistant";
import { useChats } from "@/lib/story/chats";
import { useLibrary } from "@/lib/cards/library";
import type { PageId } from "@/lib/app/nav";
import { usePrefs } from "@/lib/app/prefs";
import { cn, composing } from "@/lib/utils";
import { ToolRunner, undoSteps, type ToolEnv } from "@/lib/assistant/wupiTools";
import type { CardsIntent } from "@/pages/CardsPage";

const PEEK_ZONE_X = 200;
const PEEK_ZONE_Y = 150;
/** Model steps per message. The last one can only reply. */
const MAX_STEPS = 8;

interface AssistantChatProps {
  page: PageId;
  /** The story on screen, if any. */
  playing: string | null;
  go: (page: PageId) => void;
  play: (chatId: string) => void;
  openCards: (intent: CardsIntent) => void;
}

/** A model turn that closes an answer cut short, so the conversation stays well formed. */
const STOPPED_TURN = JSON.stringify({ reply: "Okay, I stopped." });

/**
 * Floating cat bubble in the bottom right that opens WUPI, the assistant. WUPI can act in the
 * app through tools (cards, Codex, Player Cards, settings, moving around, stories and their
 * worlds), shows each thing it did under its answer, and anything it changed can be undone.
 */
export function AssistantChat({ page, playing, go, play, openCards }: AssistantChatProps) {
  const { prefs, setPrefs } = usePrefs();
  const library = useLibrary();
  const { chats, saveChat, deleteChat } = useChats();
  const hidden = prefs.assistantHidden;
  const [open, setOpen] = useState(false);
  const [peek, setPeek] = useState(false);
  const [draft, setDraft] = useState("");
  const [messages, setMessages] = useState<AssistantMessage[]>([]);
  const [running, setRunning] = useState(false);
  const [asking, setAsking] = useState<{ question: string; answer: (yes: boolean) => void } | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const abortRef = useRef<AbortController | null>(null);

  const name = prefs.callName.trim() || "Traveler";
  const greeting: AssistantMessage = { id: "greeting", role: "assistant", text: `Hey ${name}! How can I help?` };
  const thread = [greeting, ...messages];

  /* Asks the user a yes or no question in the chat, for anything that deletes. */
  const confirm = useCallback(
    (question: string) =>
      new Promise<boolean>((resolve) => {
        setOpen(true);
        setAsking({
          question,
          answer: (yes) => {
            setAsking(null);
            resolve(yes);
          },
        });
      }),
    [],
  );

  /* The app as WUPI's tools see it, always current. */
  const envRef = useRef<ToolEnv | null>(null);
  envRef.current = {
    // Quick Play's own cards too, so its stories have their card.
    cards: library.allCards,
    players: library.players,
    codex: library.codex,
    chats,
    prefs,
    saveCard: library.saveCard,
    deleteCard: library.deleteCard,
    savePlayer: library.savePlayer,
    deletePlayer: library.deletePlayer,
    saveCodex: library.saveCodex,
    deleteCodex: library.deleteCodex,
    saveChat,
    deleteChat,
    setPrefs,
    page,
    playing,
    go,
    play,
    openCards,
    confirm,
  };
  /* A step's changes reach envRef once React has drawn them. Without the wait, the next step starts
     from before them: a card just made isn't there to open. */
  const drawn = useRef<(() => void)[]>([]);
  useLayoutEffect(() => drawn.current.splice(0).forEach((done) => done()));
  const redraw = () =>
    new Promise<void>((done) => {
      drawn.current.push(done);
      setMessages((m) => m.slice());
    });
  const newRunner = () => new ToolRunner(() => envRef.current!);
  /* The conversation as the model sees it, and its refs. Kept until New Chat. */
  const turns = useRef<Turn[]>([]);
  const runner = useRef<ToolRunner>(null as unknown as ToolRunner);
  if (!runner.current) runner.current = newRunner();
  /* Told to WUPI with the next message: what the user took back with Undo meanwhile. */
  const undoNote = useRef<string[]>([]);
  /** The Profile (pronouns and description) as last told to WUPI in this chat. */
  const told = useRef("");

  useEffect(() => {
    if (!open) return;
    const t = window.setTimeout(() => inputRef.current?.focus(), 180);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setOpen(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.clearTimeout(t);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  useEffect(() => {
    listRef.current?.scrollTo({ top: listRef.current.scrollHeight, behavior: "smooth" });
  }, [messages, asking, open]);

  // Grow the input with its content, up to a few lines.
  useEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = "0px";
    el.style.height = `${Math.min(el.scrollHeight, 120)}px`;
  }, [draft]);

  // While tucked away, the cat peeks up when the cursor nears the bottom right corner.
  useEffect(() => {
    if (!hidden) {
      setPeek(false);
      return;
    }
    const onMove = (e: MouseEvent) => {
      const near = e.clientX >= window.innerWidth - PEEK_ZONE_X && e.clientY >= window.innerHeight - PEEK_ZONE_Y;
      setPeek(near);
    };
    window.addEventListener("mousemove", onMove);
    return () => window.removeEventListener("mousemove", onMove);
  }, [hidden]);

  const hide = () => {
    setOpen(false);
    setPrefs({ assistantHidden: true });
  };
  // Clicking the peeking cat brings it back and opens the chat right away.
  const show = () => {
    setPrefs({ assistantHidden: false });
    setOpen(true);
  };

  /** Where the user is right now, in WUPI's words. */
  const now = (): Now => {
    const env = envRef.current!;
    const n: Now = { page: env.playing ? "story" : env.page, user: name };
    const chat = env.playing ? env.chats.find((c) => c.id === env.playing) : undefined;
    if (chat) {
      n.story = runner.current.tellStory(chat.id);
      n.storyCard = env.cards.find((c) => c.id === chat.cardId)?.name;
      const pc = chat.playerId ? env.players.find((p) => p.id === chat.playerId) : undefined;
      n.playingAs = pc?.name.trim() || name;
    }
    // Who the user is, from their Profile: told once per chat, and again when it changes.
    const pronouns = env.prefs.pronouns.trim();
    const about = env.prefs.description.replace(/\s+/g, " ").trim();
    const profile = `${pronouns}\n${about}`;
    if (profile !== told.current && (pronouns || about || told.current)) {
      if (pronouns) n.pronouns = pronouns;
      if (about) n.about = about;
      told.current = profile;
    }
    return n;
  };

  const send = async () => {
    const text = draft.trim();
    if (!text || running) return;
    setDraft("");
    const id = crypto.randomUUID();
    setMessages((m) => [...m, { id: crypto.randomUUID(), role: "user", text }, { id, role: "assistant", text: "", pending: true, actions: [], undo: [] }]);
    const update = (f: (m: AssistantMessage) => Partial<AssistantMessage>) => setMessages((list) => list.map((m) => (m.id === id ? { ...m, ...f(m) } : m)));

    if (!inApp()) {
      update(() => ({ pending: false, text: "I only wake up inside the WUPI app!" }));
      return;
    }

    const ctl = new AbortController();
    abortRef.current = ctl;
    setRunning(true);
    const note = undoNote.current.length ? `(I pressed Undo on: ${undoNote.current.join("; ")}. Those changes are gone.)\n` : "";
    undoNote.current = [];
    turns.current.push({ role: "user", text: note + text, now: now() });
    // Results owed for the calls of the newest model turn, while they run.
    let owed: string[] | null = null;
    let replied = false;
    /** The calls of the step before, when all of them worked. */
    let done = "";
    try {
      for (let step = 0; step < MAX_STEPS && !ctl.signal.aborted; step++) {
        const refs = runner.current.refs();
        let s = await wupiStep(turns.current, refs, step === MAX_STEPS - 1, ctl.signal);
        // The very calls that just worked, again: a small model that meant to answer can go round like
        // this until the last step. They aren't run a second time, and it answers instead.
        if (s.calls.length && JSON.stringify(s.calls) === done && !ctl.signal.aborted) s = await wupiStep(turns.current, refs, true, ctl.signal);
        if (ctl.signal.aborted) break;
        turns.current.push({ role: "model", text: s.raw, ...(s.thought ? { thought: s.thought } : {}) });
        if (!s.calls.length) {
          update(() => ({ pending: false, text: s.reply ?? "Done!" }));
          replied = true;
          break;
        }
        owed = [];
        done = JSON.stringify(s.calls);
        for (const call of s.calls) {
          if (ctl.signal.aborted) break;
          const out = await runner.current.run(call);
          if (!out.ok) done = "";
          owed.push(JSON.stringify(out.ok ? { tool: call.tool, ok: true, result: out.result ?? null } : { tool: call.tool, ok: false, error: out.error }));
          update((m) => ({
            actions: [...(m.actions ?? []), { label: out.label, ok: out.ok, read: out.read }],
            undo: [...(m.undo ?? []), ...out.undo],
          }));
        }
        if (ctl.signal.aborted) break;
        turns.current.push({ role: "results", text: owed.join("\n") });
        owed = null;
        await redraw();
      }
      if (!replied) update((m) => ({ pending: false, text: m.text || "Okay, I stopped." }));
    } catch (e) {
      const why = String(e instanceof Error ? e.message : e);
      update(() => ({
        pending: false,
        failed: !ctl.signal.aborted,
        text: ctl.signal.aborted
          ? "Okay, I stopped."
          : /starting|not ready|loading/i.test(why)
            ? "I'm still waking up! Give me a moment and ask again."
            : `Sorry, my paws slipped: ${why}`,
      }));
    } finally {
      // Whatever happened, the conversation ends on a model turn, with every call answered.
      if (owed) turns.current.push({ role: "results", text: [...owed, JSON.stringify({ stopped: "The user stopped you here." })].join("\n") });
      if (turns.current[turns.current.length - 1]?.role !== "model") turns.current.push({ role: "model", text: STOPPED_TURN });
      abortRef.current = null;
      setRunning(false);
    }
  };

  const stop = () => {
    abortRef.current?.abort();
    asking?.answer(false);
  };

  const undo = async (m: AssistantMessage) => {
    if (!m.undo?.length || m.undone || running) return;
    setMessages((list) => list.map((x) => (x.id === m.id ? { ...x, undone: true } : x)));
    const failed = await undoSteps(m.undo, envRef.current!);
    const changed = (m.actions ?? []).filter((a) => a.ok && !a.read).map((a) => a.label);
    undoNote.current.push(changed.join(", ") || "your last changes");
    if (failed.length) setMessages((list) => [...list, { id: crypto.randomUUID(), role: "assistant", text: `I couldn't undo everything: ${failed.join("; ")}`, failed: true }]);
  };

  const newChat = () => {
    if (running) return;
    setMessages([]);
    turns.current = [];
    runner.current = newRunner();
    undoNote.current = [];
    told.current = "";
    inputRef.current?.focus();
  };

  return (
    <>
      <section
        aria-label="WUPI Assistant"
        data-open={open}
        inert={!open}
        className="chat-panel glass-strong fixed right-[26px] bottom-[110px] z-40 flex h-[560px] w-[390px] flex-col overflow-hidden rounded-[28px]"
      >
        <header className="flex items-center gap-1.5 border-b border-[var(--border)] py-3 pr-3 pl-4">
          <span
            className="flex-1 pl-1 font-display text-xl font-semibold tracking-wider"
            style={{ textShadow: "0 0 14px color-mix(in oklch, var(--magenta) 45%, transparent)" }}
          >
            WUPI
          </span>
          <button
            type="button"
            aria-label="New Chat"
            disabled={running || messages.length === 0}
            onClick={newChat}
            className="grid size-8 place-items-center rounded-xl text-muted-foreground outline-none transition-colors hover:bg-white/[0.06] hover:text-foreground disabled:opacity-30 disabled:hover:bg-transparent"
          >
            <SquarePen className="size-4" />
          </button>
          <button
            type="button"
            aria-label="Close"
            onClick={() => setOpen(false)}
            className="grid size-8 place-items-center rounded-xl text-muted-foreground outline-none transition-colors hover:bg-white/[0.06] hover:text-foreground"
          >
            <X className="size-4" />
          </button>
        </header>

        <div ref={listRef} className="scroll-area flex flex-1 flex-col gap-2.5 px-4 py-4">
          {thread.map((m) => (
            <Bubble key={m.id} m={m} onUndo={() => void undo(m)} canUndo={!running} />
          ))}
          {asking && (
            <div className="flex max-w-[86%] flex-col gap-2.5 self-start rounded-2xl rounded-bl-md border border-[color-mix(in_oklch,var(--magenta)_40%,transparent)] bg-white/[0.045] px-3.5 py-2.5 text-[14px] leading-relaxed">
              <span className="break-words whitespace-pre-wrap">{asking.question}</span>
              <div className="flex gap-2">
                <button
                  type="button"
                  aria-label="Yes"
                  onClick={() => asking.answer(true)}
                  className="grid size-8 place-items-center rounded-xl bg-[color-mix(in_oklch,var(--destructive,oklch(0.65_0.2_20))_80%,transparent)] text-white outline-none transition-transform active:scale-95"
                >
                  <Check className="size-4" strokeWidth={2.6} />
                </button>
                <button
                  type="button"
                  aria-label="No"
                  onClick={() => asking.answer(false)}
                  className="grid size-8 place-items-center rounded-xl border border-[var(--border-strong)] text-muted-foreground outline-none transition-colors hover:text-foreground active:scale-95"
                >
                  <X className="size-4" strokeWidth={2.6} />
                </button>
              </div>
            </div>
          )}
        </div>

        <div className="p-3 pt-0">
          <div className="flex items-end gap-2 rounded-2xl border border-[var(--input)] bg-white/[0.03] p-1.5 pl-3.5 transition-[border-color,box-shadow] duration-200 focus-within:border-[color-mix(in_oklch,var(--primary)_55%,transparent)] focus-within:shadow-[0_0_0_4px_color-mix(in_oklch,var(--primary)_12%,transparent)]">
            <textarea
              ref={inputRef}
              rows={1}
              value={draft}
              placeholder="Message WUPI"
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (composing(e)) return;
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void send();
                }
              }}
              className="max-h-[120px] flex-1 resize-none bg-transparent py-1.5 text-[14px] leading-relaxed text-foreground outline-none placeholder:text-faint"
            />
            {running ? (
              <button
                type="button"
                aria-label="Stop"
                onClick={stop}
                className="grid size-8 shrink-0 place-items-center rounded-xl bg-primary text-primary-foreground outline-none transition-[opacity,transform] duration-200 active:scale-95"
              >
                <Square className="size-3.5" fill="currentColor" strokeWidth={0} />
              </button>
            ) : (
              <button
                type="button"
                aria-label="Send"
                disabled={!draft.trim()}
                onClick={() => void send()}
                className="grid size-8 shrink-0 place-items-center rounded-xl bg-primary text-primary-foreground outline-none transition-[opacity,transform] duration-200 active:scale-95 disabled:opacity-30"
              >
                <ArrowUp className="size-4" strokeWidth={2.6} />
              </button>
            )}
          </div>
        </div>
      </section>

      <div data-state={hidden ? (peek ? "peek" : "hidden") : "shown"} className="cat-dock group fixed right-3 bottom-3 z-40 pt-2 pl-6">
        <button
          type="button"
          aria-label="WUPI Assistant"
          aria-expanded={open}
          data-open={open}
          onClick={() => (hidden ? show() : setOpen((o) => !o))}
          className="cat-button block outline-none"
        >
          <CatBubble className="size-16" />
        </button>
        {!hidden && (
          <button
            type="button"
            aria-label="Hide Assistant"
            onClick={hide}
            className="cat-hide absolute top-[8px] left-[7px] grid size-5 place-items-center rounded-full border border-[var(--border-strong)] bg-[oklch(0.2_0.016_295/90%)] text-muted-foreground shadow-[0_6px_16px_-6px_oklch(0_0_0/60%)] outline-none hover:text-foreground"
          >
            <ChevronDown className="size-3" strokeWidth={2.8} />
          </button>
        )}
      </div>
    </>
  );
}

/** One message. WUPI's answers list what it did above what it says, with Undo when it changed something. */
function Bubble({ m, onUndo, canUndo }: { m: AssistantMessage; onUndo: () => void; canUndo: boolean }) {
  if (m.role === "user") {
    return (
      <div className="max-w-[82%] self-end rounded-2xl rounded-br-md bg-[color-mix(in_oklch,var(--primary)_22%,transparent)] px-3.5 py-2.5 text-[14px] leading-relaxed break-words whitespace-pre-wrap text-foreground">
        {m.text}
      </div>
    );
  }
  const actions = m.actions ?? [];
  const changes = !!m.undo?.length;
  return (
    <div className="flex max-w-[86%] flex-col gap-1.5 self-start">
      {actions.length > 0 && (
        <ul className={cn("flex flex-col gap-1 pl-1 text-[12px] leading-snug", m.undone && "opacity-45")}>
          {actions.map((a, i) => (
            <li key={i} className={cn("flex items-center gap-1.5", a.ok ? (a.read ? "text-faint" : "text-muted-foreground") : "text-[oklch(0.72_0.14_25)]")}>
              {a.ok ? (
                a.read ? <Eye className="size-3 shrink-0" /> : <Check className="size-3 shrink-0 text-[var(--magenta)]" strokeWidth={3} />
              ) : (
                <X className="size-3 shrink-0" strokeWidth={3} />
              )}
              <span className={cn("truncate", m.undone && !a.read && a.ok && "line-through")}>{a.label}</span>
            </li>
          ))}
        </ul>
      )}
      {m.pending && !m.text ? (
        <div className="chat-dots w-max rounded-2xl rounded-bl-md border border-[var(--border)] bg-white/[0.045] px-3.5 py-2.5" style={{ "--c": "var(--magenta)" } as CSSProperties} aria-hidden>
          <span />
          <span />
          <span />
        </div>
      ) : (
        m.text && (
          <div
            className={cn(
              "rounded-2xl rounded-bl-md border bg-white/[0.045] px-3.5 py-2.5 text-[14px] leading-relaxed break-words whitespace-pre-wrap",
              m.failed ? "border-[oklch(0.72_0.14_25/45%)]" : "border-[var(--border)]",
            )}
          >
            {m.text}
          </div>
        )
      )}
      {changes && !m.pending && (
        <div className="flex items-center gap-1.5 pl-1">
          {m.undone ? (
            <span className="text-[12px] text-faint">Undone</span>
          ) : (
            <button
              type="button"
              aria-label="Undo"
              disabled={!canUndo}
              onClick={onUndo}
              className="grid size-7 place-items-center rounded-lg text-muted-foreground outline-none transition-colors hover:bg-white/[0.06] hover:text-foreground disabled:opacity-30"
            >
              <Undo2 className="size-3.5" />
            </button>
          )}
        </div>
      )}
    </div>
  );
}
