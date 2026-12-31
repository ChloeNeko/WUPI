/**
 * Autocorrect and Phrase Prediction for a textarea (Settings > General).
 *
 * SpellLayer: a see-through copy of the textarea laid exactly over it, its text invisible and
 * its misspelled words underlined with a magenta squiggle; right click one for fixes, likeliest
 * first. The textarea itself is untouched, so typing, undo and IME all work as before.
 *
 * PredictBar: five word chips above the box, like a phone keyboard (lib/typing/predict).
 *
 * Both write through insertText, so Ctrl+Z takes a fix back.
 */
import { BookPlus } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { learn, predict } from "@/lib/typing/predict";
import { usePrefs } from "@/lib/app/prefs";
import { misspelt, useSpeller, type Misspelt } from "@/lib/typing/spell";
import { cn } from "@/lib/utils";

type Area = RefObject<HTMLTextAreaElement | null>;

/** Replaces [start, end) with text as if typed, so the box's own undo and onChange see it. */
export function typeInto(ta: HTMLTextAreaElement, start: number, end: number, text: string) {
  ta.focus();
  ta.setSelectionRange(start, end);
  if (document.execCommand("insertText", false, text)) return;
  const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
  set?.call(ta, ta.value.slice(0, start) + text + ta.value.slice(end));
  ta.setSelectionRange(start + text.length, start + text.length);
  ta.dispatchEvent(new Event("input", { bubbles: true }));
}

/** Where the caret is in the box, and whether the box has focus. */
function useCaret(target: Area) {
  const [caret, setCaret] = useState<{ pos: number; focused: boolean }>({ pos: 0, focused: false });
  useEffect(() => {
    const ta = target.current;
    if (!ta) return;
    const read = () => {
      const focused = document.activeElement === ta;
      const pos = ta.selectionEnd ?? ta.value.length;
      setCaret((c) => (c.pos === pos && c.focused === focused ? c : { pos, focused }));
    };
    const events = ["input", "select", "keyup", "mouseup", "focus", "blur"] as const;
    events.forEach((e) => ta.addEventListener(e, read));
    document.addEventListener("selectionchange", read);
    read();
    return () => {
      events.forEach((e) => ta.removeEventListener(e, read));
      document.removeEventListener("selectionchange", read);
    };
  }, [target]);
  return caret;
}

const COPIED = [
  "fontFamily",
  "fontSize",
  "fontWeight",
  "fontStyle",
  "fontVariant",
  "fontFeatureSettings",
  "letterSpacing",
  "wordSpacing",
  "lineHeight",
  "textTransform",
  "textIndent",
  "textAlign",
  "tabSize",
  "wordBreak",
  "paddingTop",
  "paddingRight",
  "paddingBottom",
  "paddingLeft",
  "direction",
] as const;

interface Menu {
  x: number;
  y: number;
  bad: Misspelt;
  fixes: string[];
}

export function SpellLayer({ target, value }: { target: Area; value: string }) {
  const { prefs, setPrefs } = usePrefs();
  const sp = useSpeller(prefs.autocorrect, prefs.dictionary);
  const caret = useCaret(target);
  const layer = useRef<HTMLDivElement>(null);
  const [menu, setMenu] = useState<Menu | null>(null);

  // The word at the caret isn't finished yet: it gets its squiggle once the caret leaves it.
  const bad = useMemo(() => (sp ? misspelt(sp, value, caret.focused ? caret.pos : null) : []), [sp, value, caret]);

  // Lay the copy exactly over the box: same text metrics, same size, same scroll.
  const place = () => {
    const ta = target.current;
    const ov = layer.current;
    if (!ta || !ov) return;
    const cs = getComputedStyle(ta);
    for (const k of COPIED) ov.style[k] = cs[k];
    ov.style.width = `${ta.clientWidth}px`;
    ov.style.height = `${ta.clientHeight}px`;
    const a = ta.getBoundingClientRect();
    const b = ov.getBoundingClientRect();
    ov.style.top = `${(parseFloat(ov.style.top) || 0) + a.top + ta.clientTop - b.top}px`;
    ov.style.left = `${(parseFloat(ov.style.left) || 0) + a.left + ta.clientLeft - b.left}px`;
    ov.scrollTop = ta.scrollTop;
  };

  useLayoutEffect(place);

  useEffect(() => {
    const ta = target.current;
    if (!ta || !sp) return;
    const ro = new ResizeObserver(() => place());
    ro.observe(ta);
    const sync = () => {
      if (layer.current) layer.current.scrollTop = ta.scrollTop;
    };
    const settle = () => requestAnimationFrame(place);
    ta.addEventListener("scroll", sync);
    ta.addEventListener("focus", settle);
    window.addEventListener("resize", settle);
    window.addEventListener("animationend", settle, true);
    window.addEventListener("transitionend", settle, true);
    return () => {
      ro.disconnect();
      ta.removeEventListener("scroll", sync);
      ta.removeEventListener("focus", settle);
      window.removeEventListener("resize", settle);
      window.removeEventListener("animationend", settle, true);
      window.removeEventListener("transitionend", settle, true);
    };
    // place reads refs only.
  }, [target, sp]);

  // Right click on a squiggled word: its fixes. Anywhere else: nothing, as before.
  useEffect(() => {
    const ta = target.current;
    if (!ta || !sp) return;
    const onMenu = (e: MouseEvent) => {
      const spans = layer.current?.querySelectorAll<HTMLSpanElement>("span[data-i]") ?? [];
      for (const s of spans) {
        for (const r of s.getClientRects()) {
          if (e.clientX >= r.left - 1 && e.clientX <= r.right + 1 && e.clientY >= r.top - 2 && e.clientY <= r.bottom + 2) {
            const hit = bad[Number(s.dataset.i)];
            if (!hit) return;
            setMenu({ x: e.clientX, y: e.clientY, bad: hit, fixes: sp.fixes(hit.word, 6) });
            return;
          }
        }
      }
    };
    ta.addEventListener("contextmenu", onMenu);
    return () => ta.removeEventListener("contextmenu", onMenu);
  }, [target, sp, bad]);

  if (!sp) return null;

  const pieces: ReactNode[] = [];
  let at = 0;
  bad.forEach((b, i) => {
    if (b.start > at) pieces.push(value.slice(at, b.start));
    pieces.push(
      <span key={b.start} data-i={i} className="spell-bad">
        {value.slice(b.start, b.end)}
      </span>,
    );
    at = b.end;
  });
  pieces.push(value.slice(at) + "\u200b");

  const fix = (word: string) => {
    const ta = target.current;
    if (!ta || !menu) return;
    // Only if the word is still where it was.
    if (ta.value.slice(menu.bad.start, menu.bad.end) === menu.bad.word) typeInto(ta, menu.bad.start, menu.bad.end, word);
    setMenu(null);
  };

  const learnWord = () => {
    if (!menu) return;
    const w = menu.bad.word.replace(/\u2019/g, "'");
    if (!prefs.dictionary.includes(w)) setPrefs({ dictionary: [...prefs.dictionary, w] });
    sp.add(w);
    setMenu(null);
    target.current?.focus();
  };

  return (
    <>
      <div ref={layer} className="spell-layer" aria-hidden>
        {pieces}
      </div>
      {menu && createPortal(<SpellMenu menu={menu} onFix={fix} onLearn={learnWord} onClose={() => setMenu(null)} />, document.body)}
    </>
  );
}

function SpellMenu({ menu, onFix, onLearn, onClose }: { menu: Menu; onFix: (w: string) => void; onLearn: () => void; onClose: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ x: menu.x, y: menu.y });

  // Kept on screen: it opens up or left when there's no room below or to the right.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    const x = menu.x + r.width > innerWidth - 8 ? Math.max(8, menu.x - r.width) : menu.x;
    const y = menu.y + r.height > innerHeight - 8 ? Math.max(8, menu.y - r.height) : menu.y;
    setPos({ x, y });
  }, [menu]);

  useEffect(() => {
    const away = (e: Event) => {
      if (!ref.current?.contains(e.target as Node)) onClose();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("mousedown", away, true);
    window.addEventListener("wheel", away, true);
    window.addEventListener("keydown", key, true);
    window.addEventListener("blur", onClose);
    return () => {
      window.removeEventListener("mousedown", away, true);
      window.removeEventListener("wheel", away, true);
      window.removeEventListener("keydown", key, true);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose]);

  return (
    <div
      ref={ref}
      role="menu"
      aria-label="Spelling"
      className="spell-menu glass-strong"
      style={{ left: pos.x, top: pos.y }}
      onMouseDown={(e) => e.preventDefault()}
    >
      {menu.fixes.length ? (
        menu.fixes.map((w, i) => (
          <button key={w} type="button" role="menuitem" className={cn("spell-fix", i === 0 && "is-first")} onClick={() => onFix(w)}>
            {w}
          </button>
        ))
      ) : (
        <div className="spell-none">No Suggestions</div>
      )}
      <div className="spell-sep" />
      <button type="button" role="menuitem" className="spell-fix spell-learn" onClick={onLearn}>
        <BookPlus strokeWidth={2.2} aria-hidden />
        Add to Dictionary
      </button>
    </div>
  );
}

/** Five word chips above a message box. `texts` are what it learns from, with how much each counts. */
export function PredictBar({ target, value, texts, disabled }: { target: Area; value: string; texts: [string, number][]; disabled?: boolean }) {
  const { prefs } = usePrefs();
  const sp = useSpeller(prefs.prediction, prefs.dictionary);
  const caret = useCaret(target);
  const model = useMemo(() => (prefs.prediction ? learn(texts) : null), [prefs.prediction, texts]);

  const pos = caret.focused ? caret.pos : value.length;
  const before = value.slice(0, pos);
  const guess = useMemo(() => (model ? predict(model, sp, before) : null), [model, sp, before]);

  if (!prefs.prediction || !guess) return null;

  const take = (word: string) => {
    const ta = target.current;
    if (!ta || disabled) return;
    const at = caret.focused ? ta.selectionEnd : ta.value.length;
    const start = at - guess.replace;
    const lead = guess.replace === 0 && start > 0 && !/\s/.test(ta.value[start - 1]) ? " " : "";
    const spaced = /\s/.test(ta.value[at] ?? "");
    typeInto(ta, start, at, lead + word + (spaced ? "" : " "));
    if (spaced) ta.setSelectionRange(ta.selectionEnd + 1, ta.selectionEnd + 1);
  };

  return (
    <div className={cn("chat-predict", disabled && "is-disabled")} role="toolbar" aria-label="Word Suggestions">
      {Array.from({ length: 5 }, (_, i) => guess.words[i]).map((w, i) => (
        <button
          key={i}
          type="button"
          className={cn("chat-predict-chip", i === 0 && "is-first")}
          disabled={!w || disabled}
          tabIndex={-1}
          // Keeps the caret in the box.
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => w && take(w)}
        >
          {w ?? ""}
        </button>
      ))}
    </div>
  );
}
