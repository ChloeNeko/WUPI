import { Import, LoaderCircle } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/common/Button";
import { ImportError } from "@/lib/cards/importers";

interface ImportButtonProps {
  /** What the button says to screen readers: "Import Cards". */
  label: string;
  /** File types the picker offers. */
  accept: string;
  /** Reads one file and brings it in. Returns how many things it made, for the note. Throws
   *  ImportError with the reason when the file can't be used. */
  onFile: (file: File) => Promise<number>;
  /** The note after a good import: "Imported 2 Cards". */
  done: (count: number) => string;
}

/**
 * The import icon beside a page's plus: opens a file picker (several files at once), brings each
 * one in, and says how it went in a short note that fades after a few seconds. Files can also be
 * dropped on it.
 */
export function ImportButton({ label, accept, onFile, done }: ImportButtonProps) {
  const input = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ text: string; bad: boolean } | null>(null);

  useEffect(() => {
    if (!note) return;
    const t = window.setTimeout(() => setNote(null), 5000);
    return () => window.clearTimeout(t);
  }, [note]);

  const take = async (files: File[]) => {
    if (!files.length || busy) return;
    setBusy(true);
    setNote(null);
    let made = 0;
    const failed: string[] = [];
    for (const f of files) {
      try {
        made += await onFile(f);
      } catch (e) {
        console.warn(`import of ${f.name} failed`, e);
        failed.push(e instanceof ImportError ? e.message : `${f.name} Couldn't Be Read`);
      }
    }
    setBusy(false);
    if (made && !failed.length) setNote({ text: done(made), bad: false });
    else if (made) setNote({ text: `${done(made)}, ${failed.length} Skipped`, bad: true });
    else setNote({ text: failed.length === 1 ? failed[0] : `None of Those Files Could Be Read`, bad: true });
  };

  return (
    <div className="flex items-center gap-3">
      {note && (
        <span className={note.bad ? "max-w-72 truncate text-[13px] text-destructive" : "max-w-72 truncate text-[13px] text-muted-foreground"} role="status">
          {note.text}
        </span>
      )}
      <Button
        variant="glass"
        size="icon-lg"
        aria-label={label}
        disabled={busy}
        onClick={() => input.current?.click()}
        onDragOver={(e) => e.preventDefault()}
        onDrop={(e) => {
          e.preventDefault();
          void take(Array.from(e.dataTransfer.files));
        }}
      >
        {busy ? <LoaderCircle className="animate-spin" /> : <Import />}
      </Button>
      <input
        ref={input}
        type="file"
        accept={accept}
        multiple
        hidden
        onChange={(e) => {
          const files = Array.from(e.target.files ?? []);
          e.target.value = "";
          void take(files);
        }}
      />
    </div>
  );
}
