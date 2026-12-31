import { BookOpen, Check, LoaderCircle, Play, Sparkles, X } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { playedAs, StoryMeta, useGlances } from "@/components/cards/StoryMeta";
import { Button } from "@/components/common/Button";
import { KIND_BY_ID, type Card } from "@/lib/cards/cards";
import { broughtInto, useChats, type Chat } from "@/lib/story/chats";
import { reason } from "@/lib/app/disk";
import { useLibrary } from "@/lib/cards/library";
import { bringStory } from "@/lib/story/narrator";
import { usePrefs } from "@/lib/app/prefs";
import { cn } from "@/lib/utils";

interface BringStoriesProps {
  /** The World or Scenario. */
  setting: Card;
  /** The stories that could go on in it (storiesToBring), newest first. */
  stories: Chat[];
  /** What leaving them does: a character just put in the setting starts anew there. */
  leave?: string;
  onClose: () => void;
  onPlay: (chatId: string) => void;
}

/**
 * A character with stories behind them, put in a World or Scenario: bring those stories along, or
 * start anew. A story brought along is a new save that goes on from where it stands, in the
 * setting; the one it came from stays as it is.
 */
export function BringStories({ setting, stories, leave = "Start Anew", onClose, onPlay }: BringStoriesProps) {
  const { chats, saveChat } = useChats();
  const { allCards, players } = useLibrary();
  const { prefs } = usePrefs();
  const kind = KIND_BY_ID[setting.kind];
  const place = setting.name.trim() || "Untitled";
  // The list as it was asked about: the stories brought along join `chats` while this is open.
  const [list] = useState(stories);
  const at = useGlances(list.map((c) => c.id));
  // Each character's newest story is the one they're in the middle of.
  const [picked, setPicked] = useState(() => list.filter((c, i) => list.findIndex((x) => x.cardId === c.cardId) === i).map((c) => c.id));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [brought, setBrought] = useState<string[]>([]);
  const done = brought.length > 0 && !busy && !error;
  const one = list.length === 1;

  const bring = async () => {
    if (busy || !picked.length) return;
    setBusy(true);
    setError("");
    const left = [...picked];
    try {
      for (const id of picked) {
        const chat = chats.find((c) => c.id === id);
        if (chat) {
          const newId = crypto.randomUUID();
          const left = chat.setting ? allCards.find((c) => c.id === chat.setting) : null;
          const replot = await bringStory(chat.id, newId, left, setting);
          saveChat(broughtInto(chat, newId, setting.id, replot));
          setBrought((b) => [...b, newId]);
        }
        // One that made it is never brought twice by a retry.
        left.shift();
        setPicked([...left]);
      }
    } catch (e) {
      setError(reason(e));
    } finally {
      setBusy(false);
    }
  };

  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (busy) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      // The hub listens for Escape too.
      e.stopImmediatePropagation();
      close.current();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [busy]);

  const title = done ? `Now in ${place}` : `Bring ${one ? "the Story" : "Stories"} Into ${place}?`;
  return createPortal(
    <div className="fixed inset-0 z-[80] grid place-items-center bg-[oklch(0.1_0.012_295/70%)] p-8 backdrop-blur-md" role="dialog" aria-modal="true" aria-label={title}>
      <div className="glass-strong page-enter relative flex max-h-full w-[32rem] max-w-full flex-col items-center rounded-[2rem] px-9 pt-9 pb-8 text-center">
        <Button variant="ghost" size="icon" className="absolute top-4 right-4" aria-label="Close" disabled={busy} onClick={onClose}>
          <X />
        </Button>
        <span
          className="grid size-14 shrink-0 place-items-center overflow-hidden rounded-2xl"
          style={{ color: kind.color, background: `color-mix(in oklch, ${kind.color} 15%, transparent)` }}
        >
          {setting.image ? <img src={setting.image} alt="" className="size-full object-cover" draggable={false} /> : <kind.icon className="size-7" strokeWidth={1.8} />}
        </span>
        <p className="mt-4 max-w-full font-display text-2xl font-semibold tracking-wide text-balance break-words">{title}</p>
        <p className="mt-2 max-w-sm text-[14px] leading-relaxed text-muted-foreground">
          {done
            ? `${brought.length === 1 ? "The story goes" : "The stories go"} on from the same moment. The first ${brought.length === 1 ? "save is" : "saves are"} still in Saves, unchanged.`
            : "Everything so far comes along, as a new save. What the character's card says still comes first."}
        </p>

        {!done && (
          <div className="scroll-area mt-5 flex w-full min-h-0 flex-col gap-2 overflow-y-auto">
            {list.map((chat) => {
              const card = allCards.find((c) => c.id === chat.cardId);
              const on = picked.includes(chat.id);
              return (
                <button
                  key={chat.id}
                  type="button"
                  aria-pressed={on}
                  disabled={busy || one}
                  onClick={() => setPicked((p) => (on ? p.filter((x) => x !== chat.id) : list.filter((c) => c.id === chat.id || p.includes(c.id)).map((c) => c.id)))}
                  className={cn(
                    "flex w-full shrink-0 items-center gap-3 rounded-2xl border p-2.5 pr-4 text-left outline-none transition-colors duration-200",
                    on ? "" : "border-[var(--input)] bg-white/[0.03] opacity-70 hover:opacity-100",
                  )}
                  style={on ? { borderColor: `color-mix(in oklch, ${kind.color} 45%, transparent)`, background: `color-mix(in oklch, ${kind.color} 12%, transparent)` } : undefined}
                >
                  <span className="grid size-11 shrink-0 place-items-center overflow-hidden rounded-xl bg-white/[0.06] text-faint">
                    {card?.image ? <img src={card.image} alt="" className="size-full object-cover" draggable={false} /> : <BookOpen className="size-5" strokeWidth={1.8} />}
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="truncate font-display text-[15px] font-medium">{card?.name.trim() || "Untitled"}</span>
                    <span className="truncate text-[13px] text-muted-foreground">
                      As {playedAs(chat, players, prefs.callName)}, {new Date(chat.updatedAt).toLocaleDateString()}
                    </span>
                    <StoryMeta at={at[chat.id]} />
                  </span>
                  {!one && <Check className={cn("size-5 shrink-0 transition-opacity", on ? "opacity-100" : "opacity-0")} style={{ color: kind.color }} aria-hidden />}
                </button>
              );
            })}
          </div>
        )}

        <div className="mt-7 flex gap-10">
          {done ? (
            <>
              {brought.length === 1 && <Choice label="Play" primary icon={<Play />} onClick={() => onPlay(brought[0])} />}
              <Choice label="Done" primary={brought.length > 1} icon={<Check />} onClick={onClose} />
            </>
          ) : (
            <>
              <Choice label="Bring Along" primary disabled={busy || !picked.length} icon={busy ? <LoaderCircle className="animate-spin" /> : <BookOpen />} onClick={() => void bring()} />
              <Choice label={leave} disabled={busy} icon={leave === "Start Anew" ? <Sparkles /> : <X />} onClick={onClose} />
            </>
          )}
        </div>
        {error && <p className="mt-4 max-w-sm text-[13px] leading-relaxed text-destructive">Couldn't Bring It Along: {error}</p>}
      </div>
    </div>,
    document.body,
  );
}

function Choice({ label, icon, primary, disabled, onClick }: { label: string; icon: ReactNode; primary?: boolean; disabled?: boolean; onClick: () => void }) {
  return (
    <div className="flex flex-col items-center gap-2">
      <Button variant={primary ? "primary" : "glass"} size="icon-lg" className="size-14 rounded-[1.3rem] [&_svg]:!size-6" aria-label={label} disabled={disabled} onClick={onClick} autoFocus={primary}>
        {icon}
      </Button>
      <span className={cn("font-display text-[13px] font-medium tracking-wide", !primary && "text-muted-foreground")}>{label}</span>
    </div>
  );
}
