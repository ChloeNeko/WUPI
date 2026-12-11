import { X } from "lucide-react";
import { useState } from "react";
import { cn, composing } from "@/lib/utils";

interface TagInputProps {
  id?: string;
  value: string[];
  onChange: (tags: string[]) => void;
  color?: string;
}

/** Characters that finish a tag. */
const SPLIT = /[\s,.]+/;

/** Type a tag; Space, Comma, Period or Enter finishes it. Backspace on empty removes the last one. */
export function TagInput({ id, value, onChange, color = "var(--primary)" }: TagInputProps) {
  const [draft, setDraft] = useState("");

  const add = (raw: string) => {
    const next = [...value];
    for (const part of raw.split(SPLIT)) {
      const t = part.trim();
      if (t && !next.some((v) => v.toLowerCase() === t.toLowerCase())) next.push(t);
    }
    if (next.length !== value.length) onChange(next);
    setDraft("");
  };
  const commit = () => add(draft);

  return (
    <div
      className={cn(
        "flex min-h-11 w-full flex-wrap items-center gap-1.5 rounded-2xl border border-[var(--input)] bg-white/[0.03] px-2 py-1.5",
        "transition-[border-color,background-color,box-shadow] duration-200 hover:border-[var(--border-strong)]",
        "focus-within:border-[color-mix(in_oklch,var(--primary)_55%,transparent)] focus-within:bg-white/[0.05] focus-within:shadow-[0_0_0_4px_color-mix(in_oklch,var(--primary)_12%,transparent)]",
      )}
    >
      {value.map((tag) => (
        <span
          key={tag}
          className="flex h-7 items-center gap-1 rounded-xl pr-1 pl-2.5 font-display text-[13px] font-medium"
          style={{ color, background: `color-mix(in oklch, ${color} 14%, transparent)` }}
        >
          {tag}
          <button
            type="button"
            aria-label={`Remove ${tag}`}
            onClick={() => onChange(value.filter((v) => v !== tag))}
            className="grid size-5 place-items-center rounded-lg opacity-70 outline-none transition-opacity hover:opacity-100"
          >
            <X className="size-3.5" strokeWidth={2.4} />
          </button>
        </span>
      ))}
      <input
        id={id}
        value={draft}
        onChange={(e) => {
          const v = e.target.value;
          if (SPLIT.test(v)) add(v);
          else setDraft(v);
        }}
        onKeyDown={(e) => {
          if (composing(e)) return;
          if (e.key === "Enter") {
            e.preventDefault();
            commit();
          } else if (e.key === "Backspace" && !draft && value.length) {
            onChange(value.slice(0, -1));
          }
        }}
        onBlur={commit}
        className="h-7 min-w-24 flex-1 bg-transparent px-1.5 text-[15px] text-foreground outline-none"
      />
    </div>
  );
}
