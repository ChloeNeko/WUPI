import { Cpu, CloudOff, Settings } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/common/Button";
import { STORYTELLER_CHANGED, pickProfile, watchApiNotices, type ApiNotice as Notice } from "@/lib/api";

/** The same problem, once answered, stays quiet this long: every turn while it lasts would ask. */
const QUIET_MS = 10 * 60 * 1000;

/** Asks the play screen to run the turn that failed again (ChatScreen listens). */
export const RETRY_TURN = "wupi:retry-turn";

/**
 * The online storyteller couldn't be reached after its tries (src-tauri/src/ai/api.rs `notify`):
 * the connection check failed, or a turn didn't get an answer. Says why in plain words, and asks
 * what to do: carry on with the local model (no profile in use; a turn that failed is written by
 * it at once), or go fix the connection in Settings > Online.
 */
export function ApiNotice({ onSettings }: { onSettings: () => void }) {
  const [notice, setNotice] = useState<Notice | null>(null);
  const [busy, setBusy] = useState(false);
  const seen = useRef(0);
  const quiet = useRef(new Map<string, number>());

  useEffect(
    () =>
      watchApiNotices((n) => {
        if (n.seq <= seen.current) return;
        seen.current = n.seq;
        if ((quiet.current.get(n.reason) ?? 0) > Date.now()) return;
        setNotice(n);
      }),
    [],
  );

  if (!notice) return null;

  const done = () => {
    quiet.current.set(notice.reason, Date.now() + QUIET_MS);
    setNotice(null);
  };

  const toLocal = async () => {
    setBusy(true);
    try {
      await pickProfile(null).catch(() => {});
      window.dispatchEvent(new Event(STORYTELLER_CHANGED));
      // A turn that wasn't written goes again, now on the local model.
      if (notice.kind === "turn" && !notice.local) window.dispatchEvent(new Event(RETRY_TURN));
    } finally {
      setBusy(false);
      done();
    }
  };

  const title = notice.kind === "connect" ? "Couldn't Connect to the Online Storyteller" : "The Online Storyteller Didn't Answer";
  const what =
    notice.kind === "connect"
      ? "Your local model tells the story until it connects."
      : notice.local
        ? "Your local model finished this turn."
        : "This turn wasn't written.";

  return (
    <div className="fixed inset-0 z-[93] grid place-items-center bg-[oklch(0.1_0.012_295/60%)] p-8 backdrop-blur-sm" role="alertdialog" aria-modal="true" aria-label={title}>
      <div className="glass-strong page-enter relative flex w-[30rem] flex-col items-center rounded-[2rem] px-10 pt-9 pb-8 text-center">
        <span className="grid size-14 place-items-center rounded-[1.3rem] bg-[color-mix(in_oklch,var(--destructive)_16%,transparent)]">
          <CloudOff className="size-7 text-destructive" strokeWidth={2.2} />
        </span>
        <p className="mt-4 font-display text-xl font-semibold tracking-wide">{title}</p>
        <p className="mt-3 text-[15px] leading-relaxed text-foreground/90">{notice.reason}</p>
        <p className="mt-2 text-[14px] leading-relaxed text-muted-foreground">{what}</p>
        {notice.detail && notice.detail !== notice.reason && (
          <p className="scroll-area mt-3 max-h-20 w-full overflow-y-auto rounded-xl bg-white/[0.04] px-3 py-2 text-left font-mono text-[11.5px] leading-relaxed break-words text-faint select-text">
            {notice.detail}
          </p>
        )}
        <div className="mt-6 flex gap-3">
          <Button variant="glass" disabled={busy} onClick={() => void toLocal()}>
            <Cpu />
            Use Local Model
          </Button>
          <Button
            variant="primary"
            autoFocus
            disabled={busy}
            onClick={() => {
              done();
              onSettings();
            }}
          >
            <Settings />
            Online Settings
          </Button>
        </div>
      </div>
    </div>
  );
}
