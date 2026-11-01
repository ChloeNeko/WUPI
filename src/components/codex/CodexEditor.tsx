import { Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { EditorShell } from "@/components/cards/EditorShell";
import { Field, Input, Textarea } from "@/components/common/Field";
import { SectionTitle } from "@/components/common/Page";
import { TagInput } from "@/components/common/TagInput";
import { blankEntry, CODEX_META, type Codex, type CodexEntry } from "@/lib/cards";
import { useLibrary } from "@/lib/library";

interface CodexEditorProps {
  initial: Codex;
  isNew: boolean;
  onClose: () => void;
}

export function CodexEditor({ initial, isNew, onClose }: CodexEditorProps) {
  const { saveCodex, deleteCodex } = useLibrary();
  const [codex, setCodex] = useState<Codex>(initial);
  const { icon, color } = CODEX_META;

  const patchEntry = (id: string, p: Partial<CodexEntry>) =>
    setCodex((c) => ({ ...c, entries: c.entries.map((e) => (e.id === id ? { ...e, ...p } : e)) }));
  const removeEntry = (id: string) => setCodex((c) => ({ ...c, entries: c.entries.filter((e) => e.id !== id) }));
  const addEntry = () => setCodex((c) => ({ ...c, entries: [...c.entries, blankEntry()] }));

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
            onChange={(e) => setCodex((c) => ({ ...c, name: e.target.value }))}
            autoFocus={isNew}
          />
        </Field>
      </div>

      <SectionTitle>Entries</SectionTitle>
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
            <Field label="Description" htmlFor={`desc-${entry.id}`}>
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
