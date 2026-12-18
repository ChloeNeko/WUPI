import { openUrl } from "@tauri-apps/plugin-opener";
import { ExternalLink, LoaderCircle, RefreshCw, RotateCcw } from "lucide-react";
import { useEffect, useState } from "react";
import { Button } from "@/components/common/Button";
import { Input, Toggle } from "@/components/common/Field";
import { Segmented } from "@/components/common/Segmented";
import { KEY_PAGES } from "@/components/onboarding/Setup";
import { Light, Note, Reveal, Row, SliderRow, useSaved } from "@/components/settings/parts";
import {
  PROVIDERS,
  SAMPLERS,
  SAMPLER_DEFAULTS,
  apiStatus,
  checkApi,
  getApi,
  resolveThinking,
  setApi,
  thinkingChoices,
  type ApiConfig,
  type ApiStatus,
} from "@/lib/api";

const API_STATE: Record<ApiStatus["state"], { label: string; color: string }> = {
  off: { label: "Using Local Model", color: "var(--muted-foreground)" },
  checking: { label: "Connecting", color: "var(--pastel-butter)" },
  connected: { label: "Connected", color: "var(--pastel-mint)" },
  failed: { label: "Not Connected", color: "var(--destructive)" },
};

/**
 * The online storyteller: a provider, its key and the model, and whether it narrates. The local
 * model always keeps the tracking, and takes over narration whenever the storyteller can't
 * answer. Saves as you go and reconnects after a change.
 */
export function OnlineSection({ color }: { color: string }) {
  const [config, change] = useSaved<ApiConfig>(getApi, setApi);
  const [status, setStatus] = useState<ApiStatus | null>(null);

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

  if (!config) return <Note>Only in the WUPI App</Note>;

  const set = (patch: Partial<ApiConfig>) => change({ ...config, ...patch, tracking: false });
  const s = API_STATE[status?.state ?? "off"];
  const custom = config.provider === "custom";
  const keyPage = KEY_PAGES[config.provider];
  // What the connected model takes. Thinking and the sampler only show once that's known, and
  // only what it takes.
  const caps = status?.state === "connected" ? status.caps : null;
  const choices = caps ? thinkingChoices(caps.thinking) : [];
  const level = caps ? resolveThinking(config.thinking, caps.thinking) : null;
  const samplers = caps ? SAMPLERS.filter((p) => caps.params.includes(p.param)) : [];

  return (
    <>
      <Row label="Status">
        <Light color={s.color} label={s.label} pulse={status?.state === "checking"} />
        <Button variant="glass" size="icon" aria-label="Reconnect" disabled={status?.state === "checking"} onClick={checkApi}>
          {status?.state === "checking" ? <LoaderCircle className="animate-spin" /> : <RefreshCw />}
        </Button>
      </Row>
      {status?.state === "failed" && status.error && <Note error>{status.error}</Note>}
      <Row label="Provider">
        <Segmented
          value={config.provider}
          onChange={(provider) => set({ provider, baseUrl: PROVIDERS.find((p) => p.id === provider)?.url || config.baseUrl })}
          options={PROVIDERS.map((p) => ({ id: p.id, label: p.label, color }))}
        />
      </Row>
      <Row label="Address" dim={!custom}>
        {/* Each provider has its own address; only Custom takes one typed in. */}
        <Input
          className="max-w-md disabled:cursor-default disabled:opacity-45"
          aria-label="Address"
          value={config.baseUrl}
          disabled={!custom}
          placeholder="https://"
          spellCheck={false}
          onChange={(e) => set({ baseUrl: e.target.value })}
        />
      </Row>
      <Row label="API Key">
        <Input className="max-w-md" aria-label="API Key" type="password" value={config.key} placeholder="Paste Your Key" spellCheck={false} autoComplete="off" onChange={(e) => set({ key: e.target.value })} />
        {keyPage && (
          <Button variant="glass" size="icon" aria-label="Get a Key" onClick={() => void openUrl(keyPage).catch(() => window.open(keyPage, "_blank"))}>
            <ExternalLink />
          </Button>
        )}
      </Row>
      <Row label="Model">
        <Input className="max-w-md" aria-label="Model" value={config.model} placeholder="Model Name" spellCheck={false} onChange={(e) => set({ model: e.target.value })} />
      </Row>
      {/* Off, the local model tells the story too, with the key kept for later. */}
      <Row label="Narration">
        <Toggle label="Narration" checked={config.narration} onChange={(narration) => set({ narration })} />
      </Row>
      {/* When narration can't go online: the local model writes the turn, or nothing does. You're told either way. */}
      <Row label="Local Backup" dim={!config.narration}>
        <Toggle label="Local Backup" checked={config.localBackup} disabled={!config.narration} onChange={(localBackup) => set({ localBackup })} />
      </Row>
      {config.narration && (
        <Note>
          {config.localBackup
            ? "If the online storyteller can't answer, your local model writes the turn and you're told why."
            : "If the online storyteller can't answer, nothing is written and you're told why."}
        </Note>
      )}
      {(choices.length > 1 || samplers.length > 0) && (
        <Reveal label="Advanced">
          {choices.length > 1 && (
            <Row label="Thinking">
              <Segmented
                size="sm"
                value={choices.find((c) => c.level === level)?.id ?? choices[0].id}
                onChange={(thinking) => set({ thinking })}
                options={choices.map((c) => ({ id: c.id, label: c.label, color }))}
              />
            </Row>
          )}
          {samplers.map((p) => (
            <SliderRow key={p.param} label={p.label} value={config[p.key] as number} min={p.min} max={p.max} step={p.step} color={color} onChange={(v) => set({ [p.key]: v })} />
          ))}
          {samplers.length > 0 && (
            <Row label="Reset Sampler">
              <Button variant="glass" size="icon" aria-label="Reset Sampler" onClick={() => set(SAMPLER_DEFAULTS)}>
                <RotateCcw />
              </Button>
            </Row>
          )}
        </Reveal>
      )}
    </>
  );
}
