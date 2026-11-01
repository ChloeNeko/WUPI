import { createContext, useContext, useEffect, useState, type ReactNode } from "react";

export const ACCENTS = [
  { id: "pink", label: "Pink", value: "var(--pastel-pink)" },
  { id: "lavender", label: "Lavender", value: "var(--pastel-lavender)" },
  { id: "sky", label: "Sky", value: "var(--pastel-sky)" },
  { id: "mint", label: "Mint", value: "var(--pastel-mint)" },
  { id: "peach", label: "Peach", value: "var(--pastel-peach)" },
  { id: "butter", label: "Butter", value: "var(--pastel-butter)" },
] as const;

export type AccentId = (typeof ACCENTS)[number]["id"];

export const PRONOUNS = ["He/Him", "She/Her", "They/Them"] as const;

export type Tone = "light" | "balanced" | "dark";
export type Perspective = "first" | "second" | "third";
export type ResponseLength = "short" | "medium" | "long";
export type ChatStyle = "story" | "bubbles";

/** Who the user is and how they like their stories. Lives in Settings > Profile and saves as it changes. */
export interface Profile {
  /** What WUPI calls the user. */
  callName: string;
  pronouns: string;
  tone: Tone;
  perspective: Perspective;
  length: ResponseLength;
}

export interface Prefs extends Profile {
  accent: AccentId;
  reduceMotion: boolean;
  /** Assistant cat tucked away at the bottom right edge. */
  assistantHidden: boolean;
  /** Play screen: narrator as prose (story) or both sides in bubbles. */
  chatStyle: ChatStyle;
  /** Play screen: the choices drawer is open. Closed means no choices are generated. */
  choicesOpen: boolean;
}

const DEFAULTS: Prefs = {
  callName: "",
  pronouns: "",
  tone: "balanced",
  perspective: "second",
  length: "medium",
  accent: "pink",
  reduceMotion: false,
  assistantHidden: false,
  chatStyle: "story",
  choicesOpen: false,
};

const KEY = "wupi.prefs.v1";

function load(): Prefs {
  try {
    const raw = localStorage.getItem(KEY);
    if (raw) {
      // Drop fields older versions stored that no longer exist.
      const { about: _a, genres: _g, avoid: _v, difficulty: _d, description: _s, ...saved } = JSON.parse(raw) as Partial<Prefs> & {
        about?: string;
        description?: string;
        genres?: string[];
        avoid?: string;
        difficulty?: string;
      };
      return { ...DEFAULTS, ...saved };
    }
  } catch {
    /* storage unavailable */
  }
  return DEFAULTS;
}

interface PrefsCtx {
  prefs: Prefs;
  setPrefs: (patch: Partial<Prefs>) => void;
}

const Ctx = createContext<PrefsCtx | null>(null);

export function PrefsProvider({ children }: { children: ReactNode }) {
  const [prefs, setState] = useState<Prefs>(load);

  useEffect(() => {
    try {
      localStorage.setItem(KEY, JSON.stringify(prefs));
    } catch {
      /* storage unavailable */
    }
    const root = document.documentElement;
    const accent = ACCENTS.find((a) => a.id === prefs.accent) ?? ACCENTS[0];
    root.style.setProperty("--primary", accent.value);
    root.classList.toggle("reduce-motion", prefs.reduceMotion);
  }, [prefs]);

  const setPrefs = (patch: Partial<Prefs>) => setState((p) => ({ ...p, ...patch }));

  return <Ctx.Provider value={{ prefs, setPrefs }}>{children}</Ctx.Provider>;
}

export function usePrefs() {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error("usePrefs must be used inside PrefsProvider");
  return ctx;
}
