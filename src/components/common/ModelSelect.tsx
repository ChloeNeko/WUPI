import { Check, ChevronDown, LoaderCircle, RefreshCw, Search } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listModels, type ModelInfo, type Provider } from "@/lib/app/api";
import { cn } from "@/lib/utils";

/**
 * The online model, picked from the list the connected API gives (its `/models`), like other AI
 * apps do. The list is asked for with the address and key on screen, again a moment after either
 * changes, and can be searched, since providers list hundreds. A model saved before that isn't in
 * the list stays shown, so nothing changes until another is picked.
 */
export function ModelSelect({
  value,
  onChange,
  baseUrl,
  apiKey,
  provider,
  color = "var(--primary)",
  className,
}: {
  value: string;
  onChange: (id: string) => void;
  baseUrl: string;
  apiKey: string;
  provider: Provider;
  color?: string;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const [models, setModels] = useState<ModelInfo[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const box = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const asked = useRef(0);

  const load = useCallback(async () => {
    const n = ++asked.current;
    if (!baseUrl.trim() || !apiKey.trim()) {
      setModels(null);
      setError(null);
      setLoading(false);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const list = await listModels(baseUrl, apiKey, provider);
      if (n === asked.current) setModels(list);
    } catch (e) {
      if (n === asked.current) {
        setModels(null);
        setError(String(e));
      }
    } finally {
      if (n === asked.current) setLoading(false);
    }
  }, [baseUrl, apiKey, provider]);

  // A moment after the address or key stops changing, so typing a key doesn't ask on every letter.
  useEffect(() => {
    const t = window.setTimeout(() => void load(), 600);
    return () => window.clearTimeout(t);
  }, [load]);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    window.setTimeout(() => search.current?.focus(), 30);
    const away = (e: PointerEvent) => {
      if (!box.current?.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setOpen(false);
      }
    };
    window.addEventListener("pointerdown", away);
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("pointerdown", away);
      window.removeEventListener("keydown", key);
    };
  }, [open]);

  const current = models?.find((m) => m.id === value);
  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!models) return [];
    return q ? models.filter((m) => m.id.toLowerCase().includes(q) || m.name.toLowerCase().includes(q)) : models;
  }, [models, query]);

  const pick = (id: string) => {
    onChange(id);
    setOpen(false);
  };

  const label = current?.name ?? (value.trim() || (loading ? "Finding Models" : "Choose a Model"));
  const waiting = !baseUrl.trim() || !apiKey.trim();

  return (
    <div ref={box} className={cn("relative w-full max-w-md", className)}>
      <button
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label="Model"
        disabled={waiting}
        onClick={() => setOpen((o) => !o)}
        className="glass flex h-11 w-full items-center justify-between gap-3 rounded-2xl px-4 font-display text-[14px] font-medium tracking-wide text-foreground/90 outline-none transition-colors hover:text-foreground disabled:cursor-default disabled:opacity-45"
      >
        <span className={cn("min-w-0 truncate", !value.trim() && "text-muted-foreground")}>{waiting ? "Paste Your Key First" : label}</span>
        {loading ? (
          <LoaderCircle className="size-4 shrink-0 animate-spin text-muted-foreground" />
        ) : (
          <ChevronDown className={cn("size-4 shrink-0 text-muted-foreground transition-transform duration-300", open && "rotate-180")} strokeWidth={2.2} />
        )}
      </button>
      <div
        data-open={open}
        inert={!open}
        className="pop-menu glass-strong absolute top-[calc(100%+8px)] right-0 left-0 z-50 flex flex-col rounded-3xl p-1.5"
        style={{ transformOrigin: "50% 0" }}
      >
        <div className="flex items-center gap-2 px-2 pt-1 pb-1.5">
          <Search className="size-4 shrink-0 text-muted-foreground" strokeWidth={2.2} />
          <input
            ref={search}
            aria-label="Search Models"
            value={query}
            placeholder={models ? `Search ${models.length} Models` : "Search Models"}
            spellCheck={false}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Enter") return;
              if (shown.length > 0) pick(shown[0].id);
              else if (error && query.trim()) pick(query.trim());
            }}
            className="h-9 min-w-0 flex-1 bg-transparent font-display text-[14px] tracking-wide outline-none placeholder:text-faint"
          />
          <button
            type="button"
            aria-label="Refresh Models"
            disabled={loading}
            onClick={() => void load()}
            className="grid size-8 shrink-0 place-items-center rounded-xl text-muted-foreground outline-none transition-colors hover:bg-white/[0.06] hover:text-foreground"
          >
            {loading ? <LoaderCircle className="size-4 animate-spin" /> : <RefreshCw className="size-4" strokeWidth={2.2} />}
          </button>
        </div>
        <div role="listbox" aria-label="Model" className="scroll-area max-h-80 overflow-y-auto">
          {error && <p className="px-3 py-2 text-[13px] leading-relaxed text-destructive">{error}</p>}
          {/* An address with no model list isn't a dead end: the name typed in the search goes. */}
          {error && query.trim() && (
            <button
              type="button"
              role="option"
              aria-selected={false}
              onClick={() => pick(query.trim())}
              className="flex h-10 w-full items-center rounded-2xl px-3 text-left font-display text-[14px] font-medium tracking-wide text-muted-foreground outline-none transition-colors hover:bg-white/[0.06] hover:text-foreground"
            >
              Use {query.trim()}
            </button>
          )}
          {shown.map((m) => {
            const on = m.id === value;
            return (
              <button
                key={m.id}
                type="button"
                role="option"
                aria-selected={on}
                onClick={() => pick(m.id)}
                className={cn(
                  "flex min-h-10 w-full items-center justify-between gap-3 rounded-2xl px-3 py-1.5 text-left outline-none transition-colors",
                  on ? "text-foreground" : "text-muted-foreground hover:bg-white/[0.06] hover:text-foreground focus-visible:bg-white/[0.06]",
                )}
                style={on ? { background: `color-mix(in oklch, ${color} 12%, transparent)` } : undefined}
              >
                <span className="min-w-0">
                  <span className="block truncate font-display text-[14px] font-medium tracking-wide">{m.name}</span>
                  {m.name !== m.id && <span className="block truncate text-[12px] text-faint">{m.id}</span>}
                </span>
                {on && <Check className="size-4 shrink-0" style={{ color }} strokeWidth={2.6} />}
              </button>
            );
          })}
          {models && shown.length === 0 && <p className="px-3 py-2 text-[13px] text-muted-foreground">No Models Match</p>}
        </div>
      </div>
    </div>
  );
}
