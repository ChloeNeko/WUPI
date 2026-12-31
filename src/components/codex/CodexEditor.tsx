import { Plus, Trash2 } from "lucide-react";
import { EditorShell } from "@/components/cards/EditorShell";
import { Assist } from "@/components/common/Assist";
import { Field, Input, Textarea } from "@/components/common/Field";
import { assistEntries, assistEntry } from "@/lib/cards/designer";
import { SectionTitle } from "@/components/common/Page";
import { TagInput } from "@/components/common/TagInput";
import { blankEntry, CODEX_META, type Codex, type CodexEntry } from "@/lib/cards/cards";
import { useEditing, useLibrary } from "@/lib/cards/library";

interface CodexEditorProps {
  initial: Codex;
  isNew: boolean;
  onClose: () => void;
}

export function CodexEditor({ initial, isNew, onClose }: CodexEditorProps) {
  const { codex: all, cards, players, saveCodex, deleteCodex } = useLibrary();
  const [editing, patch, changed] = useEditing(initial, isNew, all, onClose);
  const codex = editing ?? initial;
  const { icon, color } = CODEX_META;

  const patchEntry = (id: string, p: Partial<CodexEntry>) =>
    patch((c) => ({ entries: c.entries.map((e) => (e.id === id ? { ...e, ...p } : e)) }));
  const removeEntry = (id: string) => patch((c) => ({ entries: c.entries.filter((e) => e.id !== id) }));
  const addEntry = () => patch((c) => ({ entries: [...c.entries, blankEntry()] }));

  /* The Designer's wands: one entry written whole, or new entries the Codex is missing. The lore
     fits the cards and Player Cards it's attached to. */
  const attached = [
    ...cards.filter((c) => c.codex.includes(codex.id)).map((c) => ({ kind: c.kind, name: c.name })),
    ...players.filter((p) => (p.codex ?? []).includes(codex.id)).map((p) => ({ kind: "player", name: p.name })),
  ];
  const writeEntry = (id: string) => async (instructions: string) => {
    const before = codex.entries.find((e) => e.id === id);
    if (!before) return;
    const out = await assistEntry(codex.name, codex.entries, id, attached, instructions);
    const keywords = [...before.keywords, ...out.keywords.filter((k) => !before.keywords.some((b) => b.toLowerCase() === k.toLowerCase()))];
    patchEntry(id, { description: out.description || before.description, keywords });
    return () => patchEntry(id, { description: before.description, keywords: before.keywords });
  };
  const writeEntries = async (instructions: string) => {
    const made = (await assistEntries(codex.name, codex.entries, attached, instructions)).map((e) => ({ ...blankEntry(), ...e }));
    if (!made.length) throw new Error("no new entries came back");
    const ids = new Set(made.map((e) => e.id));
    // A lone empty entry (a new Codex's) gives way to them.
    patch((c) => ({ entries: [...c.entries.filter((e) => e.keywords.length || e.description.trim()), ...made] }));
    return () => patch((c) => ({ entries: c.entries.filter((e) => !ids.has(e.id)) }));
  };

  const save = () => {
    const entries = codex.entries.filter((e) => e.keywords.length > 0 || e.description.trim());
    saveCodex({ ...codex, name: codex.name.trim(), entries });
    onClose();
  };

  return (
    <EditorShell
      title={isNew ? "New Codex" : codex.name.trim() || "Codex"}
      icon={icon}
      color={color}
      canSave={codex.name.trim().length > 0}
      onSave={save}
      changed={changed}
      onBack={onClose}
      onDelete={
        isNew
          ? undefined
          : () => {
              deleteCodex(codex.id);
              onClose();
            }
      }
    >
      <div className="glass mb-10 rounded-[2rem] p-8">
        <Field label="Name" htmlFor="codex-name">
          <Input
            id="codex-name"
            value={codex.name}
            maxLength={80}
            onChange={(e) => patch({ name: e.target.value })}
            autoFocus={isNew}
          />
        </Field>
      </div>

      <SectionTitle action={<Assist label="Write New Entries" color={color} run={writeEntries} />}>Entries</SectionTitle>
      <div className="flex flex-col gap-4">
        {codex.entries.map((entry) => (
          <div key={entry.id} className="glass relative flex flex-col gap-5 rounded-[2rem] p-7">
            <button
              type="button"
              aria-label="Remove Entry"
              onClick={() => removeEntry(entry.id)}
              className="absolute top-5 right-5 grid size-9 place-items-center rounded-xl text-faint outline-none transition-colors hover:bg-white/[0.05] hover:text-destructive"
            >
              <Trash2 className="size-4" />
            </button>
            <Field label="Keywords" htmlFor={`kw-${entry.id}`}>
              <div className="pr-10">
                <TagInput
                  id={`kw-${entry.id}`}
                  value={entry.keywords}
                  onChange={(keywords) => patchEntry(entry.id, { keywords })}
                  color={color}
                />
              </div>
            </Field>
            <Field
              label="Description"
              htmlFor={`desc-${entry.id}`}
              action={<Assist label="Write Entry" color={color} align="right" run={writeEntry(entry.id)} />}
            >
              <Textarea
                id={`desc-${entry.id}`}
                className="min-h-28"
                value={entry.description}
                onChange={(e) => patchEntry(entry.id, { description: e.target.value })}
              />
            </Field>
          </div>
        ))}

        <button
          type="button"
          onClick={addEntry}
          aria-label="Add Entry"
          className="flex h-14 items-center justify-center rounded-[1.5rem] border border-dashed border-[var(--border-strong)] text-muted-foreground outline-none transition-colors hover:border-[color-mix(in_oklch,var(--pastel-mint)_50%,transparent)] hover:bg-white/[0.02] hover:text-[var(--pastel-mint)]"
        >
          <Plus className="size-5" strokeWidth={2.4} />
        </button>
      </div>
    </EditorShell>
  );
}
