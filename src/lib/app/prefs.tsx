import { saveQueue } from "@/lib/app/disk";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { log } from "@/lib/app/log";
import { NARRATION, TRACKING } from "@/lib/story/storyPrompts";
import * as previous from "@/lib/story/previousPrompts";

export const PRONOUNS = ["He/Him", "She/Her", "They/Them"] as const;

export type TextSize = "tiny" | "small" | "medium" | "large" | "huge";
/** What happens when WUPI finds a new version at launch (Settings > About). */
export type UpdateMode = "auto" | "ask" | "manual";

/** Settings > General > Measurement: what distances, heights, weights and temperatures are told in, in
    the story and (distances) on the Chronicle's map. Saved as the unit of distance; the world always
    keeps kilometers. */
export type Distance = "miles" | "kilometers";
export const DISTANCES: { id: Distance; label: string }[] = [
  { id: "miles", label: "Imperial" },
  { id: "kilometers", label: "Metric" },
];

export const UPDATE_MODES: { id: UpdateMode; label: string }[] = [
  { id: "auto", label: "Update Automatically" },
  { id: "ask", label: "Ask Before Update" },
  { id: "manual", label: "Manually Update" },
];

/**
 * Which systems run beyond the narrator, sent with every story. All off is the narrator alone
 * with memory and Codex. Settings > General shows them as a few plain switches, each turning a
 * group of these on or off (components/settings/SystemsForm.tsx). Mirrors
 * src-tauri/src/npc.rs.
 */
export interface Systems {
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

/**
 * The engine's systems, a few at a time: Settings > General has a switch for each group, and so
 * does WUPI's chat. What each group holds, and why it needs the others, mirrors Systems::settle in
 * src-tauri/src/npc.rs:
 * - Story Recap: the Previously card after time away. Needs nothing.
 * - Skill Check: how actions turn out (the referee's dice) and fight plans.
 * - Player Tracking: reading what changed after each reply, and the player's threads.
 * - NPC Tracking: people's feelings and plans, rumors spreading, and life out of sight.
 * - World Tracking: the game master's facts, places, people and items, time of day, scenario
 *   goals, events, the wider world moving on, and the economy (prices, buying and selling, owned
 *   places; the economy also rolls the referee's dice, so it rests while Skill Check is off).
 */
export type SystemGroup = "recap" | "skill" | "player" | "npc" | "world";
export const SYSTEM_GROUPS: { id: SystemGroup; label: string; keys: (keyof Systems)[]; needs?: SystemGroup[] }[] = [
  { id: "recap", label: "Story Recap", keys: ["recap"] },
  { id: "skill", label: "Skill Check", keys: ["referee", "tactics"], needs: ["world"] },
  { id: "player", label: "Player Tracking", keys: ["tracker", "archivist"], needs: ["world"] },
  { id: "npc", label: "NPC Tracking", keys: ["performer", "rumors", "offscreen"], needs: ["world"] },
  { id: "world", label: "World Tracking", keys: ["world", "time", "scenario", "events", "developer", "economy"] },
];
const groupKeys = (g: SystemGroup) => SYSTEM_GROUPS.find((x) => x.id === g)!.keys;

/** A group is on when all of it is; switching it sets all of it, so a mix left from older versions
 *  settles the first time it's touched. */
export const groupOn = (s: Systems, g: SystemGroup): boolean => groupKeys(g).every((k) => s[k]);
export const withGroup = (s: Systems, g: SystemGroup, on: boolean): Systems => ({ ...s, ...Object.fromEntries(groupKeys(g).map((k) => [k, on])) });

export const TEXT_SIZES: { id: TextSize; label: string }[] = [
  { id: "tiny", label: "Tiny" },
  { id: "small", label: "Small" },
  { id: "medium", label: "Medium" },
  { id: "large", label: "Large" },
  { id: "huge", label: "Huge" },
];
/** How much the story's text grows or shrinks for each Text Size. */
export const TEXT_SCALE: Record<TextSize, number> = { tiny: 0.84, small: 0.92, medium: 1, large: 1.12, huge: 1.26 };

/* Appearance. Each section keeps its own pastel for its icon and the sky; the colors below are
   the story's text: its prose, its spoken lines, and what's written between asterisks. Twelve
   of each. */
export interface Swatch<T extends string> {
  id: T;
  label: string;
  color: string;
}

/** The story's prose (index.css, --story-text). Light, so it stays easy to read on the dark matte. */
export type StoryText = "soft" | "white" | "silver" | "cream" | "peach" | "rose" | "blush" | "lilac" | "periwinkle" | "sky" | "mint" | "sage";
export const STORY_TEXTS: Swatch<StoryText>[] = [
  { id: "soft", label: "Soft", color: "oklch(0.92 0.01 300)" },
  { id: "white", label: "White", color: "oklch(0.985 0 0)" },
  { id: "silver", label: "Silver", color: "oklch(0.83 0.012 280)" },
  { id: "cream", label: "Cream", color: "oklch(0.94 0.04 90)" },
  { id: "peach", label: "Peach", color: "oklch(0.92 0.045 55)" },
  { id: "rose", label: "Rose", color: "oklch(0.91 0.045 15)" },
  { id: "blush", label: "Blush", color: "oklch(0.91 0.05 350)" },
  { id: "lilac", label: "Lilac", color: "oklch(0.91 0.05 310)" },
  { id: "periwinkle", label: "Periwinkle", color: "oklch(0.91 0.045 275)" },
  { id: "sky", label: "Sky", color: "oklch(0.92 0.045 235)" },
  { id: "mint", label: "Mint", color: "oklch(0.93 0.05 165)" },
  { id: "sage", label: "Sage", color: "oklch(0.91 0.045 135)" },
];

/** The hues spoken lines and asterisks share: each list adds one neutral of its own. */
type Hue = "pink" | "red" | "coral" | "amber" | "gold" | "lime" | "mint" | "teal" | "sky" | "blue" | "lavender";
const HUES: Swatch<Hue>[] = [
  { id: "pink", label: "Pink", color: "oklch(0.82 0.13 350)" },
  { id: "red", label: "Red", color: "oklch(0.76 0.15 18)" },
  { id: "coral", label: "Coral", color: "oklch(0.8 0.13 42)" },
  { id: "amber", label: "Amber", color: "oklch(0.84 0.13 70)" },
  { id: "gold", label: "Gold", color: "oklch(0.89 0.13 98)" },
  { id: "lime", label: "Lime", color: "oklch(0.88 0.14 128)" },
  { id: "mint", label: "Mint", color: "oklch(0.86 0.12 162)" },
  { id: "teal", label: "Teal", color: "oklch(0.84 0.1 195)" },
  { id: "sky", label: "Sky", color: "oklch(0.82 0.11 235)" },
  { id: "blue", label: "Blue", color: "oklch(0.76 0.13 268)" },
  { id: "lavender", label: "Lavender", color: "oklch(0.8 0.12 302)" },
];

/** Spoken lines in a story (index.css, --speech). */
export type Dialogue = Hue | "white";
export const DIALOGUES: Swatch<Dialogue>[] = [...HUES, { id: "white", label: "White", color: "oklch(0.97 0 0)" }];

/** What's written between asterisks in a story (index.css, --asterisk). */
export type Asterisk = Hue | "gray";
export const ASTERISKS: Swatch<Asterisk>[] = [{ id: "gray", label: "Gray", color: "oklch(0.74 0.02 290)" }, ...HUES];

/** The sky behind everything: none (a plain dark matte, the sky stopped), darker, as it is, or livelier. */
export type Background = "none" | "dim" | "normal" | "vivid";
export const BACKGROUNDS: { id: Background; label: string }[] = [
  { id: "none", label: "None" },
  { id: "dim", label: "Dim" },
  { id: "normal", label: "Normal" },
  { id: "vivid", label: "Vivid" },
];

/** Who the user is and how they like their stories. Lives in Settings and saves as it changes. */
export interface Profile {
  /** What WUPI calls the user. */
  callName: string;
  pronouns: string;
  /** Who the user is when they play without a Player Card: their character in the stories. */
  description: string;
  distance: Distance;
}

/** The part of the profile every story is written by. */
export type StyleProfile = Pick<Profile, "pronouns" | "distance">;

export interface Prefs extends Profile {
  narration: string;
  tracking: string;
  reduceMotion: boolean;
  /** Assistant cat tucked away at the bottom right edge. */
  assistantHidden: boolean;
  /** Play screen: how big the story's text is. */
  textSize: TextSize;
  storyText: StoryText;
  dialogue: Dialogue;
  asterisk: Asterisk;
  background: Background;
  /** Play screen: a small notice of what the engine read from each reply, with Undo. */
  changeNotices: boolean;
  /** Two soft notes when a reply is ready while WUPI isn't the window in use (lib/story/chime). */
  replySound: boolean;
  /** Text boxes: misspelled words get a magenta squiggle, right click lists fixes (lib/typing/spell). */
  autocorrect: boolean;
  /** Play screen: five next-word chips above the message box, like a phone keyboard (lib/typing/predict). */
  prediction: boolean;
  /** Words the player added to the dictionary from the right click menu. */
  dictionary: string[];
  /** A new version found at launch installs right away and WUPI opens again on it (auto), asks what to do
   *  (ask, shell/UpdatePrompt), or isn't looked for at all (manual: Settings > About and the paw
   *  menu still check). */
  updateMode: UpdateMode;
  /** A new version that comes out while WUPI is open says so in a bubble beside the paw (shell/UpdateAlert). */
  updateAlerts: boolean;
  /** The last version whose What's New was read (shell/WhatsNew). Empty until the first. */
  whatsNew: string;
  /** WUPI makes backups on its own, about one a day (src-tauri/src/backup.rs reads this). */
  autoBackup: boolean;
  systems: Systems;
}

const DEFAULTS: Prefs = {
  narration: NARRATION,
  tracking: TRACKING,
  callName: "",
  pronouns: "",
  description: "",
  distance: "miles",
  reduceMotion: false,
  assistantHidden: false,
  textSize: "medium",
  storyText: "soft",
  dialogue: "pink",
  asterisk: "gray",
  background: "vivid",
  changeNotices: true,
  replySound: true,
  autocorrect: true,
  prediction: false,
  dictionary: [],
  updateMode: "ask",
  updateAlerts: true,
  whatsNew: "",
  autoBackup: true,
  systems: SYSTEMS_ON,
};

/** A saved value only counts when it's still one of the choices. */
function oneOf<T extends string>(v: unknown, list: readonly { id: T }[], fallback: T): T {
  return list.find((x) => x.id === v)?.id ?? fallback;
}

/** Colors older versions offered, as the nearest one now. */
const OLD_STORY_TEXT: Record<string, StoryText> = { bright: "white", warm: "cream", cool: "sky", tinted: "blush" };
const OLD_DIALOGUE: Record<string, Dialogue> = { plain: "white" };

/**
 * App preferences live in the app section of Data\Settings\config.json (storage.rs). A copy is kept in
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
      // Drop fields older versions stored that no longer exist: profile questions since removed,
      // the accent pickers, Tone (the card sets it), Message Style, Living Sky, the Suggest
      // Choices switch (each story keeps its own, Chat.choicesOpen), and Ask Before Updating
      // (now updateMode).
      const {
        about: _a,
        genres: _g,
        avoid: _v,
        difficulty: _d,
        accent: _c,
        accentColor: _ac,
        choicesOpen: _o,
        tone: _t,
        chatStyle: _cs,
        livingSky: _ls,
        perspective,
        post: _po,
        length: _l,
        askUpdates,
        ...saved
      } = raw as Partial<Prefs> & {
        about?: string;
        genres?: string[];
        avoid?: string;
        difficulty?: string;
        accent?: string;
        accentColor?: string;
        choicesOpen?: boolean;
        tone?: string;
        chatStyle?: string;
        livingSky?: boolean;
        perspective?: string;
        post?: string;
        length?: string;
        askUpdates?: boolean;
      };
      // Settings saved before this version carried Normal as the background only because it
      // was the default then; Vivid is now.
      const older = !("updateMode" in saved);
      const background = older && saved.background === "normal" ? "vivid" : saved.background;
      const storyText = OLD_STORY_TEXT[saved.storyText as string] ?? saved.storyText;
      const dialogue = OLD_DIALOGUE[saved.dialogue as string] ?? saved.dialogue;
      // Blank while Settings still had Perspective only meant nothing was built in yet. Blank since is a choice.
      // Both stores persist defaults as full strings. Only upgrade exact copies, independently.
      const written = (text: unknown, start: string, prior: string) =>
        typeof text === "string" && text !== prior && (text.trim() || perspective === undefined) ? text : start;
      return {
        ...DEFAULTS,
        ...saved,
        narration: written(saved.narration, DEFAULTS.narration, previous.NARRATION),
        tracking: written(saved.tracking, DEFAULTS.tracking, previous.TRACKING),
        description: typeof saved.description === "string" ? saved.description : "",
        distance: oneOf(saved.distance, DISTANCES, DEFAULTS.distance),
        textSize: oneOf(saved.textSize, TEXT_SIZES, DEFAULTS.textSize),
        storyText: oneOf(storyText, STORY_TEXTS, DEFAULTS.storyText),
        dialogue: oneOf(dialogue, DIALOGUES, DEFAULTS.dialogue),
        asterisk: oneOf(saved.asterisk, ASTERISKS, DEFAULTS.asterisk),
        background: oneOf(background, BACKGROUNDS, DEFAULTS.background),
        updateMode: oneOf(saved.updateMode ?? (askUpdates === false ? "auto" : undefined), UPDATE_MODES, DEFAULTS.updateMode),
        updateAlerts: saved.updateAlerts !== false,
        whatsNew: typeof saved.whatsNew === "string" ? saved.whatsNew : "",
        systems: { ...SYSTEMS_OFF, ...saved.systems },
        dictionary: Array.isArray(saved.dictionary) ? saved.dictionary.filter((w): w is string => typeof w === "string") : [],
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
  /** Settings were read from disk; until then they're the copy kept in the WebView. */
  ready: boolean;
}

const Ctx = createContext<PrefsCtx | null>(null);

const saveToDisk = saveQueue<Prefs>((prefs) => invoke<void>("store_set_prefs", { prefs }),
  (e) => console.error("settings couldn't be saved", e));

const colorOf = <T extends string>(list: Swatch<T>[], id: T) => (list.find((x) => x.id === id) ?? list[0]).color;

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

  useLayoutEffect(() => {
    try {
      localStorage.setItem(KEY, JSON.stringify(prefs));
    } catch {
      /* storage unavailable */
    }
    if (read && isTauri()) saveToDisk(prefs);
    const root = document.documentElement;
    root.classList.toggle("reduce-motion", prefs.reduceMotion);
    // Appearance is plain CSS from here (index.css): the story's colors as custom properties,
    // the background as an attribute the stylesheet reads.
    root.style.setProperty("--story-text", colorOf(STORY_TEXTS, prefs.storyText));
    root.style.setProperty("--speech", colorOf(DIALOGUES, prefs.dialogue));
    root.style.setProperty("--asterisk", colorOf(ASTERISKS, prefs.asterisk));
    root.dataset.bg = prefs.background;
  }, [prefs, read]);

  // Every Settings change in the session log, once typing settles, as what changed from what.
  const logged = useRef<Prefs | null>(null);
  useEffect(() => {
    if (!read) return;
    if (!logged.current) {
      logged.current = prefs;
      return;
    }
    const t = window.setTimeout(() => {
      const was = logged.current;
      if (!was) return;
      const show = (v: unknown) => {
        const s = typeof v === "string" ? v : JSON.stringify(v);
        return s.length > 160 ? `${s.slice(0, 160)}...` : s;
      };
      const changed = (Object.keys(prefs) as (keyof Prefs)[]).filter((k) => k !== "narration" && k !== "tracking" && JSON.stringify(prefs[k]) !== JSON.stringify(was[k]));
      if (changed.length) log("info", `[settings] ${changed.map((k) => `${String(k)}: ${show(was[k])} -> ${show(prefs[k])}`).join("; ")}`);
      logged.current = prefs;
    }, 1200);
    return () => window.clearTimeout(t);
  }, [prefs, read]);

  const setPrefs = (patch: Partial<Prefs>) => setState((p) => ({ ...p, ...patch }));

  return <Ctx.Provider value={{ prefs, setPrefs, ready: read }}>{children}</Ctx.Provider>;
}

export function usePrefs() {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error("usePrefs must be used inside PrefsProvider");
  return ctx;
}
