import { openUrl } from "@tauri-apps/plugin-opener";
import { ExternalLink, LoaderCircle, RefreshCw, RotateCcw, Trash2 } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { BubblyPlus } from "@/components/common/BubblyPlus";
import { Button } from "@/components/common/Button";
import { Input } from "@/components/common/Field";
import { ModelSelect } from "@/components/common/ModelSelect";
import { Segmented } from "@/components/common/Segmented";
import { Select } from "@/components/common/Select";
import { KEY_PAGES } from "@/components/onboarding/Setup";
import { ConfirmButton, Light, Note, Reveal, Row, SliderRow } from "@/components/settings/parts";
import {
  PROVIDERS,
  SAMPLERS,
  SAMPLER_DEFAULTS,
  apiStatus,
  checkApi,
  deleteProfile,
  getApi,
  getProfiles,
  pickProfile,
  resolveThinking,
  setApi,
  thinkingChoices,
  type ApiConfig,
  type ApiProfiles,
  type ApiStatus,
  type Provider,
} from "@/lib/api";

const API_STATE: Record<ApiStatus["state"], { label: string; color: string }> = {
  off: { label: "Using Local Model", color: "var(--muted-foreground)" },
  checking: { label: "Connecting", color: "var(--pastel-butter)" },
  connected: { label: "Connected", color: "var(--pastel-mint)" },
  failed: { label: "Not Connected", color: "var(--destructive)" },
};

/** The Storyteller dropdown's choice for no profile: the local model tells the story. */
const NONE = "none";

/**
 * The online storyteller. The local model always keeps track of everything and holds the memory;
 * an online model can take over the story. Its settings are kept as profiles, each named, so
 * several can be set up and switched between: the one picked tells the story, None leaves it to
 * the local model. If the one picked can't answer after its tries, the turn isn't written and a
 * popup asks whether the local model takes over (ApiNotice). Edits save as you go and reconnect
 * after a change.
 */
export function OnlineSection({ color }: { color: string }) {
  const [list, setList] = useState<ApiProfiles | null>(null);
  const [draft, setDraft] = useState<ApiConfig | null>(null);
  const [status, setStatus] = useState<ApiStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const dirty = useRef(false);

  const load = useCallback(async () => {
    const [p, c] = await Promise.all([getProfiles(), getApi()]);
    setList(p);
    setDraft(p?.active && c ? c : null);
  }, []);

  useEffect(() => {
    void load();
    let live = true;
    const poll = () => void apiStatus().then((s) => live && setStatus(s));
    poll();
    const t = window.setInterval(poll, 1500);
    return () => {
      live = false;
      window.clearInterval(t);
    };
  }, [load]);

  // The profile being edited saves a moment after the last change, so typing a key doesn't
  // reconnect on every letter.
  useEffect(() => {
    if (!draft || !dirty.current) return;
    const t = window.setTimeout(() => {
      dirty.current = false;
      void setApi({ ...draft, narration: true })
        .then((saved) =>
          setList((l) => (l ? { active: saved.id, profiles: l.profiles.some((p) => p.id === saved.id) ? l.profiles.map((p) => (p.id === saved.id ? saved : p)) : [...l.profiles, saved] } : l)),
        )
        .catch(() => {});
    }, 600);
    return () => window.clearTimeout(t);
  }, [draft]);

  if (!list) return <Note>Only in the WUPI App</Note>;

  const set = (patch: Partial<ApiConfig>) => {
    if (!draft) return;
    dirty.current = true;
    setDraft({ ...draft, ...patch, tracking: false, localBackup: true });
  };

  /** Saves the profile being edited now, if it has changes still waiting. */
  const flush = async () => {
    if (draft && dirty.current) {
      dirty.current = false;
      await setApi({ ...draft, narration: true }).catch(() => {});
    }
  };

  /** Switches to another profile, or none. */
  const choose = async (id: string) => {
    setBusy(true);
    try {
      await flush();
      const next = await pickProfile(id === NONE ? null : id);
      setList(next);
      setDraft(next.active ? (next.profiles.find((p) => p.id === next.active) ?? null) : null);
    } finally {
      setBusy(false);
    }
  };

  /** A new profile, blank but for the first provider, in use at once. */
  const create = async () => {
    setBusy(true);
    try {
      await flush();
      const base = (await getApi()) ?? draft;
      if (!base) return;
      const first = PROVIDERS[0];
      const saved = await setApi({ ...base, ...SAMPLER_DEFAULTS, id: "", name: "", provider: first.id, baseUrl: first.url, key: "", model: "", thinking: "off", narration: true, tracking: false, localBackup: true });
      setDraft(saved);
      setList((l) => ({ active: saved.id, profiles: [...(l?.profiles ?? []), saved] }));
    } finally {
      setBusy(false);
    }
  };

  const remove = async () => {
    if (!draft) return;
    setBusy(true);
    try {
      dirty.current = false;
      setList(await deleteProfile(draft.id));
      setDraft(null);
    } finally {
      setBusy(false);
    }
  };

  const options = [{ id: NONE, label: "None (Local Model)" }, ...list.profiles.map((p) => ({ id: p.id, label: p.name || "Unnamed" }))];

  return (
    <>
      <Row label="Storyteller">
        <Select className="w-full max-w-md" label="Storyteller" value={draft ? draft.id : NONE} options={options} color={color} onChange={(id) => void choose(id)} />
        <BubblyPlus color={color} size={34} aria-label="New Profile" disabled={busy} onClick={() => void create()} />
      </Row>
      {draft && <Profile draft={draft} set={set} status={status} color={color} busy={busy} onDelete={() => void remove()} />}
    </>
  );
}

/** The profile in use: its name, provider, address, key and model, and what the model takes. */
function Profile({ draft, set, status, color, busy, onDelete }: { draft: ApiConfig; set: (p: Partial<ApiConfig>) => void; status: ApiStatus | null; color: string; busy: boolean; onDelete: () => void }) {
  const s = API_STATE[status?.state ?? "off"];
  const custom = draft.provider === "custom";
  const keyPage = KEY_PAGES[draft.provider];
  // What the connected model takes. Thinking and the sampler only show once that's known, and
  // only what it takes.
  const caps = status?.state === "connected" ? status.caps : null;
  const choices = caps ? thinkingChoices(caps.thinking) : [];
  const level = caps ? resolveThinking(draft.thinking, caps.thinking) : null;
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
      <Row label="Profile Name">
        <Input className="max-w-md" aria-label="Profile Name" value={draft.name} placeholder="Name This Profile" maxLength={60} spellCheck={false} onChange={(e) => set({ name: e.target.value })} />
        <ConfirmButton label="Delete Profile" confirmLabel="Delete This Profile?" disabled={busy} onConfirm={onDelete}>
          <Trash2 />
        </ConfirmButton>
      </Row>
      <Row label="Provider">
        <Select<Provider>
          className="w-full max-w-md"
          label="Provider"
          value={draft.provider}
          color={color}
          options={PROVIDERS.map((p) => ({ id: p.id, label: p.label }))}
          onChange={(provider) => set({ provider, model: "", baseUrl: PROVIDERS.find((p) => p.id === provider)?.url || draft.baseUrl })}
        />
      </Row>
      <Row label="Address" dim={!custom}>
        {/* Each provider has its own address; only Custom takes one typed in. */}
        <Input
          className="max-w-md disabled:cursor-default disabled:opacity-45"
          aria-label="Address"
          value={draft.baseUrl}
          disabled={!custom}
          placeholder="https://"
          spellCheck={false}
          onChange={(e) => set({ baseUrl: e.target.value })}
        />
      </Row>
      <Row label="API Key">
        <Input className="max-w-md" aria-label="API Key" type="password" value={draft.key} placeholder="Paste Your Key" spellCheck={false} autoComplete="off" onChange={(e) => set({ key: e.target.value })} />
        {keyPage && (
          <Button variant="glass" size="icon" aria-label="Get a Key" onClick={() => void openUrl(keyPage).catch(() => window.open(keyPage, "_blank"))}>
            <ExternalLink />
          </Button>
        )}
      </Row>
      <Row label="Model">
        <ModelSelect value={draft.model} onChange={(model) => set({ model })} baseUrl={draft.baseUrl} apiKey={draft.key} provider={draft.provider} color={color} />
      </Row>
      <Note>If the online storyteller can't answer, you're asked whether your local model takes over.</Note>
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
            <SliderRow key={p.param} label={p.label} value={draft[p.key] as number} min={p.min} max={p.max} step={p.step} color={color} onChange={(v) => set({ [p.key]: v })} />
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
