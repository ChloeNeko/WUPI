import { Download, LoaderCircle, Power, X } from "lucide-react";
import { useEffect, useState } from "react";
import { PawLogo } from "@/components/brand/PawLogo";
import { Button } from "@/components/common/Button";
import { usePrefs } from "@/lib/app/prefs";
import { dismissPrompt, installOnClose, installUpdate, useUpdate } from "@/lib/app/update";

/**
 * A new version found at launch, with updates set to Ask Before Update: install it now (WUPI
 * closes and opens again on it), have it installed when WUPI closes, or never ask again (Update
 * Automatically from then on; Settings > About changes it back). Set to Update Automatically, it
 * installs at launch without asking and WUPI opens again on it. Opened from the bubble beside the
 * paw (UpdateAlert) it always asks. Closing the popup leaves the update in the paw menu.
 */
export function UpdatePrompt() {
  const u = useUpdate();
  const { prefs, setPrefs } = usePrefs();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const asking = u.asking && u.phase === "available";
  const ask = prefs.updateMode === "ask" || u.chosen;

  const later = async (forGood: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await installOnClose();
      if (forGood) setPrefs({ updateMode: "auto" });
    } catch (e) {
      const why = String(e);
      setError(why.charAt(0).toUpperCase() + why.slice(1));
    } finally {
      setBusy(false);
    }
  };

  // Update Automatically: it goes in right away at launch, the way Discord does, and WUPI opens
  // again on the new version a few seconds later (shell/Updating shows it). Left for closing,
  // it never felt automatic: both updates in Chloe's logs were installed by hand from the paw
  // menu before WUPI was ever closed (Dec 2026).
  useEffect(() => {
    if (!asking || ask) return;
    if (prefs.updateMode === "auto") void installUpdate();
    // Set to update by hand, but looked for before the saved Settings were read: it waits.
    else dismissPrompt();
  }, [asking, ask, prefs.updateMode]);

  useEffect(() => {
    if (!asking || !ask) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      dismissPrompt();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [asking, ask]);

  if (!asking || !ask) return null;
  // The release's own notes, when they say more than its name.
  const notes = u.notes.trim() && u.notes.trim() !== `WUPI ${u.version}` ? u.notes.trim() : "";

  return (
    <div className="fixed inset-0 z-[94] grid place-items-center bg-[oklch(0.1_0.012_295/70%)] p-8 backdrop-blur-md" role="alertdialog" aria-modal="true" aria-label="A New Version of WUPI">
      <div className="glass-strong page-enter relative flex w-[30rem] flex-col items-center rounded-[2rem] px-10 pt-10 pb-8 text-center">
        <Button variant="ghost" size="icon" className="absolute top-4 right-4" aria-label="Not Now" disabled={busy} onClick={dismissPrompt}>
          <X />
        </Button>
        <PawLogo className="update-bob size-16" />
        <p className="mt-4 font-display text-2xl font-semibold tracking-wide">A New WUPI Is Here</p>
        <p className="mt-1 font-display text-[13px] tracking-[0.14em] text-faint">
          {__APP_VERSION__} → {u.version}
        </p>
        {notes && <p className="scroll-area mt-4 max-h-32 overflow-y-auto text-[14px] leading-relaxed whitespace-pre-line text-muted-foreground">{notes}</p>}

        <div className="mt-7 flex gap-10">
          <div className="flex flex-col items-center gap-2">
            <Button variant="primary" size="icon-lg" className="size-14 rounded-[1.3rem] [&_svg]:!size-6" aria-label="Install Now" disabled={busy} onClick={() => void installUpdate()} autoFocus>
              <Download />
            </Button>
            <span className="font-display text-[13px] font-medium tracking-wide">Install Now</span>
          </div>
          <div className="flex flex-col items-center gap-2">
            <Button variant="glass" size="icon-lg" className="size-14 rounded-[1.3rem] [&_svg]:!size-6" aria-label="When I Close WUPI" disabled={busy} onClick={() => void later(false)}>
              {busy ? <LoaderCircle className="animate-spin" /> : <Power />}
            </Button>
            <span className="font-display text-[13px] font-medium tracking-wide text-muted-foreground">When I Close WUPI</span>
          </div>
        </div>

        <p className="mt-5 min-h-5 max-w-sm text-[12.5px] leading-relaxed text-faint">
          {error ? <span className="text-destructive">{error}</span> : "Install Now restarts WUPI. Otherwise it installs when you shut WUPI down or restart it."}
        </p>
        {prefs.updateMode === "ask" && (
          <button type="button" className="setup-link mt-2" disabled={busy} onClick={() => void later(true)}>
            Don't Ask Again
          </button>
        )}
      </div>
    </div>
  );
}
