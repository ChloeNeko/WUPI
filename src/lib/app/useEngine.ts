import { useEffect, useState } from "react";
import { engineStatus, type EngineStatus } from "@/lib/story/narrator";

/**
 * Whether the local engine is up. The narrator model takes a little while to load when WUPI
 * starts, and after a crash it restarts by itself, so this keeps asking until it's ready.
 * Null outside the app, and until the first answer.
 */
export function useEngine(): EngineStatus | null {
  const [status, setStatus] = useState<EngineStatus | null>(null);
  useEffect(() => {
    let live = true;
    let timer = 0;
    const ask = async () => {
      const s = await engineStatus();
      if (!live) return;
      setStatus(s);
      if (s && s.narrator !== "ready") timer = window.setTimeout(ask, s.narrator === "starting" ? 1500 : 6000);
    };
    void ask();
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, []);
  return status;
}
