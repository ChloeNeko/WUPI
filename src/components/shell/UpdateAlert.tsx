import { X } from "lucide-react";
import { useEffect, useRef } from "react";
import { usePrefs } from "@/lib/app/prefs";
import { ALERT_PREVIEW, dismissAlert, lookForUpdate, openUpdate, useUpdate } from "@/lib/app/update";

/** How often a new version is looked for while WUPI is open. */
const EVERY = 30 * 60 * 1000;
/** How long the bubble stays, counted only while WUPI is the window in use. */
const STAYS = 20;

/**
 * A new WUPI came out while this one is open: the paw says so in a little bubble beside it. A click
 * opens the choice of when to install it (UpdatePrompt); the X, or a while without either, puts
 * the bubble away, and the paw keeps its mint light. Each version gets one bubble. The bell in
 * Settings > About turns them off, and then nothing is looked for either.
 */
export function UpdateAlert() {
  const u = useUpdate();
  const { prefs } = usePrefs();
  const on = prefs.updateAlerts;
  // The launch check doesn't run with updates set to manual, so the first look is soon.
  const manual = prefs.updateMode === "manual";
  const hovered = useRef(false);

  useEffect(() => {
    if (!on) return;
    const every = window.setInterval(() => void lookForUpdate(), EVERY);
    const first = manual || ALERT_PREVIEW ? window.setTimeout(() => void lookForUpdate(), ALERT_PREVIEW ? 800 : 20_000) : 0;
    return () => {
      window.clearInterval(every);
      window.clearTimeout(first);
    };
  }, [on, manual]);

  const shown = on && u.alert && u.phase === "available";
  useEffect(() => {
    if (!shown) return;
    hovered.current = false;
    let seconds = 0;
    const t = window.setInterval(() => {
      if (!document.hasFocus() || hovered.current) return;
      if (++seconds >= STAYS) dismissAlert();
    }, 1000);
    return () => window.clearInterval(t);
  }, [shown]);

  if (!shown) return null;
  return (
    <div
      className="update-alert fixed top-3.5 left-[4.9rem] z-[60] flex h-11 items-center gap-1 rounded-2xl pr-1.5 pl-4"
      role="status"
      onPointerEnter={() => (hovered.current = true)}
      onPointerLeave={() => (hovered.current = false)}
    >
      <button type="button" className="h-full font-display text-[14px] font-medium tracking-wide outline-none" onClick={openUpdate}>
        Psst! WUPI <span className="text-[var(--pastel-pink)]">{u.version}</span> is here!
      </button>
      <button type="button" aria-label="Not Now" className="grid size-7 place-items-center rounded-xl text-muted-foreground outline-none transition-colors hover:bg-white/[0.07] hover:text-foreground" onClick={dismissAlert}>
        <X className="size-3.5" strokeWidth={2.4} />
      </button>
    </div>
  );
}
