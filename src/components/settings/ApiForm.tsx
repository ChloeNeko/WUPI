import { Eye, EyeOff, LoaderCircle, RefreshCw, RotateCcw } from "lucide-react";
import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { Button } from "@/components/common/Button";
import { Input, Toggle } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { PROVIDERS, SAMPLERS, SAMPLER_DEFAULTS, THINKING, apiStatus, checkApi, getApi, setApi, type ApiConfig, type ApiStatus } from "@/lib/api";
import { cn } from "@/lib/utils";

function Row({ label, dim, children }: { label: string; dim?: boolean; children: ReactNode }) {
  return (
    <div className="flex min-h-16 items-center justify-between gap-6 border-b border-[var(--border)] py-4 last:border-b-0">
      <span className={cn("shrink-0 font-display text-[15px] font-medium tracking-wide transition-opacity duration-300", dim && "opacity-40")}>{label}</span>
      <div className="flex min-w-0 flex-1 items-center justify-end gap-3">{children}</div>
    </div>
  );
}

/** Two decimals at most, no trailing zeros: 1, 0.95, 64. */
const shown = (n: number) => String(Math.round(n * 100) / 100);

const STATE: Record<ApiStatus["state"], { label: string; color: string }> = {
  off: { label: "Using Local Model", color: "var(--muted-foreground)" },
  checking: { label: "Connecting", color: "var(--pastel-butter)" },
  connected: { label: "Connected", color: "var(--pastel-mint)" },
  failed: { label: "Not Connected", color: "var(--destructive)" },
};

/** The online model for narration and tracking. Saves as you go and reconnects after a change. */
export function ApiForm({ color }: { color: string }) {
  const [config, setConfig] = useState<ApiConfig | null>(null);
  const [status, setStatus] = useState<ApiStatus | null>(null);
  const [showKey, setShowKey] = useState(false);
  // The settings as loaded aren't a change, so they aren't saved back.
  const fresh = useRef(true);
  // A change still waiting to be saved.
  const pending = useRef<ApiConfig | null>(null);

  useEffect(() => {
    void getApi().then(setConfig);
  }, []);

  // Saved a moment after the last change, so typing a key doesn't reconnect on every letter.
  useEffect(() => {
    if (!config) return;
    if (fresh.current) {
      fresh.current = false;
      return;
    }
    pending.current = config;
    const t = window.setTimeout(() => {
      pending.current = null;
      void setApi(config).catch(() => {});
    }, 600);
    return () => window.clearTimeout(t);
  }, [config]);

  // Leaving Settings right after a change still saves it.
  useEffect(
    () => () => {
      if (pending.current) void setApi(pending.current).catch(() => {});
    },
    [],
  );

  useEffect(() => {
    let live = true;
    const poll = () => void apiStatus().then((s) => live && setStatus(s));
    poll();
    const t = window.setInterval(poll, 1500);
    return () => {
      live = false;
      window.clearInterval(t);
    };
  }, []);

  if (!config) {
    return (
      <div className="grid min-h-72 place-items-center">
        <p className="font-display text-lg font-medium tracking-wide text-muted-foreground">Only in the WUPI App</p>
      </div>
    );
  }

  const set = (patch: Partial<ApiConfig>) => setConfig({ ...config, ...patch });
  const s = STATE[status?.state ?? "off"];
  // What the connected model takes. Until that's known, everything optional is grayed out.
  const caps = status?.caps ?? null;
  const takes = (param: string) => !!caps?.params.includes(param);
  const thinkingOk = (id: string) => id === "default" || !!caps?.thinking.includes(id as never);
  const thinking = thinkingOk(config.thinking) ? config.thinking : "default";

  return (
    <>
      <Row label="Status">
        <span className="flex items-center gap-2 font-display text-[14px] font-medium tracking-wide" style={{ color: s.color }}>
          <span className={cn("size-2 rounded-full", status?.state === "checking" && "animate-pulse")} style={{ background: s.color, boxShadow: `0 0 10px ${s.color}` }} />
          {s.label}
        </span>
        <Button variant="glass" size="icon" aria-label="Reconnect" disabled={status?.state === "checking"} onClick={checkApi}>
          {status?.state === "checking" ? <LoaderCircle className="animate-spin" /> : <RefreshCw />}
        </Button>
      </Row>
      {status?.state === "failed" && status.error && <p className="border-b border-[var(--border)] py-4 text-sm leading-relaxed break-words text-destructive">{status.error}</p>}
      <Row label="Provider">
        <Segmented
          value={config.provider}
          onChange={(provider) => set({ provider, baseUrl: PROVIDERS.find((p) => p.id === provider)?.url || config.baseUrl })}
          options={PROVIDERS.map((p) => ({ id: p.id, label: p.label, color }))}
        />
      </Row>
      <Row label="Address">
        <Input className="max-w-md" aria-label="Address" value={config.baseUrl} spellCheck={false} onChange={(e) => set({ baseUrl: e.target.value, provider: "custom" })} />
      </Row>
      <Row label="API Key">
        <Input
          className="max-w-md"
          aria-label="API Key"
          type={showKey ? "text" : "password"}
          value={config.key}
          placeholder="Paste Your Key"
          spellCheck={false}
          autoComplete="off"
          onChange={(e) => set({ key: e.target.value })}
        />
        <Button variant="glass" size="icon" aria-label={showKey ? "Hide Key" : "Show Key"} onClick={() => setShowKey((v) => !v)}>
          {showKey ? <EyeOff /> : <Eye />}
        </Button>
      </Row>
      <Row label="Model">
        <Input className="max-w-md" aria-label="Model" value={config.model} placeholder="Model Name" spellCheck={false} onChange={(e) => set({ model: e.target.value })} />
      </Row>
      <Row label="Narration">
        <Toggle label="Narration" checked={config.narration} onChange={(narration) => set({ narration })} />
      </Row>
      <Row label="Tracking">
        <Toggle label="Tracking" checked={config.tracking} onChange={(tracking) => set({ tracking })} />
      </Row>
      <Row label="Thinking" dim={!caps?.thinking.length}>
        <Segmented
          size="sm"
          value={thinking}
          onChange={(t) => set({ thinking: t })}
          options={THINKING.map((t) => ({ id: t.id, label: t.label, color, disabled: !thinkingOk(t.id) }))}
        />
      </Row>
      {SAMPLERS.map((p) => {
        const on = takes(p.param);
        const value = config[p.key] as number;
        return (
          <Row key={p.param} label={p.label} dim={!on}>
            <input
              type="range"
              aria-label={p.label}
              className={cn("zoom-slider w-full max-w-xs transition-opacity duration-300", !on && "pointer-events-none opacity-30")}
              style={{ "--c": color } as CSSProperties}
              min={p.min}
              max={p.max}
              step={p.step}
              value={value}
              disabled={!on}
              onChange={(e) => set({ [p.key]: Number(e.target.value) })}
            />
            <span className={cn("w-12 text-right font-display text-[14px] font-medium tabular-nums tracking-wide text-muted-foreground", !on && "opacity-40")}>{shown(value)}</span>
          </Row>
        );
      })}
      <Row label="Reset Sampler">
        <Button variant="glass" size="icon" aria-label="Reset Sampler" onClick={() => set(SAMPLER_DEFAULTS)}>
          <RotateCcw />
        </Button>
      </Row>
    </>
  );
}
