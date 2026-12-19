import { ChevronLeft, ChevronRight, Plus, Trash2 } from "lucide-react";
import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { Textarea } from "@/components/common/Field";
import { cn } from "@/lib/utils";

interface IntroductionsProps {
  id?: string;
  value: string[];
  onChange: (intros: string[]) => void;
  color: string;
  /** Beside the plus: the Designer's wand, which adds an introduction it wrote. */
  assist?: ReactNode;
}

const ICON_BTN =
  "grid size-7 place-items-center rounded-lg text-muted-foreground outline-none transition-[color,background-color,transform] duration-200 hover:bg-white/[0.06] hover:text-foreground active:scale-90 disabled:pointer-events-none disabled:opacity-30";

/**
 * Several openings for one card, one shown at a time.
 * The label row holds the switcher: arrows and dots to move between them, plus to add, trash to remove.
 */
export function Introductions({ id, value, onChange, color, assist }: IntroductionsProps) {
  const list = value.length > 0 ? value : [""];
  const [index, setIndex] = useState(0);
  // One added from outside (the wand) is shown at once.
  const count = useRef(list.length);
  useEffect(() => {
    if (list.length > count.current) setIndex(list.length - 1);
    count.current = list.length;
  }, [list.length]);
  const current = Math.min(index, list.length - 1);
  const many = list.length > 1;

  const update = (text: string) => onChange(list.map((t, i) => (i === current ? text : t)));
  const add = () => {
    onChange([...list, ""]);
    setIndex(list.length);
  };
  const remove = () => {
    onChange(list.filter((_, i) => i !== current));
    setIndex(Math.max(current - 1, 0));
  };

  return (
    <div className="flex flex-col gap-2" style={{ "--c": color } as CSSProperties}>
      <div className="flex min-h-7 items-center gap-2">
        <label htmlFor={id} className="flex-1 pl-1 font-display text-[13px] font-medium tracking-wide text-muted-foreground">
          Introductions
        </label>

        {many && (
          <>
            <button type="button" aria-label="Previous Introduction" className={ICON_BTN} disabled={current === 0} onClick={() => setIndex(current - 1)}>
              <ChevronLeft className="size-4" strokeWidth={2.4} />
            </button>
            <div className="flex items-center gap-2 px-0.5">
              {list.map((_, i) => (
                <button
                  key={i}
                  type="button"
                  aria-label={`Introduction ${i + 1}`}
                  aria-current={i === current}
                  onClick={() => setIndex(i)}
                  className="intro-dot size-2 rounded-full outline-none"
                />
              ))}
            </div>
            <button
              type="button"
              aria-label="Next Introduction"
              className={ICON_BTN}
              disabled={current === list.length - 1}
              onClick={() => setIndex(current + 1)}
            >
              <ChevronRight className="size-4" strokeWidth={2.4} />
            </button>
            <span className="mx-1 h-4 w-px bg-[var(--border-strong)]" />
            <button type="button" aria-label="Remove Introduction" className={cn(ICON_BTN, "hover:text-destructive")} onClick={remove}>
              <Trash2 className="size-[15px]" />
            </button>
          </>
        )}
        {assist}
        <button type="button" aria-label="Add Introduction" className={cn(ICON_BTN, "hover:text-[var(--c)]")} onClick={add}>
          <Plus className="size-[18px]" strokeWidth={2.6} />
        </button>
      </div>

      <Textarea key={current} id={id} className="page-enter min-h-36" value={list[current]} onChange={(e) => update(e.target.value)} />
    </div>
  );
}
