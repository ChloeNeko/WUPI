import { Check, Download, LoaderCircle, Moon, Power, RotateCcw, type LucideIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import paw from "@/assets/paw.png";
import { PawLogo } from "@/components/brand/PawLogo";
import { MenuDivider, MenuItem, PopMenu } from "@/components/common/Menu";
import { useDismiss } from "@/lib/hooks";
import { checkForUpdates, restart, shutdown, sleep } from "@/lib/system";

type UpdateState = "idle" | "checking" | "latest" | "available";

export function PawMenu() {
  const [open, setOpen] = useState(false);
  const [update, setUpdate] = useState<UpdateState>("idle");
  const rootRef = useRef<HTMLDivElement>(null);

  const close = useCallback(() => setOpen(false), []);
  useDismiss(rootRef, open, close);

  // Let "Up to Date" linger, then reset for next time.
  useEffect(() => {
    if (update !== "latest") return;
    const t = window.setTimeout(() => setUpdate("idle"), 4000);
    return () => window.clearTimeout(t);
  }, [update]);

  const runCheck = async () => {
    if (update === "checking") return;
    setUpdate("checking");
    const res = await checkForUpdates();
    setUpdate(res.available ? "available" : "latest");
  };

  const act = (fn: () => Promise<void>) => () => {
    setOpen(false);
    void fn();
  };

  const updateItem: Record<UpdateState, { icon: LucideIcon; label: string }> = {
    idle: { icon: Download, label: "Check for Updates" },
    checking: { icon: LoaderCircle, label: "Checking" },
    latest: { icon: Check, label: "Up to Date" },
    available: { icon: Download, label: "Update Available" },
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
        <PawLogo className="relative size-10" />
      </button>

      <PopMenu open={open} className="top-[calc(100%+8px)] left-0 w-60">
        <MenuItem icon={Moon} label="Sleep" color="var(--pastel-lavender)" onClick={act(sleep)} />
        <MenuItem icon={RotateCcw} label="Restart" color="var(--pastel-sky)" onClick={act(restart)} />
        <MenuItem icon={Power} label="Shutdown" color="var(--pastel-pink)" onClick={act(shutdown)} />

        <MenuDivider />

        <MenuItem
          icon={updateItem[update].icon}
          label={updateItem[update].label}
          color="var(--pastel-mint)"
          spin={update === "checking"}
          onClick={runCheck}
        />

        <p className="pt-1.5 pb-0.5 text-center font-display text-[9px] tracking-[0.16em] text-faint">WUPI {__APP_VERSION__}</p>
      </PopMenu>
    </div>
  );
}
