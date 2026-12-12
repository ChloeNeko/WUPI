import {
  BookOpenText,
  Check,
  Cloud,
  CircleUser,
  Cpu,
  Download,
  Eraser,
  FolderOpen,
  HardDrive,
  Info,
  LoaderCircle,
  MonitorDown,
  Palette,
  SlidersHorizontal,
  Upload,
  type LucideIcon,
} from "lucide-react";
import { useCallback, useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { PawLogo } from "@/components/brand/PawLogo";
import { Button } from "@/components/common/Button";
import { Toggle } from "@/components/common/Field";
import { Page, PageHeader } from "@/components/common/Page";
import { Segmented } from "@/components/common/Segmented";
import { ProfileForm, StoryForm } from "@/components/settings/ProfileForm";
import { SystemsForm } from "@/components/settings/SystemsForm";
import { ApiForm } from "@/components/settings/ApiForm";
import { LocalSetup } from "@/components/settings/LocalSetup";
import type { Card, Codex, PlayerCard } from "@/lib/cards";
import { useChats } from "@/lib/chats";
import { useLibrary } from "@/lib/library";
import { clearCache, engineInfo, exportFile, openFolder, type EngineInfo } from "@/lib/narrator";
import { NAV_BY_ID } from "@/lib/nav";
import { ACCENTS, BACKGROUNDS, DIALOGUES, STORY_TEXTS, TEXT_SCALE, usePrefs } from "@/lib/prefs";
import { LocalPlan } from "@/components/onboarding/LocalPlan";
import {
  MODES,
  TIERS,
  advise,
  applySetup,
  fitOf,
  gb,
  gpuName,
  isModelLink,
  jobsFor,
  setupStatus,
  startPlan,
  systemInfo,
  usePlan,
  type Mode,
  type Pick,
  type SetupStatus,
  type SystemInfo,
  type TierId,
} from "@/lib/setup";
import { checkForUpdates, installUpdate, useUpdate } from "@/lib/update";
import { cn } from "@/lib/utils";

type Section = "profile" | "story" | "systems" | "appearance" | "engine" | "local" | "api" | "storage" | "about";

const SECTIONS: { id: Section; label: string; icon: LucideIcon }[] = [
  { id: "profile", label: "Profile", icon: CircleUser },
  { id: "story", label: "Story", icon: BookOpenText },
  { id: "systems", label: "Systems", icon: SlidersHorizontal },
  { id: "appearance", label: "Appearance", icon: Palette },
  { id: "engine", label: "Engine", icon: Cpu },
  { id: "local", label: "Local", icon: MonitorDown },
  { id: "api", label: "API", icon: Cloud },
  { id: "storage", label: "Storage", icon: HardDrive },
  { id: "about", label: "About", icon: Info },
];

/** A setting on one line: what it is on the left, the control or the value on the right. */
function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-h-16 items-center justify-between gap-6 border-b border-[var(--border)] py-4 last:border-b-0">
      <span className="shrink-0 font-display text-[15px] font-medium tracking-wide">{label}</span>
      <div className="flex min-w-0 items-center justify-end gap-3">{children}</div>
    </div>
  );
}

function Value({ children, className }: { children: ReactNode; className?: string }) {
  return <span className={cn("truncate text-[15px] text-muted-foreground", className)}>{children}</span>;
}

/** 19132894048 is "17.8 GB". */
function size(bytes: number) {
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  if (bytes >= 1024 ** 2) return `${Math.round(bytes / 1024 ** 2)} MB`;
  return `${Math.max(bytes > 0 ? 1 : 0, Math.round(bytes / 1024))} KB`;
}

/* Appearance */

/** A row of color chips to pick one from. Each chip is named for screen readers only. */
function Swatches<T extends string>({ value, options, onChange }: { value: T; options: { id: T; label: string; color: string }[]; onChange: (id: T) => void }) {
  return (
    <div className="flex flex-wrap justify-end gap-2" role="radiogroup">
      {options.map((o) => {
        const on = o.id === value;
        return (
          <button
            key={o.id}
            type="button"
            role="radio"
            aria-checked={on}
            aria-label={o.label}
            onClick={() => onChange(o.id)}
            className={cn(
              "size-8 rounded-xl border outline-none transition-[transform,box-shadow,border-color] duration-200 hover:scale-110 active:scale-95",
              on ? "border-white/70" : "border-[var(--border-strong)]",
            )}
            style={{ background: o.color, boxShadow: on ? `0 0 0 3px color-mix(in oklch, ${o.color} 35%, transparent), 0 0 14px ${o.color}` : undefined }}
          />
        );
      })}
    </div>
  );
}

function Appearance({ color }: { color: string }) {
  const { prefs, setPrefs } = usePrefs();
  return (
    <>
      <Row label="Accent">
        <Swatches value={prefs.accentColor} options={ACCENTS} onChange={(accentColor) => setPrefs({ accentColor })} />
      </Row>
      <Row label="Story Text">
        <Swatches value={prefs.storyText} options={STORY_TEXTS} onChange={(storyText) => setPrefs({ storyText })} />
      </Row>
      <Row label="Dialogue">
        <Segmented value={prefs.dialogue} onChange={(dialogue) => setPrefs({ dialogue })} options={DIALOGUES.map((d) => ({ ...d, color }))} />
      </Row>
      <Row label="Background">
        <Segmented value={prefs.background} onChange={(background) => setPrefs({ background })} options={BACKGROUNDS.map((b) => ({ ...b, color }))} />
      </Row>
      <Row label="Message Style">
        <Segmented
          value={prefs.chatStyle}
          onChange={(chatStyle) => setPrefs({ chatStyle })}
          options={[
            { id: "story", label: "Story", color },
            { id: "bubbles", label: "Bubbles", color },
          ]}
        />
      </Row>
      <Row label="Text Size">
        <Segmented
          value={prefs.textSize}
          onChange={(textSize) => setPrefs({ textSize })}
          options={[
            { id: "small", label: "Small", color },
            { id: "medium", label: "Medium", color },
            { id: "large", label: "Large", color },
          ]}
        />
      </Row>
      {/* The story's text at the size picked, so the choice can be seen without opening a story. */}
      <div className="settings-sample border-b border-[var(--border)] py-5" style={{ "--chat-scale": TEXT_SCALE[prefs.textSize], "--c": color } as CSSProperties}>
        <p>
          The lantern gutters as the door swings wide. <span>&ldquo;You came back,&rdquo;</span> she says, not looking up from the map.
        </p>
      </div>
      <Row label="Living Sky">
        <Toggle label="Living Sky" checked={prefs.livingSky} onChange={(livingSky) => setPrefs({ livingSky })} />
      </Row>
      <Row label="Reduce Motion">
        <Toggle label="Reduce Motion" checked={prefs.reduceMotion} onChange={(reduceMotion) => setPrefs({ reduceMotion })} />
      </Row>
      <Row label="Show WUPI">
        <Toggle label="Show WUPI" checked={!prefs.assistantHidden} onChange={(shown) => setPrefs({ assistantHidden: !shown })} />
      </Row>
    </>
  );
}

/* Engine and Storage share what the backend knows */

type Loaded = { info: EngineInfo | null; error: string | null; loading: boolean; reload: () => void };

/** The engine's state and what's on disk. Keeps asking while the model is still loading. */
function useEngineInfo(): Loaded {
  const [state, setState] = useState<{ info: EngineInfo | null; error: string | null; loading: boolean }>({ info: null, error: null, loading: true });
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let live = true;
    let timer = 0;
    engineInfo()
      .then((info) => {
        if (!live) return;
        setState({ info, error: null, loading: false });
        if (info && info.narrator !== "ready") timer = window.setTimeout(() => setTick((n) => n + 1), info.narrator === "starting" ? 1500 : 6000);
      })
      .catch((e) => live && setState({ info: null, error: String(e), loading: false }));
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [tick]);
  return { ...state, reload: () => setTick((n) => n + 1) };
}

const STATE: Record<EngineInfo["narrator"], { label: string; color: string }> = {
  ready: { label: "Ready", color: "var(--pastel-mint)" },
  starting: { label: "Waking Up", color: "var(--pastel-butter)" },
  failed: { label: "Asleep", color: "var(--destructive)" },
};

function Status({ state }: { state: EngineInfo["narrator"] }) {
  const s = STATE[state];
  return (
    <span className="flex items-center gap-2 font-display text-[14px] font-medium tracking-wide" style={{ color: s.color }}>
      <span className={cn("size-2 rounded-full", state === "starting" && "animate-pulse")} style={{ background: s.color, boxShadow: `0 0 10px ${s.color}` }} />
      {s.label}
    </span>
  );
}

const BACKEND: Record<string, string> = { cuda: "CUDA", vulkan: "Vulkan", cpu: "CPU", online: "Online Model" };

function Nothing({ loading, error }: { loading: boolean; error: string | null }) {
  return (
    <div className="grid min-h-72 place-items-center px-6 text-center">
      {loading ? (
        <LoaderCircle className="size-6 animate-spin text-muted-foreground" aria-hidden />
      ) : (
        <div className="flex max-w-lg flex-col items-center gap-3">
          <p className="font-display text-lg font-medium tracking-wide text-muted-foreground">{error ? "The Engine Could Not Start" : "Only in the WUPI App"}</p>
          {error && <p className="text-sm leading-relaxed text-faint">{error}</p>}
        </div>
      )}
    </div>
  );
}

function Engine({ info, error, loading }: Loaded) {
  if (!info) return <Nothing loading={loading} error={error} />;
  // Online Only: the online model narrates, and memory is searched by keywords.
  const online = info.backend === "online";
  return (
    <>
      <Row label="Narrator">
        <Value>{info.model || (online ? "No Model Set" : "")}</Value>
        <Status state={info.narrator} />
      </Row>
      <Row label="Memory">
        <Value>{online ? "Keyword Search" : info.memoryModel}</Value>
        <Status state={info.embedder} />
      </Row>
      {info.error && <p className="border-b border-[var(--border)] py-4 text-sm leading-relaxed text-destructive">{info.error}</p>}
      <Row label="Runs On">
        <Value>{BACKEND[info.backend] ?? info.backend}</Value>
      </Row>
      {!online && (
        <Row label="Models">
          <Value>{size(info.modelBytes + info.memoryModelBytes)}</Value>
          <Button variant="glass" size="icon" aria-label="Open Models Folder" onClick={() => openFolder("models")}>
            <FolderOpen />
          </Button>
        </Row>
      )}
      <Row label="Logs">
        <Button variant="glass" size="icon" aria-label="Open Logs Folder" onClick={() => openFolder("logs")}>
          <FolderOpen />
        </Button>
      </Row>
    </>
  );
}

/** What a backup file holds. Stories ride along for safekeeping; only the library is read back. */
interface Backup {
  app: "wupi";
  version: 1;
  cards: Card[];
  players: PlayerCard[];
  codex: Codex[];
}

function isBackup(v: unknown): v is Backup {
  const b = v as Partial<Backup> | null;
  return !!b && b.app === "wupi" && Array.isArray(b.cards) && Array.isArray(b.players) && Array.isArray(b.codex);
}

function Storage({ info, reload }: Loaded) {
  const { cards, players, codex, saveCard, savePlayer, saveCodex } = useLibrary();
  const { chats } = useChats();
  const [asking, setAsking] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const file = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!asking) return;
    const t = window.setTimeout(() => setAsking(false), 3000);
    return () => window.clearTimeout(t);
  }, [asking]);

  const clear = async () => {
    if (!asking) return setAsking(true);
    setAsking(false);
    await clearCache().catch(() => 0);
    reload();
  };

  const backUp = async () => {
    const stamp = new Date().toISOString().slice(0, 10);
    const body: Backup & { exportedAt: string; chats: typeof chats } = { app: "wupi", version: 1, exportedAt: new Date().toISOString(), cards, players, codex, chats };
    try {
      const path = await exportFile(`wupi-library-${stamp}`, JSON.stringify(body));
      setNote(path ? `Saved to ${path}` : "Only in the WUPI App");
    } catch {
      setNote("Couldn't Save the Backup");
    }
  };

  /* Cards, Player Cards and Codex from a backup are added, or replace the ones with the same id.
     Stories aren't read back: a story's world lives in its own save file, not in the backup. */
  const restore = async (picked: File | undefined) => {
    if (!picked) return;
    try {
      const data: unknown = JSON.parse(await picked.text());
      if (!isBackup(data)) throw new Error("not a backup");
      data.cards.forEach(saveCard);
      data.players.forEach(savePlayer);
      data.codex.forEach(saveCodex);
      setNote("Library Restored");
    } catch {
      setNote("That File Isn't a WUPI Backup");
    }
    if (file.current) file.current.value = "";
  };

  return (
    <>
      <Row label="Stories">
        {info && <Value>{size(info.savesBytes)}</Value>}
        {info && (
          <Button variant="glass" size="icon" aria-label="Open Saves Folder" onClick={() => openFolder("saves")}>
            <FolderOpen />
          </Button>
        )}
      </Row>
      {info && (
        <Row label="Story Caches">
          <Value>{size(info.cacheBytes)}</Value>
          <Button
            variant="glass"
            size="icon"
            aria-label={asking ? "Confirm Clear" : "Clear Story Caches"}
            disabled={info.cacheBytes === 0}
            className={
              asking
                ? "bg-[color-mix(in_oklch,var(--destructive)_18%,transparent)] text-destructive hover:bg-[color-mix(in_oklch,var(--destructive)_26%,transparent)] hover:text-destructive"
                : "hover:text-destructive"
            }
            onClick={() => void clear()}
          >
            <Eraser className={asking ? "animate-pulse" : undefined} />
          </Button>
        </Row>
      )}
      <Row label="Backup">
        {note && <Value className="text-[13px]">{note}</Value>}
        <Button variant="glass" size="icon" aria-label="Back Up Library" onClick={() => void backUp()}>
          <Download />
        </Button>
        <Button variant="glass" size="icon" aria-label="Restore Library" onClick={() => file.current?.click()}>
          <Upload />
        </Button>
        <input ref={file} type="file" accept="application/json,.json" hidden onChange={(e) => void restore(e.target.files?.[0])} />
      </Row>
    </>
  );
}

/* Local: where the AI runs, and the engine and models on this PC */

function Local({ color, reload }: { color: string; reload: () => void }) {
  const [status, setStatus] = useState<SetupStatus | null>(null);
  const [system, setSystem] = useState<SystemInfo | null>(null);
  const [pick, setPick] = useState<Pick>("best");
  const [link, setLink] = useState("");
  const [recommended, setRecommended] = useState<TierId | null>(null);
  const [own, setOwn] = useState(false);
  const [loading, setLoading] = useState(true);
  const [applying, setApplying] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const plan = usePlan();

  const refresh = useCallback(() => {
    void setupStatus().then((s) => {
      setStatus(s);
      setLoading(false);
    });
  }, []);
  useEffect(refresh, [refresh]);

  useEffect(() => {
    void systemInfo().then((sys) => {
      if (!sys) return;
      setSystem(sys);
      const a = advise(sys);
      setRecommended(a.mode === "local" ? a.tier : null);
      setPick(a.mode === "local" ? a.tier : (TIERS.find((t) => fitOf(t, sys) !== "no")?.id ?? "lightest"));
    });
  }, []);

  // Downloads that finished change what's on this PC (and the AI has started on them). The
  // engine info's reload is a new function every render, so it's read through a ref.
  const reloadRef = useRef(reload);
  reloadRef.current = reload;
  useEffect(() => {
    if (!plan.finished) return;
    refresh();
    reloadRef.current();
  }, [plan.finished, refresh]);

  if (!status) return <Nothing loading={loading} error={null} />;
  const backend = system?.backend ?? status.gpu;
  const jobs = jobsFor(status, backend, pick, link);

  // Saves the choice and starts the AI again on it.
  const apply = async (mode: Mode) => {
    setApplying(true);
    setError(null);
    try {
      await applySetup(mode, true);
    } catch (e) {
      setError(String(e));
    } finally {
      setApplying(false);
      refresh();
      reload();
    }
  };

  const problem = error ?? (!status.running && !applying ? status.error : null);
  return (
    <>
      <Row label="AI Runs">
        {applying && <LoaderCircle className="size-[18px] animate-spin text-muted-foreground" aria-hidden />}
        <Segmented
          value={status.mode}
          onChange={(m) => m !== status.mode && void apply(m)}
          options={MODES.map((m) => ({ ...m, color, disabled: applying || busy }))}
        />
      </Row>
      {status.mode === "online" && (
        <p className="border-b border-[var(--border)] py-4 text-sm leading-relaxed text-muted-foreground">
          Online Only: World Building and the GM Prompt need the local model, so they rest for now, and memory is searched by keywords. The online model is set in API.
        </p>
      )}
      {problem && <p className="border-b border-[var(--border)] py-4 text-sm leading-relaxed text-destructive">{problem}</p>}
      {system && (
        <Row label="This PC">
          <Value>
            {[gpuName(system) && `${gpuName(system)}${system.gpu?.vram ? `, ${gb(system.gpu.vram)}` : ""}`, `${gb(system.ram)} Memory`].filter(Boolean).join("  ·  ")}
          </Value>
        </Row>
      )}
      {own ? (
        <LocalSetup
          color={color}
          status={status}
          onBusy={setBusy}
          onChanged={() => {
            refresh();
            // A new engine or model takes effect once the AI starts again on it.
            if (status.mode !== "online") void apply(status.mode);
          }}
        />
      ) : (
        <div className="border-b border-[var(--border)] py-5">
          <LocalPlan
            status={status}
            system={system}
            backend={backend}
            pick={pick}
            onPick={setPick}
            link={link}
            onLink={setLink}
            recommended={recommended}
            onChanged={() => {
              refresh();
              // A model file of your own takes effect once the AI starts again on it.
              if (status.mode !== "online") void apply(status.mode);
            }}
          />
          {jobs.length > 0 && !plan.running && !plan.error && (pick !== "custom" || status.narrator.ok || isModelLink(link)) && (
            <div className="mt-1 flex justify-end">
              <Button variant="primary" size="icon-lg" aria-label="Download Everything" onClick={() => void startPlan(jobs)}>
                <Download />
              </Button>
            </div>
          )}
        </div>
      )}
      <Row label="My Own Model Files">
        <Toggle label="My Own Model Files" checked={own} onChange={setOwn} />
      </Row>
      {status.folder && <p className="py-4 text-[13px] text-faint">Without a choice here, WUPI uses the engine and models in {status.folder}</p>}
    </>
  );
}

function About() {
  const u = useUpdate();
  const { prefs, setPrefs } = usePrefs();
  const busy = u.phase === "checking" || u.phase === "downloading" || u.phase === "installing";
  const ready = u.phase === "available" || u.phase === "failed";
  const check = () => {
    if (busy) return;
    if (ready) void installUpdate();
    else void checkForUpdates(false);
  };
  const Icon = busy ? LoaderCircle : u.phase === "latest" ? Check : Download;
  const label = busy
    ? "Checking"
    : { idle: "Check for Updates", latest: "Up to Date", available: `Update to ${u.version ?? "the New Version"}`, failed: "Try the Update Again" }[u.phase as "idle" | "latest" | "available" | "failed"];
  const update = busy ? "checking" : u.phase;
  return (
    <div className="flex min-h-80 flex-col items-center justify-center gap-3">
      <PawLogo className="size-16" />
      <p className="font-display text-3xl font-semibold tracking-wide">WUPI</p>
      <p className="font-display text-sm font-medium tracking-wide text-muted-foreground">World User Performance Interface</p>
      <p className="font-display text-xs tracking-[0.2em] text-faint">{__APP_VERSION__}</p>
      <Button variant="glass" size="icon-lg" className="mt-4" aria-label={label} onClick={() => void check()}>
        <Icon className={update === "checking" ? "animate-spin" : undefined} />
      </Button>
      {/* Only the answer is spelled out; the button itself is an icon like every other. */}
      <p className="h-5 font-display text-[13px] font-medium tracking-wide text-muted-foreground">
        {update === "latest" || update === "available" ? label : ""}
      </p>
      {u.phase === "available" && u.onClose && <p className="text-[13px] text-faint">It installs when you shut WUPI down or restart it.</p>}
      <div className="mt-6 flex w-full max-w-md items-center justify-between gap-6 border-t border-[var(--border)] pt-5">
        <div className="text-left">
          <p className="font-display text-[15px] font-medium tracking-wide">Ask Before Updating</p>
          <p className="text-[13px] leading-relaxed text-faint">Off: new versions install quietly when you close WUPI.</p>
        </div>
        <Toggle label="Ask Before Updating" checked={prefs.askUpdates} onChange={(askUpdates) => setPrefs({ askUpdates })} />
      </div>
    </div>
  );
}

export function SettingsPage() {
  const nav = NAV_BY_ID.settings;
  const [section, setSection] = useState<Section>("profile");
  const loaded = useEngineInfo();

  return (
    <Page>
      <PageHeader title={nav.label} icon={nav.icon} color={nav.color} />

      <div className="grid grid-cols-[220px_1fr] items-start gap-6">
        <aside className="glass flex flex-col gap-1 rounded-3xl p-2">
          {SECTIONS.map((s) => {
            const active = s.id === section;
            const Icon = s.icon;
            return (
              <button
                key={s.id}
                type="button"
                aria-current={active ? "page" : undefined}
                onClick={() => setSection(s.id)}
                className={cn(
                  "flex h-11 items-center gap-3 rounded-2xl px-4 font-display text-[14px] font-medium tracking-wide outline-none transition-colors",
                  active ? "bg-white/[0.07] text-foreground" : "text-muted-foreground hover:bg-white/[0.04] hover:text-foreground",
                )}
              >
                <Icon className="size-[18px]" style={active ? { color: nav.color } : undefined} strokeWidth={1.9} />
                {s.label}
                {/* The engine's light shows here only when it isn't simply ready. */}
                {s.id === "engine" && loaded.info && loaded.info.narrator !== "ready" && (
                  <span className="ml-auto size-2 animate-pulse rounded-full" style={{ background: STATE[loaded.info.narrator].color }} />
                )}
              </button>
            );
          })}
        </aside>

        <div key={section} className="page-enter glass min-h-80 rounded-3xl px-8 py-2">
          {section === "profile" && <ProfileForm color={nav.color} />}
          {section === "story" && <StoryForm color={nav.color} />}
          {section === "systems" && <SystemsForm />}
          {section === "appearance" && <Appearance color={nav.color} />}
          {section === "engine" && <Engine {...loaded} />}
          {section === "local" && <Local color={nav.color} reload={loaded.reload} />}
          {section === "api" && <ApiForm color={nav.color} />}
          {section === "storage" && <Storage {...loaded} />}
          {section === "about" && <About />}
        </div>
      </div>
    </Page>
  );
}
