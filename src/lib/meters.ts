/** Something a story keeps count of for its player character (world/meters.rs). */
export interface Meter {
  id: string;
  label: string;
  initial: number;
  min: number;
  max: number;
  /** What a day changes by itself. */
  daily: number;
  enabled: boolean;
  /** What raises it and what lowers it in the story. With neither, only the player's words do. */
  rises: string;
  falls: string;
  /** Words for how it stands, lowest first. */
  levels: string[];
  /** The end that makes what the player character does harder. */
  weighs: "" | "low" | "high";
}

/** The most one story keeps (meters.rs MOST). */
export const MOST_METERS = 12;

const meter = (label: string, rest: Partial<Meter> = {}): Omit<Meter, "id"> => ({
  label, initial: 50, min: 0, max: 100, daily: 0, enabled: true, rises: "", falls: "", levels: [], weighs: "", ...rest,
});

/** Ready to use, or to change. */
export const METER_STARTS: Omit<Meter, "id">[] = [
  meter("Sanity", {
    initial: 90,
    rises: "real rest, comfort, making sense of something terrible",
    falls: "horrors, isolation, things that should not be possible",
    levels: ["shattered", "breaking", "frayed", "uneasy", "steady"],
    weighs: "low",
  }),
  meter("Reputation", {
    rises: "help, fairness or bravery that others see or hear of",
    falls: "crimes, cruelty or broken promises that others see or hear of",
    levels: ["despised", "distrusted", "unknown", "respected", "celebrated"],
  }),
  meter("Corruption", {
    initial: 0,
    rises: "using forbidden power, cruelty for its own sake",
    falls: "sacrifice, atonement, cleansing",
    levels: ["untouched", "tainted", "twisted", "consumed"],
    weighs: "high",
  }),
];

export const newMeter = (start: Omit<Meter, "id"> = meter("", { initial: 10 })): Meter => ({ ...start, levels: [...start.levels], id: crypto.randomUUID() });

const line = (s: unknown, most: number) => [...String(s ?? "").replace(/[<>{}|]|\p{Cc}/gu, " ").replace(/\s+/g, " ").trim()].slice(0, most).join("").trim();
/** A name the engine takes (journal.rs label): letters, digits, spaces, hyphens and apostrophes, a letter first. */
const named = (s: unknown) => line(String(s ?? "").normalize("NFC").replace(/[`\u2018\u2019]/g, "'").replace(/[^\p{L}\p{N} '-]/gu, " ").replace(/^[^\p{L}]+/u, ""), 36);
const whole = (n: unknown) => Math.min(1_000_000, Math.max(-1_000_000, Math.trunc(Number(n)) || 0));

/** Meters as the engine takes them: tidy words, whole numbers in range, nameless ones left out. */
export function soundMeters(list: Partial<Meter>[] | undefined): Meter[] {
  return (list ?? []).flatMap((m) => {
    const label = named(m.label);
    if (!label || !m.id) return [];
    const min = whole(m.min);
    const max = Math.max(min + 1, whole(m.max ?? 100));
    const levels = (m.levels ?? []).map((l) => line(l, 32)).filter(Boolean).slice(0, 8);
    return [{
      id: m.id, label, min, max,
      initial: Math.min(max, Math.max(min, whole(m.initial))),
      daily: whole(m.daily),
      enabled: m.enabled !== false,
      rises: line(m.rises, 160),
      falls: line(m.falls, 160),
      levels: levels.length > 1 ? levels : [],
      weighs: m.weighs === "low" || m.weighs === "high" ? m.weighs : "",
    }];
  });
}
