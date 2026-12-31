import { Download, FolderOpen, LoaderCircle } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/common/Button";
import { Input } from "@/components/common/Field";
import { modelLink, pickModel } from "@/lib/app/setup";
import { cn } from "@/lib/utils";

/**
 * A local model of the player's own: a pasted link to one, or a .gguf file on this PC. `onFile`
 * runs once a file was chosen; `onLink` with a link to download. Shared by Settings > Local, the
 * setup and the 0.2.1 popup.
 */
export function CustomModel({ disabled, onFile, onLink, className }: { disabled: boolean; onFile: () => void; onLink: (link: string) => void; className?: string }) {
  const [link, setLink] = useState("");
  const [choosing, setChoosing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const choose = async () => {
    setChoosing(true);
    setError(null);
    try {
      if (await pickModel()) onFile();
    } catch (e) {
      const why = String(e);
      setError(why.charAt(0).toUpperCase() + why.slice(1));
    } finally {
      setChoosing(false);
    }
  };

  const send = () => {
    if (disabled || !link.trim()) return;
    if (!modelLink(link)) return setError("That link isn't to a .gguf file");
    setError(null);
    onLink(link.trim());
    setLink("");
  };

  return (
    <div className={className}>
      <div className="flex items-center gap-2.5">
        <div className="relative min-w-0 flex-1">
          <Input
            aria-label="Hugging Face Link"
            className={cn(link.trim() && "pr-12")}
            value={link}
            placeholder="Paste a Hugging Face Link"
            spellCheck={false}
            autoComplete="off"
            disabled={disabled}
            onChange={(e) => {
              setLink(e.target.value);
              setError(null);
            }}
            onKeyDown={(e) => {
              if (e.key !== "Enter") return;
              e.preventDefault();
              send();
            }}
          />
          {link.trim() && (
            <button
              type="button"
              aria-label="Download This Model"
              disabled={disabled}
              onClick={send}
              className="absolute top-1/2 right-1.5 grid size-8 -translate-y-1/2 place-items-center rounded-xl text-[var(--pastel-pink)] outline-none transition-colors hover:bg-white/[0.07] focus-visible:bg-white/[0.07]"
            >
              <Download className="size-[18px]" />
            </button>
          )}
        </div>
        <Button variant="glass" size="icon" className="size-11" aria-label="Choose a File on Your PC" disabled={disabled || choosing} onClick={() => void choose()}>
          {choosing ? <LoaderCircle className="animate-spin" /> : <FolderOpen />}
        </Button>
      </div>
      {error && <p className="mt-2 px-1 text-[13px] leading-relaxed text-destructive">{error}</p>}
    </div>
  );
}
