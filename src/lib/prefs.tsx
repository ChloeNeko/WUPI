import { invoke, isTauri } from "@tauri-apps/api/core";
import { createContext, useContext, useEffect, useState, type ReactNode } from "react";

export const PRONOUNS = ["He/Him", "She/Her", "They/Them"] as const;

export type Tone = "light" | "balanced" | "dark";
export type Perspective = "first" | "second" | "third";
export type ResponseLength = "short" | "medium" | "long";
export type ChatStyle = "story" | "bubbles";
export type TextSize = "small" | "medium" | "large";

/**
 * Which systems run beyond the narrator (Settings > Systems), sent with every story. All off is
 * the narrator alone with memory and Codex. Mirrors src-tauri/src/ai/systems.rs.
 */
export interface Systems {
  engineNarrator: boolean;
  world: boolean;
  referee: boolean;
  economy: boolean;
  tactics: boolean;
  tracker: boolean;
  performer: boolean;
  rumors: boolean;
  events: boolean;
  time: boolean;
  archivist: boolean;
  scenario: boolean;
  offscreen: boolean;
  developer: boolean;
  recap: boolean;
}

export const SYSTEMS_OFF: Systems = {
  engineNarrator: false,
  world: false,
  referee: false,
  economy: false,
  tactics: false,
  tracker: false,
  performer: false,
  rumors: false,
  events: false,
  time: false,
  archivist: false,
  scenario: false,
  offscreen: false,
  developer: false,
  recap: false,
};

/** A new install starts with the whole engine on: that's the game. Switches already saved stay
 *  as the user left them. */
export const SYSTEMS_ON: Systems = Object.fromEntries(Object.keys(SYSTEMS_OFF).map((k) => [k, true])) as unknown as Systems;

/** How much the story's text grows or shrinks for each Text Size. */
export const TEXT_SCALE: Record<TextSize, number> = { small: 0.92, medium: 1, large: 1.12 };

/* Appearance. The accent is the user's own color: buttons, toggles, focus rings, the player's
   side of a story. Each section keeps its own pastel for its icon and the sky. */
export type Accent = "pink" | "magenta" | "lavender" | "periwinkle" | "sky" | "mint" | "peach" | "butter";
export const ACCENTS: { id: Accent; label: string; color: string }[] = [
  { id: "pink", label: "Pink", color: "var(--pastel-pink)" },
  { id: "magenta", label: "Magenta", color: "oklch(0.76 0.17 338)" },
  { id: "lavender", label: "Lavender", color: "var(--pastel-lavender)" },
  { id: "periwinkle", label: "Periwinkle", color: "var(--pastel-periwinkle)" },
  { id: "sky", label: "Sky", color: "var(--pastel-sky)" },
  { id: "mint", label: "Mint", color: "var(--pastel-mint)" },
  { id: "peach", label: "Peach", color: "var(--pastel-peach)" },
  { id: "butter", label: "Butter", color: "var(--pastel-butter)" },
];
/** The color of a story's prose (index.css, --story-text). */
export type StoryText = "soft" | "bright" | "warm" | "cool" | "tinted";
export const STORY_TEXTS: { id: StoryText; label: string; color: string }[] = [
  { id: "soft", label: "Soft", color: "oklch(0.92 0.01 300)" },
  { id: "bright", label: "Bright", color: "oklch(0.985 0 0)" },
  { id: "warm", label: "Warm", color: "oklch(0.93 0.035 80)" },
  { id: "cool", label: "Cool", color: "oklch(0.93 0.03 235)" },
  { id: "tinted", label: "Tinted", color: "color-mix(in oklab, var(--primary) 30%, oklch(0.95 0.005 300))" },
];
/** Spoken lines in a story: the card's color, the accent, or the same as the prose. */
export type Dialogue = "card" | "accent" | "plain";
export const DIALOGUES: { id: Dialogue; label: string }[] = [
  { id: "card", label: "Card Color" },
  { id: "accent", label: "Accent" },
  { id: "plain", label: "Plain" },
];
/** The sky behind everything: darker, as it is, or livelier. */
export type Background = "dim" | "normal" | "vivid";
export const BACKGROUNDS: { id: Background; label: string }[] = [
  { id: "dim", label: "Dim" },
  { id: "normal", label: "Normal" },
  { id: "vivid", label: "Vivid" },
];

/** Who the user is and how they like their stories. Lives in Settings and saves as it changes. */
export interface Profile {
  /** What WUPI calls the user. */
  callName: string;
  pronouns: string;
  tone: Tone;
  perspective: Perspective;
  length: ResponseLength;
}

export interface Prefs extends Profile {
  reduceMotion: boolean;
  /** Assistant cat tucked away at the bottom right edge. */
  assistantHidden: boolean;
  /** Play screen: narrator as prose (story) or both sides in bubbles. */
  chatStyle: ChatStyle;
  /** Play screen: how big the story's text is. */
  textSize: TextSize;
  accentColor: Accent;
  storyText: StoryText;
  dialogue: Dialogue;
  background: Background;
  /** The sky behind everything follows the time: the story's clock while playing, the real one elsewhere. Off keeps it night. */
  livingSky: boolean;
  /** Play screen: a small notice of what the engine read from each reply, with Undo. */
  changeNotices: boolean;
  /** A new version found at launch asks what to do (shell/UpdatePrompt). Off: it installs quietly
   *  when WUPI closes. */
  askUpdates: boolean;
  systems: Systems;
}

const DEFAULTS: Prefs = {
  callName: "",
  pronouns: "",
  tone: "balanced",
  perspective: "second",
  length: "medium",
  reduceMotion: false,
  assistantHidden: false,
  chatStyle: "story",
  textSize: "medium",
  accentColor: "pink",
  storyText: "soft",
  dialogue: "card",
  background: "normal",
  livingSky: true,
  changeNotices: true,
  askUpdates: true,
  systems: SYSTEMS_ON,
};

/** A saved value only counts when it's still one of the choices. */
function oneOf<T extends string>(v: unknown, list: readonly { id: T }[], fallback: T): T {
  return list.find((x) => x.id === v)?.id ?? fallback;
}

/**
 * Settings live in the WUPI folder's Data\Settings\preferences.json (store.rs). A copy is kept in
 * the WebView too, so the app opens with them already in place instead of flashing the defaults.
 */
const KEY = "wupi.prefs.v1";

function load(): Prefs {
  try {
    const raw = localStorage.getItem(KEY);
    if (raw) return clean(JSON.parse(raw));
  } catch {
    /* storage unavailable */
  }
  return DEFAULTS;
}

/** Saved Settings brought up to the current shape. */
function clean(raw: unknown): Prefs {
  try {
    if (raw && typeof raw === "object") {
      // Drop fields older versions stored that no longer exist: the first accent picker (the
      // current one is accentColor), and the Suggest Choices switch, which each story now keeps
      // for itself (Chat.choicesOpen).
      const {
        about: _a,
        genres: _g,
        avoid: _v,
        difficulty: _d,
        description: _s,
        accent: _c,
        choicesOpen: _o,
        ...saved
      } = raw as Partial<Prefs> & {
        about?: string;
        description?: string;
        genres?: string[];
        avoid?: string;
        difficulty?: string;
        accent?: string;
        choicesOpen?: boolean;
      };
      return {
        ...DEFAULTS,
        ...saved,
        accentColor: oneOf(saved.accentColor, ACCENTS, DEFAULTS.accentColor),
        storyText: oneOf(saved.storyText, STORY_TEXTS, DEFAULTS.storyText),
        dialogue: oneOf(saved.dialogue, DIALOGUES, DEFAULTS.dialogue),
        background: oneOf(saved.background, BACKGROUNDS, DEFAULTS.background),
        systems: { ...SYSTEMS_OFF, ...saved.systems },
      };
    }
  } catch {
    /* not Settings */
  }
  return DEFAULTS;
}

interface PrefsCtx {
  prefs: Prefs;
  setPrefs: (patch: Partial<Prefs>) => void;
}

const Ctx = createContext<PrefsCtx | null>(null);

/** Settings waiting to be written, and the write in progress: one at a time, the newest wins. */
let unsaved: Prefs | null = null;
let saving: Promise<void> = Promise.resolve();

function saveToDisk(prefs: Prefs) {
  const queued = unsaved !== null;
  unsaved = prefs;
  if (queued) return;
  saving = saving.then(async () => {
    const next = unsaved;
    unsaved = null;
    if (next) await invoke("store_set_prefs", { prefs: next }).catch((e) => console.error("settings couldn't be saved", e));
  });
}

export function PrefsProvider({ children }: { children: ReactNode }) {
  const [prefs, setState] = useState<Prefs>(load);
  // The file is read before anything is written to it, so the copy in the WebView can't
  // overwrite newer Settings.
  const [read, setRead] = useState(!isTauri());

  useEffect(() => {
    if (!isTauri()) return;
    invoke<unknown>("store_prefs")
      .then((saved) => {
        if (saved) setState(clean(saved));
      })
      .catch((e) => console.error("settings couldn't be read", e))
      .finally(() => setRead(true));
  }, []);

  useEffect(() => {
    try {
      localStorage.setItem(KEY, JSON.stringify(prefs));
    } catch {
      /* storage unavailable */
    }
    if (read && isTauri()) saveToDisk(prefs);
    const root = document.documentElement;
    root.classList.toggle("reduce-motion", prefs.reduceMotion);
    // Appearance is plain CSS from here (index.css): the accent as --primary, the story's prose
    // as --story-text, the rest as attributes the stylesheet reads.
    root.style.setProperty("--primary", (ACCENTS.find((a) => a.id === prefs.accentColor) ?? ACCENTS[0]).color);
    root.style.setProperty("--story-text", (STORY_TEXTS.find((t) => t.id === prefs.storyText) ?? STORY_TEXTS[0]).color);
    root.dataset.dialogue = prefs.dialogue;
    root.dataset.bg = prefs.background;
  }, [prefs, read]);

  const setPrefs = (patch: Partial<Prefs>) => setState((p) => ({ ...p, ...patch }));

  return <Ctx.Provider value={{ prefs, setPrefs }}>{children}</Ctx.Provider>;
}

export function usePrefs() {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error("usePrefs must be used inside PrefsProvider");
  return ctx;
}
