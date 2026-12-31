import { Search, SearchX } from "lucide-react";
import { useMemo, useState, type CSSProperties } from "react";
import { CodexEditor } from "@/components/codex/CodexEditor";
import { BubblyPlus } from "@/components/common/BubblyPlus";
import { Input } from "@/components/common/Field";
import { ImportButton } from "@/components/common/ImportButton";
import { importLorebook } from "@/lib/cards/importers";
import { EmptyState, Page, PageHeader } from "@/components/common/Page";
import { blankCodex, CODEX_META, type Codex } from "@/lib/cards/cards";
import { useLibrary } from "@/lib/cards/library";
import { NAV_BY_ID } from "@/lib/app/nav";

function CodexTile({ codex, onClick }: { codex: Codex; onClick: () => void }) {
  const { icon: Icon, color } = CODEX_META;
  const keywords = [...new Set(codex.entries.flatMap((e) => e.keywords))];
  const shown = keywords.slice(0, 6);

  return (
    <button
      type="button"
      onClick={onClick}
      className="art-card glass group relative flex min-h-44 flex-col items-start gap-4 overflow-hidden rounded-3xl p-6 text-left outline-none"
      style={{ "--c": color } as CSSProperties}
    >
      <span
        aria-hidden
        className="absolute -top-12 -right-12 size-40 rounded-full opacity-20 blur-2xl transition-opacity duration-300 group-hover:opacity-40"
        style={{ background: color }}
      />
      <span
        className="relative grid size-11 place-items-center rounded-2xl border"
        style={{
          color,
          background: `color-mix(in oklch, ${color} 12%, transparent)`,
          borderColor: `color-mix(in oklch, ${color} 28%, transparent)`,
        }}
      >
        <Icon className="size-5" strokeWidth={1.9} />
      </span>
      <span className="relative w-full truncate font-display text-lg font-semibold tracking-wide">{codex.name || "Untitled"}</span>
      {shown.length > 0 && (
        <span className="relative flex flex-wrap gap-1.5">
          {shown.map((k) => (
            <span
              key={k}
              className="rounded-lg px-2 py-0.5 font-display text-xs font-medium"
              style={{ color, background: `color-mix(in oklch, ${color} 12%, transparent)` }}
            >
              {k}
            </span>
          ))}
          {keywords.length > shown.length && <span className="px-1 font-display text-xs text-faint">More</span>}
        </span>
      )}
    </button>
  );
}

export function CodexPage() {
  const nav = NAV_BY_ID.codex;
  const { ready, codex, saveCodex } = useLibrary();
  const [query, setQuery] = useState("");
  const [editing, setEditing] = useState<{ codex: Codex; isNew: boolean } | null>(null);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return codex;
    return codex.filter(
      (c) => c.name.toLowerCase().includes(q) || c.entries.some((e) => e.keywords.some((k) => k.toLowerCase().includes(q))),
    );
  }, [codex, query]);

  const searching = query.trim().length > 0;
  const newPlus = (size: number) => (
    <BubblyPlus
      aria-label="New Codex"
      color={nav.color}
      size={size}
      onClick={() => setEditing({ codex: blankCodex(), isNew: true })}
    />
  );

  if (editing) {
    return <CodexEditor initial={editing.codex} isNew={editing.isNew} onClose={() => setEditing(null)} />;
  }

  return (
    <Page>
      <PageHeader
        title={nav.label}
        icon={nav.icon}
        color={nav.color}
        actions={
          ready ? (
            <>
              {/* Lorebooks from other apps, or the lorebook inside a character card. */}
              <ImportButton
                label="Import Lorebooks"
                accept=".json,.png,application/json,image/png"
                done={(n) => `Imported ${n} ${n === 1 ? "Codex Entry" : "Codex Entries"}`}
                onFile={async (file) => {
                  const book = await importLorebook(file);
                  saveCodex(book);
                  return book.entries.length;
                }}
              />
              {(visible.length > 0 || searching) && newPlus(48)}
            </>
          ) : undefined
        }
      />

      <div className="relative mb-8 w-80">
        <Search className="pointer-events-none absolute top-1/2 left-4 size-4 -translate-y-1/2 text-faint" />
        <Input placeholder="Search Codex" value={query} onChange={(e) => setQuery(e.target.value)} className="h-10 pl-11 text-sm" />
      </div>

      {!ready ? null : visible.length === 0 ? (
        <>
          <EmptyState icon={searching ? SearchX : nav.icon} title={searching ? "No Matches" : "No Codex Yet"} color={nav.color} />
          {!searching && <div className="mt-7 flex justify-center">{newPlus(56)}</div>}
        </>
      ) : (
        <div className="grid grid-cols-3 gap-5 2xl:grid-cols-4">
          {visible.map((c) => (
            <CodexTile key={c.id} codex={c} onClick={() => setEditing({ codex: c, isNew: false })} />
          ))}
        </div>
      )}
    </Page>
  );
}
