import {
  Bell,
  BellOff,
  Check,
  CircleUser,
  Cloud,
  Cpu,
  Download,
  Eraser,
  FolderOpen,
  HardDrive,
  Info,
  LoaderCircle,
  Palette,
  RotateCcw,
  ScrollText,
  SlidersHorizontal,
  Sparkles,
  Upload,
  type LucideIcon,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { PawLogo } from "@/components/brand/PawLogo";
import { Button } from "@/components/common/Button";
import { Field, Textarea, Toggle } from "@/components/common/Field";
import { Page, PageHeader } from "@/components/common/Page";
import { Segmented } from "@/components/common/Segmented";
import { Select } from "@/components/common/Select";
import { LocalSection } from "@/components/settings/LocalSection";
import { OnlineSection } from "@/components/settings/OnlineSection";
import { takeSettingsSection, type SettingsSection } from "@/lib/app/settingsSection";
import { GeneralForm, ProfileForm } from "@/components/settings/ProfileForm";
import { ConfirmButton, Divider, Note, Row, STATE, Value, Warning, size, useEngineInfo, type Loaded } from "@/components/settings/parts";
import type { Card, Codex, PlayerCard } from "@/lib/cards/cards";
import { reason } from "@/lib/app/disk";
import { useChats, type Chat } from "@/lib/story/chats";
import { useLibrary } from "@/lib/cards/library";
import { autoBackups, backUp, clearCache, openFolder, resetMemory, restoreBackup } from "@/lib/story/narrator";
import { NAV_BY_ID } from "@/lib/app/nav";
import { ASTERISKS, BACKGROUNDS, DIALOGUES, STORY_TEXTS, TEXT_SCALE, TEXT_SIZES, UPDATE_MODES, usePrefs, type Swatch } from "@/lib/app/prefs";
import { hasNews, openWhatsNew } from "@/components/shell/WhatsNew";
import { checkForUpdates, installUpdate, useUpdate } from "@/lib/app/update";
import { cn } from "@/lib/utils";

type Section = SettingsSection;

/** Local and Online sit together but apart: the AI on this PC, and the storyteller online. */
const SECTIONS: { id: Section; label: string; icon: LucideIcon }[] = [
  { id: "profile", label: "Profile", icon: CircleUser },
  { id: "general", label: "General", icon: SlidersHorizontal },
  { id: "appearance", label: "Appearance", icon: Palette },
  { id: "local", label: "Local", icon: Cpu },
  { id: "online", label: "Online", icon: Cloud },
  { id: "prompts", label: "Prompts", icon: ScrollText },
  { id: "storage", label: "Storage", icon: HardDrive },
  { id: "about", label: "About", icon: Info },
];

function StoryInstructions() {
  const { prefs, setPrefs, ready } = usePrefs();
  return (
    <div className="flex flex-col gap-5 py-5">
      <p className="text-sm text-muted-foreground">Narration opens every request to the storyteller. In it, {"<player>, <character>, <world> and <scenario>"} turn into the story's own names. Tracking tells the local model how to record what each reply changed, and its field names have to stay as they are. Leave a box blank to send nothing for it.</p>
      <Field label="Narration" htmlFor="narration">
        <Textarea id="narration" rows={7} className="resize-y" disabled={!ready} value={prefs.narration} onChange={(e) => setPrefs({ narration: e.target.value })} />
      </Field>
      <Field label="Tracking" htmlFor="tracking">
        <Textarea id="tracking" rows={7} className="resize-y" disabled={!ready} value={prefs.tracking} onChange={(e) => setPrefs({ tracking: e.target.value })} />
      </Field>
    </div>
  );
}

/* Appearance */

/** A row of color chips to pick one from. Each chip is named for screen readers only. */
function Swatches<T extends string>({ value, options, onChange }: { value: T; options: Swatch<T>[]; onChange: (id: T) => void }) {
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
      <Row label="Show WUPI">
        <Toggle label="Show WUPI" checked={!prefs.assistantHidden} onChange={(shown) => setPrefs({ assistantHidden: !shown })} />
      </Row>
      <Row label="Reduce Motion">
        <Toggle label="Reduce Motion" checked={prefs.reduceMotion} onChange={(reduceMotion) => setPrefs({ reduceMotion })} />
      </Row>
      <Row label="Background">
        <Segmented value={prefs.background} onChange={(background) => setPrefs({ background })} options={BACKGROUNDS.map((b) => ({ ...b, color }))} />
      </Row>

      <Divider>Text Style</Divider>
      {/* Each name wears what's picked for it, so the choice shows without opening a story. */}
      <Row label={<span className="style-name" style={{ color: "var(--story-text)" }}>Story Text</span>}>
        <Swatches value={prefs.storyText} options={STORY_TEXTS} onChange={(storyText) => setPrefs({ storyText })} />
      </Row>
      <Row label={<span className="style-name" style={{ color: "var(--speech)" }}>&ldquo;Dialogue&rdquo;</span>}>
        <Swatches value={prefs.dialogue} options={DIALOGUES} onChange={(dialogue) => setPrefs({ dialogue })} />
      </Row>
      <Row label={<span className="style-name" style={{ color: "var(--asterisk)" }}>*Asterisk*</span>}>
        <Swatches value={prefs.asterisk} options={ASTERISKS} onChange={(asterisk) => setPrefs({ asterisk })} />
      </Row>
      <Row label={<span className="style-name" style={{ fontSize: `${TEXT_SCALE[prefs.textSize]}em` }}>Text Size</span>}>
        <Segmented value={prefs.textSize} onChange={(textSize) => setPrefs({ textSize })} options={TEXT_SIZES.map((t) => ({ ...t, color }))} />
      </Row>
    </>
  );
}

/* Storage */

/** What a backup older versions wrote holds: the library, and stories that were never read back. */
interface OldBackup {
  app: "wupi";
  version: 1;
  cards: Card[];
  players: PlayerCard[];
  codex: Codex[];
  chats?: Chat[];
}

function isOldBackup(v: unknown): v is OldBackup {
  const b = v as Partial<OldBackup> | null;
  return !!b && b.app === "wupi" && Array.isArray(b.cards) && Array.isArray(b.players) && Array.isArray(b.codex);
}

const count = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

function Storage({ info, reload }: Loaded) {
  const { saveCard, savePlayer, saveCodex } = useLibrary();
  const { chats, bin, saveChat } = useChats();
  const [note, setNote] = useState<{ text: string; error?: boolean } | null>(null);
  const [working, setWorking] = useState<"memory" | "backup" | "restore" | null>(null);
  const [warning, setWarning] = useState(false);
  /** The cache was just cleared: its button says so for a moment. */
  const [cleared, setCleared] = useState(false);
  const clearedTimer = useRef(0);
  useEffect(() => () => window.clearTimeout(clearedTimer.current), []);
  const { prefs, setPrefs } = usePrefs();
  const [auto, setAuto] = useState<Awaited<ReturnType<typeof autoBackups>>>(null);
  useEffect(() => {
    let live = true;
    void autoBackups().then((a) => live && setAuto(a));
    return () => {
      live = false;
    };
  }, []);

  const run = async (what: "memory" | "backup" | "restore", job: () => Promise<void>) => {
    if (working) return;
    setWorking(what);
    setNote(null);
    try {
      await job();
    } catch (e) {
      setNote({ text: reason(e), error: true });
    } finally {
      setWorking(null);
    }
  };

  const clear = async () => {
    setNote(null);
    try {
      await clearCache();
      setCleared(true);
      window.clearTimeout(clearedTimer.current);
      clearedTimer.current = window.setTimeout(() => setCleared(false), 2000);
    } catch (e) {
      setNote({ text: reason(e), error: true });
    }
    reload();
  };

  const reset = () =>
    run("memory", async () => {
      const n = await resetMemory();
      setNote({ text: n ? `Memory Reset for ${count(n, "Story", "Stories")}: Each Rebuilds When It's Opened` : "No Stories to Reset" });
    });

  const createBackup = () =>
    run("backup", async () => {
      const path = await backUp();
      setNote({ text: path ? `Saved to ${path}` : "Only in the WUPI App" });
    });

  const importBackup = () =>
    run("restore", async () => {
      const r = await restoreBackup();
      if (!r) return;
      if (r.kind === "zip") {
        const parts = [
          r.cards && count(r.cards, "Card", "Cards"),
          r.codex && `${r.codex} Codex`,
          r.players && count(r.players, "Player Card", "Player Cards"),
          r.stories && count(r.stories, "Story", "Stories"),
        ].filter(Boolean);
        const kept = r.failed.length ? `. Couldn't Bring Back, Left as They Were: ${r.failed.join(", ")}` : "";
        setNote({ text: `Brought Back ${parts.join(", ") || "Nothing"}${kept}`, error: r.failed.length > 0 });
        // Everything is read from disk again, the stories and their worlds with it. What didn't
        // come back stays up long enough to read.
        window.setTimeout(() => window.location.reload(), r.failed.length ? 8000 : 1400);
        return;
      }
      // An older backup: cards, Player Cards and Codex are added or replace the ones with the same
      // id; its stories come back only where there isn't one already, since it holds no worlds.
      let data: unknown = null;
      try {
        data = JSON.parse(r.text);
      } catch {
        /* checked below */
      }
      if (!isOldBackup(data)) {
        setNote({ text: "That File Isn't a WUPI Backup", error: true });
        return;
      }
      data.cards.forEach(saveCard);
      data.players.forEach(savePlayer);
      data.codex.forEach(saveCodex);
      (data.chats ?? []).filter((c) => c?.id && !chats.some((x) => x.id === c.id) && !bin.some((x) => x.id === c.id)).forEach(saveChat);
      setNote({ text: "Library Brought Back" });
    });

  return (
    <>
      <Row label="Logs">
        <Button variant="glass" size="icon" aria-label="Open Logs Folder" onClick={() => openFolder("logs")}>
          <FolderOpen />
        </Button>
      </Row>
      {info && (
        <Row label="Cache">
          <Value>{info.cacheBytes > 0 ? size(info.cacheBytes) : "Empty"}</Value>
          {cleared ? (
            <Button variant="glass" size="icon" aria-label="Cache Cleared" className="text-[var(--pastel-mint)] disabled:opacity-100" disabled>
              <Check />
            </Button>
          ) : (
            <ConfirmButton label="Clear Cache" confirmLabel="Click Again to Clear" disabled={info.cacheBytes === 0} onConfirm={() => void clear()}>
              <Eraser />
            </ConfirmButton>
          )}
        </Row>
      )}
      <Row label="Memory">
        {working === "memory" ? (
          <LoaderCircle className="size-[18px] animate-spin text-muted-foreground" aria-hidden />
        ) : (
          <Button variant="glass" size="icon" aria-label="Reset Memory" className="hover:text-destructive" disabled={!!working} onClick={() => setWarning(true)}>
            <RotateCcw />
          </Button>
        )}
      </Row>
      {warning && (
        <Warning
          icon={RotateCcw}
          title="Reset Memory?"
          text="Every story forgets what it remembers of its past turns, and rebuilds it from its messages the next time you open it. Your stories, cards and Codex stay as they are. This can't be undone."
          action="Reset Memory"
          onCancel={() => setWarning(false)}
          onConfirm={() => {
            setWarning(false);
            void reset();
          }}
        />
      )}

      <Divider>Backups</Divider>
      <Row label="Create Backup">
        <Button variant="glass" size="icon" aria-label="Create Backup" disabled={!!working} onClick={() => void createBackup()}>
          {working === "backup" ? <LoaderCircle className="animate-spin" /> : <Download />}
        </Button>
      </Row>
      <Row label="Import Backup">
        <Button variant="glass" size="icon" aria-label="Import Backup" disabled={!!working} onClick={() => void importBackup()}>
          {working === "restore" ? <LoaderCircle className="animate-spin" /> : <Upload />}
        </Button>
      </Row>
      {note && <Note error={note.error}>{note.text}</Note>}
      <Row label="Automatic Backups">
        {auto?.last && <Value>{`${new Date(auto.last).toLocaleDateString()} · ${size(auto.bytes)}`}</Value>}
        <Toggle label="Automatic Backups" checked={prefs.autoBackup} onChange={(autoBackup) => setPrefs({ autoBackup })} />
      </Row>
    </>
  );
}

/* About */

function About({ color }: { color: string }) {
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
    <div className="flex min-h-80 flex-col items-center justify-center gap-3 py-8">
      <PawLogo className="size-16" />
      <p className="font-display text-3xl font-semibold tracking-wide">WUPI</p>
      <p className="font-display text-sm font-medium tracking-wide text-muted-foreground">World User Performance Interface</p>
      {/* The version, which opens its What's New again. */}
      {hasNews() ? (
        <button type="button" aria-label={`What's New in Version ${__APP_VERSION__}`} className="version-pill" onClick={openWhatsNew}>
          <Sparkles aria-hidden />
          {__APP_VERSION__}
        </button>
      ) : (
        <p className="font-display text-xs tracking-[0.2em] text-faint">{__APP_VERSION__}</p>
      )}
      {/* Checking or installing, what happens when a new version turns up at launch, and whether
          one that comes out while WUPI is open says so. */}
      <div className="mt-4 flex items-center gap-3">
        <Button variant="glass" size="icon-lg" aria-label={label} onClick={() => void check()}>
          <Icon className={update === "checking" ? "animate-spin" : undefined} />
        </Button>
        <Select className="w-[12.9rem] whitespace-nowrap" label="Updates" value={prefs.updateMode} options={UPDATE_MODES} color={color} onChange={(updateMode) => setPrefs({ updateMode })} />
        <Button
          variant="glass"
          size="icon-lg"
          role="switch"
          aria-checked={prefs.updateAlerts}
          aria-label="Update Alerts"
          className={prefs.updateAlerts ? "text-[var(--pastel-butter)] hover:text-[var(--pastel-butter)]" : "text-faint"}
          onClick={() => setPrefs({ updateAlerts: !prefs.updateAlerts })}
        >
          {prefs.updateAlerts ? <Bell /> : <BellOff />}
        </Button>
      </div>
      {/* Only the answer is spelled out; the button itself is an icon like every other. */}
      <p className="h-5 font-display text-[13px] font-medium tracking-wide text-muted-foreground">
        {update === "latest" || update === "available" ? label : ""}
      </p>
      {u.phase === "available" && u.onClose && <p className="text-[13px] text-faint">It installs when you shut WUPI down or restart it.</p>}
    </div>
  );
}

export function SettingsPage() {
  const nav = NAV_BY_ID.settings;
  const [section, setSection] = useState<Section>(() => takeSettingsSection() ?? "profile");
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
                {s.id === "local" && loaded.info && loaded.info.narrator !== "ready" && (
                  <span className="ml-auto size-2 animate-pulse rounded-full" style={{ background: STATE[loaded.info.narrator].color }} />
                )}
              </button>
            );
          })}
        </aside>

        <div key={section} className="page-enter glass min-h-80 rounded-3xl px-8 py-2">
          {section === "profile" && <ProfileForm color={nav.color} />}
          {section === "general" && <GeneralForm color={nav.color} />}
          {section === "appearance" && <Appearance color={nav.color} />}
          {section === "local" && <LocalSection color={nav.color} loaded={loaded} />}
          {section === "online" && <OnlineSection color={nav.color} />}
          {section === "prompts" && <StoryInstructions />}
          {section === "storage" && <Storage {...loaded} />}
          {section === "about" && <About color={nav.color} />}
        </div>
      </div>
    </Page>
  );
}
