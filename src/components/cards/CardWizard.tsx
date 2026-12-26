import { ChevronLeft, ChevronRight, RefreshCw, TriangleAlert, WandSparkles } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { SendIcon } from "@/components/chat/SendIcon";
import { Button } from "@/components/common/Button";
import { Page, PageHeader } from "@/components/common/Page";
import { SaveButton } from "@/components/common/SaveButton";
import { blankCard, KIND_BY_ID, type Card } from "@/lib/cards";
import { fromDraft, wizardTurn, type Draft, type WizardMessage } from "@/lib/designer";
import { log } from "@/lib/log";
import { usePrefs } from "@/lib/prefs";
import { cn, composing } from "@/lib/utils";

const COLOR = "var(--pastel-sky)";
/** The wizard's talk and draft, so leaving the page by accident doesn't lose them. */
const KEPT = "wupi.wizard";

const blankDraft = (): Draft => ({ kind: "character", cast: "solo", name: "", description: "", goal: "", introductions: [] });

/** A description's XML sections, for reading: each tag as a Title Case heading. */
export function readSections(desc: string): { loose: string; sections: { title: string; text: string }[] } {
  const sections: { title: string; text: string }[] = [];
  const loose = desc
    .replace(/<([a-z_]+)>\s*([\s\S]*?)\s*<\/\1>/g, (_, tag: string, text: string) => {
      sections.push({ title: tag.split("_").filter(Boolean).map((w) => w.charAt(0).toUpperCase() + w.slice(1)).join(" "), text });
      return "";
    })
    .trim();
  return { loose, sections };
}

interface Kept {
  draft: Draft;
  messages: WizardMessage[];
}

function load(greeting: string): Kept {
  try {
    const raw = sessionStorage.getItem(KEPT);
    if (raw) {
      const k = JSON.parse(raw) as Kept;
      if (k?.draft && Array.isArray(k.messages) && k.messages.length) return k;
    }
  } catch {
    // Nothing kept: a fresh start.
  }
  return { draft: blankDraft(), messages: [{ role: "wizard", text: greeting }] };
}

/** The card so far, beside the talk. */
function Preview({ draft }: { draft: Draft }) {
  const kind = KIND_BY_ID[draft.kind];
  const { loose, sections } = readSections(draft.description);
  const [intro, setIntro] = useState(0);
  const intros = draft.introductions.filter((t) => t.trim());
  const shown = Math.min(intro, Math.max(0, intros.length - 1));
  const empty = !draft.name.trim() && !draft.description.trim() && !intros.length;

  return (
    <aside className="wiz-card glass" style={{ "--c": kind.color } as CSSProperties}>
      <span className="wiz-kind">
        <kind.icon className="size-4" strokeWidth={2.2} aria-hidden />
        {draft.kind === "character" && draft.cast === "group" ? "Group" : kind.label}
      </span>
      <h2 className="wiz-name">{draft.name.trim() || "Untitled"}</h2>
      {empty ? (
        <p className="wiz-empty">
          <WandSparkles className="size-5" strokeWidth={1.8} aria-hidden />
          Nothing Yet
        </p>
      ) : (
        <div className="wiz-sections">
          {loose && <p className="wiz-text">{loose}</p>}
          {sections.map((s, i) => (
            <section key={`${s.title}-${i}`} className="wiz-section">
              <h3>{s.title}</h3>
              <p className="wiz-text">{s.text}</p>
            </section>
          ))}
          {draft.kind === "scenario" && draft.goal.trim() && (
            <section className="wiz-section">
              <h3>Goal</h3>
              <p className="wiz-text">{draft.goal}</p>
            </section>
          )}
          {intros.length > 0 && (
            <section className="wiz-section">
              <h3 className="flex items-center gap-2">
                <span className="flex-1">Introduction</span>
                {intros.length > 1 && (
                  <>
                    <button type="button" className="wiz-step" aria-label="Previous Introduction" onClick={() => setIntro((shown - 1 + intros.length) % intros.length)}>
                      <ChevronLeft strokeWidth={2.6} />
                    </button>
                    <span className="wiz-count">
                      {shown + 1} / {intros.length}
                    </span>
                    <button type="button" className="wiz-step" aria-label="Next Introduction" onClick={() => setIntro((shown + 1) % intros.length)}>
                      <ChevronRight strokeWidth={2.6} />
                    </button>
                  </>
                )}
              </h3>
              <p className="wiz-text">{intros[shown]}</p>
            </section>
          )}
        </div>
      )}
    </aside>
  );
}

/**
 * The Card Wizard: designing a card by talking it through with the Designer, the card filling in
 * beside the talk as it goes. The save icon takes it to the card editor, to add art and save.
 */
export function CardWizard({ onClose, onDone }: { onClose: () => void; onDone: (card: Card) => void }) {
  const { prefs } = usePrefs();
  const name = prefs.callName.trim() || "Traveler";
  const [kept, setKept] = useState<Kept>(() =>
    load(`Hey ${name}! What are we making today? Tell me anything you've got: a character, a scenario, a world, or just a vibe, and I'll build it out with you.`),
  );
  const { draft, messages } = kept;
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const alive = useRef(true);
  useEffect(
    () => () => {
      alive.current = false;
    },
    [],
  );

  useEffect(() => {
    try {
      sessionStorage.setItem(KEPT, JSON.stringify(kept));
    } catch {
      // Not kept: it lasts as long as the page.
    }
  }, [kept]);

  useLayoutEffect(() => {
    const el = listRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  });

  const ask = async (list: WizardMessage[], from: Draft) => {
    setBusy(true);
    setFailed(false);
    try {
      const r = await wizardTurn(from, list, { pronouns: prefs.pronouns, perspective: prefs.perspective, length: prefs.length, distance: prefs.distance });
      if (!alive.current) return;
      setKept({ draft: r.draft, messages: [...list, { role: "wizard", text: r.reply || "Done! Take a look." }] });
    } catch (e) {
      log("warn", `[designer] the card wizard couldn't answer: ${String(e)}`);
      if (alive.current) setFailed(true);
    } finally {
      if (alive.current) {
        setBusy(false);
        inputRef.current?.focus();
      }
    }
  };

  const send = () => {
    const t = text.trim();
    if (!t || busy) return;
    log("info", `[player] told the card wizard: ${t.slice(0, 300)}`);
    const list: WizardMessage[] = [...messages, { role: "user", text: t }];
    setKept({ draft, messages: list });
    setText("");
    void ask(list, draft);
  };

  const finish = () => {
    const now = Date.now();
    const card: Card = { ...blankCard(draft.kind), ...fromDraft(draft), name: draft.name.trim(), createdAt: now, updatedAt: now };
    try {
      sessionStorage.removeItem(KEPT);
    } catch {
      // Nothing to clear.
    }
    log("info", `[player] took the card wizard's ${draft.kind} "${card.name}" to the editor`);
    onDone(card);
  };

  const startOver = () => {
    if (busy) return;
    setFailed(false);
    setKept({ draft: blankDraft(), messages: [{ role: "wizard", text: `Fresh start! What should we make this time, ${name}?` }] });
  };

  const ready = draft.name.trim().length > 0 && draft.description.trim().length > 0;

  return (
    <Page>
      <PageHeader
        leading={
          <Button variant="glass" size="icon" aria-label="Back" className="mr-1" onClick={onClose}>
            <ChevronLeft />
          </Button>
        }
        title="Card Wizard"
        icon={WandSparkles}
        color={COLOR}
        actions={
          <>
            <Button variant="ghost" size="icon" aria-label="Start Over" disabled={busy || messages.length < 2} onClick={startOver}>
              <RefreshCw />
            </Button>
            <SaveButton color={COLOR} disabled={!ready || busy} onClick={finish} />
          </>
        }
      />

      <div className="wiz grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] items-start gap-6" style={{ "--c": COLOR } as CSSProperties}>
        <div className="wiz-talk glass">
          <div ref={listRef} className="wiz-list">
            {messages.map((m, i) =>
              m.role === "user" ? (
                <div key={i} className="wiz-msg is-user">
                  {m.text}
                </div>
              ) : (
                <div key={i} className="wiz-msg is-wizard">
                  <span className="wiz-av" aria-hidden>
                    <WandSparkles strokeWidth={2} />
                  </span>
                  <p>{m.text}</p>
                </div>
              ),
            )}
            {busy && (
              <div className="wiz-msg is-wizard" aria-label="The Card Wizard Is Writing">
                <span className="wiz-av" aria-hidden>
                  <WandSparkles strokeWidth={2} />
                </span>
                <span className="wiz-dots" aria-hidden>
                  <i />
                  <i />
                  <i />
                </span>
              </div>
            )}
            {failed && !busy && (
              <div className="wiz-fail" role="alert">
                <TriangleAlert className="size-4" strokeWidth={2.2} aria-hidden />
                <span className="flex-1">Couldn't Answer</span>
                <button type="button" className="wiz-step" aria-label="Retry" onClick={() => void ask(messages, draft)}>
                  <RefreshCw strokeWidth={2.2} />
                </button>
              </div>
            )}
          </div>
          <div className="wiz-row">
            <textarea
              ref={inputRef}
              className="wiz-input"
              rows={1}
              autoFocus
              aria-label="Message"
              placeholder="Type a Message..."
              value={text}
              onChange={(e) => setText(e.target.value)}
              onKeyDown={(e) => {
                if (composing(e)) return;
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  send();
                }
              }}
            />
            <button type="button" className={cn("chat-send wiz-send")} aria-label="Send" disabled={busy || !text.trim()} onClick={send}>
              <SendIcon />
            </button>
          </div>
        </div>
        <Preview draft={draft} />
      </div>
    </Page>
  );
}
