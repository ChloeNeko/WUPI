import { X } from "lucide-react";
import { useRef, useState } from "react";
import { MenuItem, PopMenu } from "@/components/common/Menu";
import { CODEX_META } from "@/lib/cards/cards";
import { useLibrary } from "@/lib/cards/library";
import { cn } from "@/lib/utils";

interface CodexPickerProps {
  id?: string;
  value: string[];
  onChange: (ids: string[]) => void;
}

/**
 * Works like the keyword box, but you can only pick Codex you've already made.
 * Typing searches them; whatever doesn't match is thrown away.
 */
export function CodexPicker({ id, value, onChange }: CodexPickerProps) {
  const { codex } = useLibrary();
  const [query, setQuery] = useState("");
  const [focused, setFocused] = useState(false);
  const [hi, setHi] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const { icon: Icon, color } = CODEX_META;

  const attached = value.map((v) => codex.find((c) => c.id === v)).filter((c) => c !== undefined);
  const q = query.trim().toLowerCase();
  const matches = codex.filter((c) => !value.includes(c.id) && (!q || c.name.toLowerCase().includes(q))).slice(0, 8);
  const open = focused && (q.length > 0 || codex.length === 0 || matches.length > 0);
  const active = Math.min(hi, Math.max(matches.length - 1, 0));

  const pick = (cid: string) => {
    onChange([...value, cid]);
    setQuery("");
    setHi(0);
    inputRef.current?.focus();
  };

  return (
    <div className="relative">
      <div
        onClick={() => inputRef.current?.focus()}
        className={cn(
          "flex min-h-11 w-full cursor-text flex-wrap items-center gap-1.5 rounded-2xl border border-[var(--input)] bg-white/[0.03] px-2 py-1.5",
          "transition-[border-color,background-color,box-shadow] duration-200 hover:border-[var(--border-strong)]",
          "focus-within:border-[color-mix(in_oklch,var(--primary)_55%,transparent)] focus-within:bg-white/[0.05] focus-within:shadow-[0_0_0_4px_color-mix(in_oklch,var(--primary)_12%,transparent)]",
        )}
      >
        {attached.map((c) => (
          <span
            key={c.id}
            className="flex h-7 items-center gap-1.5 rounded-xl pr-1 pl-2 font-display text-[13px] font-medium"
            style={{ color, background: `color-mix(in oklch, ${color} 14%, transparent)` }}
          >
            <Icon className="size-3.5" strokeWidth={2.2} />
            {c.name || "Untitled"}
            <button
              type="button"
              aria-label={`Remove ${c.name}`}
              onClick={(e) => {
                e.stopPropagation();
                onChange(value.filter((v) => v !== c.id));
              }}
              className="grid size-5 place-items-center rounded-lg opacity-70 outline-none transition-opacity hover:opacity-100"
            >
              <X className="size-3.5" strokeWidth={2.4} />
            </button>
          </span>
        ))}
        <input
          id={id}
          ref={inputRef}
          value={query}
          autoComplete="off"
          onFocus={() => setFocused(true)}
          onBlur={() => {
            setFocused(false);
            setQuery("");
          }}
          onChange={(e) => {
            setQuery(e.target.value);
            setHi(0);
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown") {
              e.preventDefault();
              setHi((h) => Math.min(h + 1, matches.length - 1));
            } else if (e.key === "ArrowUp") {
              e.preventDefault();
              setHi((h) => Math.max(h - 1, 0));
            } else if (e.key === "Enter") {
              e.preventDefault();
              if (matches[active]) pick(matches[active].id);
            } else if (e.key === "Backspace" && !query && value.length) {
              onChange(value.slice(0, -1));
            } else if (e.key === "Escape") {
              e.preventDefault();
              inputRef.current?.blur();
            }
          }}
          className="h-7 min-w-24 flex-1 bg-transparent px-1.5 text-[15px] text-foreground outline-none"
        />
      </div>

      {/* mousedown is swallowed so picking doesn't blur the input first */}
      <div onMouseDown={(e) => e.preventDefault()}>
        <PopMenu open={open} className="top-[calc(100%+6px)] left-0 max-h-72 w-full overflow-y-auto scroll-area">
          {matches.length === 0 ? (
            <p className="px-3 py-3 font-display text-sm text-faint">{codex.length === 0 ? "No Codex Yet" : "No Matches"}</p>
          ) : (
            matches.map((c, i) => (
              <MenuItem
                key={c.id}
                icon={Icon}
                label={c.name || "Untitled"}
                color={color}
                selected={i === active}
                onClick={() => pick(c.id)}
              />
            ))
          )}
        </PopMenu>
      </div>
    </div>
  );
}
