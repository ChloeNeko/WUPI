import { ArrowUp, ChevronDown, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { CatBubble } from "@/components/brand/CatBubble";
import { askAssistant, type AssistantMessage } from "@/lib/assistant";
import { usePrefs } from "@/lib/prefs";
import { cn, composing } from "@/lib/utils";

const PEEK_ZONE_X = 200;
const PEEK_ZONE_Y = 150;

/** Floating cat bubble in the bottom right that opens a small WUPI helper chat. */
export function AssistantChat() {
  const { prefs, setPrefs } = usePrefs();
  const hidden = prefs.assistantHidden;
  const [open, setOpen] = useState(false);
  const [peek, setPeek] = useState(false);
  const [draft, setDraft] = useState("");
  const [messages, setMessages] = useState<AssistantMessage[]>([]);
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);

  const name = prefs.callName.trim() || "Traveler";
  const greeting: AssistantMessage = { id: "greeting", role: "assistant", text: `Hey ${name}! How can I help?` };
  const thread = [greeting, ...messages];

  useEffect(() => {
    if (!open) return;
    const t = window.setTimeout(() => inputRef.current?.focus(), 180);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.clearTimeout(t);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  useEffect(() => {
    listRef.current?.scrollTo({ top: listRef.current.scrollHeight, behavior: "smooth" });
  }, [messages.length, open]);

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

  const send = async () => {
    const text = draft.trim();
    if (!text) return;
    const mine: AssistantMessage = { id: crypto.randomUUID(), role: "user", text };
    const next = [...messages, mine];
    setMessages(next);
    setDraft("");
    const reply = await askAssistant([greeting, ...next]);
    if (reply) setMessages((m) => [...m, { id: crypto.randomUUID(), role: "assistant", text: reply }]);
  };

  return (
    <>
      <section
        aria-label="WUPI Assistant"
        data-open={open}
        className="chat-panel glass-strong fixed right-4 bottom-[100px] z-40 flex h-[480px] w-[360px] flex-col overflow-hidden rounded-[28px]"
      >
        <header className="flex items-center gap-2.5 border-b border-[var(--border)] py-3 pr-3 pl-4">
          <span
            className="flex-1 pl-1 font-display text-xl font-semibold tracking-wider"
            style={{ textShadow: "0 0 14px color-mix(in oklch, var(--magenta) 45%, transparent)" }}
          >
            WUPI
          </span>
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
            <div
              key={m.id}
              className={cn(
                "max-w-[82%] rounded-2xl px-3.5 py-2.5 text-[14px] leading-relaxed break-words whitespace-pre-wrap",
                m.role === "assistant"
                  ? "self-start rounded-bl-md border border-[var(--border)] bg-white/[0.045]"
                  : "self-end rounded-br-md bg-[color-mix(in_oklch,var(--primary)_22%,transparent)] text-foreground",
              )}
            >
              {m.text}
            </div>
          ))}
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
            <button
              type="button"
              aria-label="Send"
              disabled={!draft.trim()}
              onClick={() => void send()}
              className="grid size-8 shrink-0 place-items-center rounded-xl bg-primary text-primary-foreground outline-none transition-[opacity,transform] duration-200 active:scale-95 disabled:opacity-30"
            >
              <ArrowUp className="size-4" strokeWidth={2.6} />
            </button>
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
