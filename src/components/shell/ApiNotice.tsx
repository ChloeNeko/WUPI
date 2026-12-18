import { CloudOff, Settings, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/common/Button";
import { watchApiNotices, type ApiNotice as Notice } from "@/lib/api";

/** The same problem, once closed, stays quiet this long: every turn while it lasts would ask. */
const QUIET_MS = 10 * 60 * 1000;

/**
 * Narration meant for the online storyteller didn't reach it (src-tauri/src/ai/api.rs `notify`):
 * the connection check failed, or a turn's request was dropped. Says why in plain words, and
 * whether the local model wrote the turn instead or, with Local Backup off, nothing was written.
 */
export function ApiNotice({ onSettings }: { onSettings: () => void }) {
  const [notice, setNotice] = useState<Notice | null>(null);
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

  const close = () => {
    if (notice) quiet.current.set(notice.reason, Date.now() + QUIET_MS);
    setNotice(null);
  };

  useEffect(() => {
    if (!notice) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      e.preventDefault();
      if (notice) quiet.current.set(notice.reason, Date.now() + QUIET_MS);
      setNotice(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [notice]);

  if (!notice) return null;
  const title = notice.kind === "connect" ? "Couldn't Connect to the Online Storyteller" : "The Online Storyteller Didn't Answer";
  const what = notice.local
    ? notice.kind === "connect"
      ? "Your local model tells the story until it connects."
      : "Your local model wrote this turn instead."
    : "Nothing was written: Local Backup is off, so your local model doesn't step in.";
  const how = notice.local
    ? "Turn off Local Backup in Settings > Online to have turns fail instead of going to your local model."
    : "Turn on Local Backup in Settings > Online to have your local model step in.";

  return (
    <div className="fixed inset-0 z-[93] grid place-items-center bg-[oklch(0.1_0.012_295/60%)] p-8 backdrop-blur-sm" role="alertdialog" aria-modal="true" aria-label={title}>
      <div className="glass-strong page-enter relative flex w-[30rem] flex-col items-center rounded-[2rem] px-10 pt-9 pb-8 text-center">
        <Button variant="ghost" size="icon" className="absolute top-4 right-4" aria-label="Close" onClick={close}>
          <X />
        </Button>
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
          <Button
            variant="primary"
            autoFocus
            onClick={() => {
              close();
              onSettings();
            }}
          >
            <Settings />
            Online Settings
          </Button>
          <Button variant="glass" onClick={close}>
            OK
          </Button>
        </div>
        <p className="mt-4 max-w-sm text-[12.5px] leading-relaxed text-faint">{how}</p>
      </div>
    </div>
  );
}