import { Check, Download, LoaderCircle, Moon, Power, RotateCcw, type LucideIcon } from "lucide-react";
import { useCallback, useRef, useState } from "react";
import paw from "@/assets/paw.png";
import { PawLogo } from "@/components/brand/PawLogo";
import { MenuDivider, MenuItem, PopMenu } from "@/components/common/Menu";
import { useDismiss } from "@/lib/hooks";
import { restart, shutdown, sleep } from "@/lib/app/system";
import { checkForUpdates, installUpdate, useUpdate, type UpdatePhase } from "@/lib/app/update";
import { cn } from "@/lib/utils";

export function PawMenu() {
  const [open, setOpen] = useState(false);
  const update = useUpdate();
  const rootRef = useRef<HTMLDivElement>(null);

  const close = useCallback(() => setOpen(false), []);
  useDismiss(rootRef, open, close);

  const act = (fn: () => Promise<void>) => () => {
    setOpen(false);
    void fn().catch(console.error);
  };

  const updateItem: Record<UpdatePhase, { icon: LucideIcon; label: string }> = {
    idle: { icon: Download, label: "Check for Updates" },
    checking: { icon: LoaderCircle, label: "Checking" },
    latest: { icon: Check, label: "Up to Date" },
    // Set to install on closing, it can still be installed right now from here.
    available: { icon: Download, label: update.onClose ? `Install ${update.version ?? "the Update"} Now` : `Update to ${update.version ?? "the New Version"}` },
    downloading: { icon: LoaderCircle, label: "Updating" },
    installing: { icon: LoaderCircle, label: "Updating" },
    failed: { icon: Download, label: "Try the Update Again" },
  };
  const item = updateItem[update.phase];
  const busy = update.phase === "checking" || update.phase === "downloading" || update.phase === "installing";

  const runUpdate = () => {
    if (busy) return;
    if (update.phase === "available" || update.phase === "failed") {
      setOpen(false);
      void installUpdate();
    } else {
      void checkForUpdates(false);
    }
  };

  return (
    <div ref={rootRef} className="fixed top-3 left-4 z-50">
      <button
        type="button"
        aria-label="WUPI Menu"
        aria-expanded={open}
        data-open={open}
        onClick={() => setOpen((o) => !o)}
        className="paw-button relative grid size-12 place-items-center rounded-2xl outline-none"
      >
        {/* Magenta glow in the paw's own shape, pre blurred so hover only fades opacity */}
        <span
          aria-hidden
          className="paw-glow absolute inset-0 m-auto size-10"
          style={{ maskImage: `url(${paw})`, WebkitMaskImage: `url(${paw})` }}
        />
        {/* It waves while its bubble is out (UpdateAlert). */}
        <PawLogo className={cn("relative size-10", update.alert && "paw-wave")} />
        {/* A new version is waiting: a small mint light on the paw. */}
        {update.phase === "available" && (
          <span className="absolute top-1 right-1 size-2.5 animate-pulse rounded-full bg-[var(--pastel-mint)] shadow-[0_0_10px_var(--pastel-mint)]" aria-hidden />
        )}
      </button>

      <PopMenu open={open} className="top-[calc(100%+8px)] left-0 w-60">
        <MenuItem icon={Moon} label="Sleep" color="var(--pastel-lavender)" onClick={act(sleep)} />
        <MenuItem icon={RotateCcw} label="Restart" color="var(--pastel-sky)" onClick={act(restart)} />
        <MenuItem icon={Power} label="Shutdown" color="var(--pastel-pink)" onClick={act(shutdown)} />

        <MenuDivider />

        <MenuItem icon={item.icon} label={item.label} color="var(--pastel-mint)" spin={busy} onClick={runUpdate} />

        <p className="pt-1.5 pb-0.5 text-center font-display text-[9px] tracking-[0.16em] text-faint">WUPI {__APP_VERSION__}</p>
      </PopMenu>
    </div>
  );
}
