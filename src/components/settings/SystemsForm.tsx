import { useEffect, useState, type ReactNode } from "react";
import { Toggle } from "@/components/common/Field";
import { usePrefs, type Systems } from "@/lib/prefs";
import { setupStatus } from "@/lib/setup";
import { cn } from "@/lib/utils";

type Key = keyof Systems;
type Group = "world" | "dice" | "people" | "economy" | "recaps";

/**
 * The engine's systems, a few switches at a time. Each switch turns a whole group on or off, and
 * a group sits dimmed while one it builds on is off. What each group holds, and why it needs the
 * others, mirrors Systems::settle in src-tauri/src/ai/systems.rs:
 * - Living World: the game master's facts, places, people and items, reading what changed after
 *   each reply, time of day, threads, scenario goals, events, and the wider world moving on.
 * - Dice Rolls: how actions turn out (the referee) and fight plans.
 * - Living People: people's feelings and plans, rumors spreading, and life out of sight.
 * - Economy: prices, buying and selling, and owned places. Rolls the referee's dice.
 * - Recaps: the Previously card after time away. Needs nothing.
 */
const GROUPS: { id: Group; label: string; keys: Key[]; needs?: Group[] }[] = [
  { id: "world", label: "Living World", keys: ["engineNarrator", "world", "tracker", "time", "archivist", "scenario", "events", "developer"] },
  { id: "dice", label: "Dice Rolls", keys: ["referee", "tactics"], needs: ["world"] },
  { id: "people", label: "Living People", keys: ["performer", "rumors", "offscreen"], needs: ["world"] },
  { id: "economy", label: "Economy", keys: ["economy"], needs: ["world", "dice"] },
  { id: "recaps", label: "Recaps", keys: ["recap"] },
];

function Row({ label, dim, children }: { label: string; dim?: boolean; children: ReactNode }) {
  return (
    <div className="flex min-h-16 items-center justify-between gap-6 border-b border-[var(--border)] py-4 last:border-b-0">
      <span className={cn("font-display text-[15px] font-medium tracking-wide transition-opacity duration-300", dim && "opacity-40")}>{label}</span>
      {children}
    </div>
  );
}

/** Which systems run beyond the narrator. Saved as they change; the next turn uses them. */
export function SystemsForm() {
  const { prefs, setPrefs } = usePrefs();
  const [online, setOnline] = useState(false);
  useEffect(() => {
    void setupStatus().then((st) => setOnline(st?.mode === "online"));
  }, []);
  const s = prefs.systems;
  // A group is on when all of it is; switching it sets all of it, so a mix left from older
  // versions settles the first time it's touched.
  const on = (g: Group) => GROUPS.find((x) => x.id === g)!.keys.every((k) => s[k]);
  const set = (g: Group, value: boolean) =>
    setPrefs({ systems: { ...s, ...Object.fromEntries(GROUPS.find((x) => x.id === g)!.keys.map((k) => [k, value])) } });
  // Online Only can't build a world: everything resting on it waits with it.
  const allowed = (g: Group) => !(online && g === "world");
  const runs = (g: Group): boolean => on(g) && allowed(g) && (GROUPS.find((x) => x.id === g)!.needs ?? []).every(runs);

  return (
    <>
      {online && (
        <p className="border-b border-[var(--border)] py-4 text-sm leading-relaxed text-muted-foreground">
          The Living World needs the AI on this PC, so it rests while WUPI runs Online Only, and everything built on it rests too. Recaps still work.
        </p>
      )}
      {GROUPS.map(({ id, label, needs }) => {
        const ready = allowed(id) && (needs ?? []).every(runs);
        return (
          <Row key={id} label={label} dim={!ready}>
            {/* Kept as set while dimmed, so turning what it needs back on brings it back as it was. */}
            <Toggle label={label} checked={on(id) && ready} disabled={!ready} onChange={(v) => set(id, v)} />
          </Row>
        );
      })}
    </>
  );
}
