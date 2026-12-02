import { Check, Download, FolderOpen, Link2, LoaderCircle, X } from "lucide-react";
import { useEffect, useState, type CSSProperties, type ReactNode } from "react";
import { Button } from "@/components/common/Button";
import { Input } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import {
  BACKENDS,
  bytes,
  cancelDownload,
  downloadEngine,
  downloadModel,
  pickModel,
  type Backend,
  type ModelKind,
  type Progress,
  type SetupItem,
  type SetupStatus,
} from "@/lib/setup";
import { cn } from "@/lib/utils";

function Row({ label, children, note }: { label: string; children: ReactNode; note?: ReactNode }) {
  return (
    <div className="border-b border-[var(--border)] py-4 last:border-b-0">
      <div className="flex min-h-10 items-center justify-between gap-6">
        <span className="shrink-0 font-display text-[15px] font-medium tracking-wide">{label}</span>
        <div className="flex min-w-0 flex-1 items-center justify-end gap-3">{children}</div>
      </div>
      {note}
    </div>
  );
}

/** The file's own name, without the folders. */
const fileName = (p: string | null) => (p ? (p.split(/[\\/]/).pop() ?? p) : "");

function Ready({ item, empty }: { item: SetupItem; empty: string }) {
  return item.ok ? (
    <span className="flex min-w-0 items-center gap-2 text-[14px] text-muted-foreground">
      <Check className="size-4 shrink-0 text-[var(--pastel-mint)]" strokeWidth={2.6} aria-hidden />
      <span className="truncate">{fileName(item.path)}</span>
      {item.size > 0 && <span className="shrink-0 text-faint">{bytes(item.size)}</span>}
    </span>
  ) : (
    <span className="truncate text-[14px] text-faint">{empty}</span>
  );
}

/** A download's bar and words, with its cancel. */
function Bar({ p, color, onCancel }: { p: Progress | null; color: string; onCancel: () => void }) {
  const pct = p && p.total > 0 ? Math.min(100, (p.done / p.total) * 100) : 0;
  const words = !p
    ? "Starting"
    : p.stage === "unpack"
      ? "Unpacking"
      : `${p.parts > 1 ? `Part ${p.part} of ${p.parts}, ` : ""}${p.total > 0 ? `${Math.floor(pct)}%, ${bytes(p.done)} of ${bytes(p.total)}` : bytes(p.done)}`;
  return (
    <div className="mt-3 flex items-center gap-3">
      <div className="setup-bar h-2 flex-1 overflow-hidden rounded-full" style={{ "--c": color } as CSSProperties}>
        <div className={cn("h-full rounded-full", p?.stage === "unpack" && "animate-pulse")} style={{ width: `${p?.stage === "unpack" ? 100 : pct}%` }} />
      </div>
      <span className="w-56 shrink-0 text-right text-[13px] tabular-nums text-muted-foreground">{words}</span>
      <Button variant="glass" size="icon" aria-label="Cancel Download" onClick={onCancel} disabled={p?.stage === "unpack"}>
        <X />
      </Button>
    </div>
  );
}

type Job = { what: "engine" | ModelKind; progress: Progress | null };

/**
 * The local model's three parts: the engine (llama.cpp, fetched for this PC's graphics card), the
 * story model and the memory model (picked from this PC, or fetched from a link). Used by the
 * first-run setup and Settings > Local. `onChanged` runs after a part was set, `onBusy` while a
 * download runs.
 */
export function LocalSetup({ color, status, onChanged, onBusy }: { color: string; status: SetupStatus; onChanged: () => void; onBusy?: (busy: boolean) => void }) {
  const [backend, setBackend] = useState<Backend>(status.gpu);
  const [job, setJob] = useState<Job | null>(null);
  const [errors, setErrors] = useState<Partial<Record<Job["what"], string>>>({});
  const [linking, setLinking] = useState<ModelKind | null>(null);
  const [link, setLink] = useState("");
  const busy = !!job;
  useEffect(() => onBusy?.(busy), [busy, onBusy]);

  const run = async (what: Job["what"], work: (on: (p: Progress) => void) => Promise<unknown>) => {
    if (job) return;
    setErrors((e) => ({ ...e, [what]: undefined }));
    setJob({ what, progress: null });
    try {
      await work((progress) => setJob({ what, progress }));
      setLinking(null);
      setLink("");
      onChanged();
    } catch (e) {
      const why = String(e);
      if (why !== "cancelled") setErrors((x) => ({ ...x, [what]: why.charAt(0).toUpperCase() + why.slice(1) }));
    } finally {
      setJob(null);
    }
  };

  const pick = async (kind: ModelKind) => {
    if (job) return;
    setErrors((e) => ({ ...e, [kind]: undefined }));
    try {
      if (await pickModel(kind)) onChanged();
    } catch (e) {
      const why = String(e);
      setErrors((x) => ({ ...x, [kind]: why.charAt(0).toUpperCase() + why.slice(1) }));
    }
  };

  const error = (what: Job["what"]) => errors[what] && <p className="mt-2 text-[13px] leading-relaxed text-destructive">{errors[what]}</p>;
  const bar = (what: Job["what"]) => job?.what === what && <Bar p={job.progress} color={color} onCancel={cancelDownload} />;

  const model = (kind: ModelKind, label: string, item: SetupItem, empty: string) => (
    <Row
      label={label}
      note={
        <>
          {linking === kind && job?.what !== kind && (
            <div className="mt-3 flex items-center gap-3">
              <Input
                aria-label={`${label} Link`}
                placeholder="Paste a Hugging Face Link to a .gguf File"
                spellCheck={false}
                value={link}
                autoFocus
                onChange={(e) => setLink(e.target.value)}
                onKeyDown={(e) => e.key === "Enter" && link.trim() && void run(kind, (on) => downloadModel(kind, link, on))}
              />
              <Button variant="glass" size="icon" aria-label={`Download ${label}`} disabled={!link.trim() || !!job} onClick={() => void run(kind, (on) => downloadModel(kind, link, on))}>
                <Download />
              </Button>
            </div>
          )}
          {bar(kind)}
          {error(kind)}
        </>
      }
    >
      <Ready item={item} empty={empty} />
      <Button variant="glass" size="icon" aria-label={`Choose ${label} File`} disabled={!!job} onClick={() => void pick(kind)}>
        <FolderOpen />
      </Button>
      <Button
        variant="glass"
        size="icon"
        aria-label={`Paste ${label} Link`}
        aria-pressed={linking === kind}
        disabled={!!job}
        className={linking === kind ? "text-foreground" : undefined}
        onClick={() => {
          setLinking((k) => (k === kind ? null : kind));
          setLink("");
        }}
      >
        <Link2 />
      </Button>
    </Row>
  );

  return (
    <>
      <Row
        label="Engine"
        note={
          <>
            {bar("engine")}
            {error("engine")}
          </>
        }
      >
        <Ready item={status.engine} empty="Not Downloaded" />
        <Segmented size="sm" value={backend} onChange={setBackend} options={BACKENDS.map((b) => ({ ...b, color, disabled: !!job }))} />
        <Button variant="glass" size="icon" aria-label="Download Engine" disabled={!!job} onClick={() => void run("engine", (on) => downloadEngine(backend, on))}>
          {job?.what === "engine" ? <LoaderCircle className="animate-spin" /> : <Download />}
        </Button>
      </Row>
      {model("narrator", "Story Model", status.narrator, "None Chosen")}
      {model("embed", "Memory Model", status.embed, "None Chosen")}
    </>
  );
}
