import { useEffect, useState, type ReactNode } from "react";
import { Toggle } from "@/components/common/Field";
import { usePrefs, type Systems } from "@/lib/prefs";
import { setupStatus } from "@/lib/setup";
import { cn } from "@/lib/utils";

type Key = keyof Systems;
type Group = "recap" | "skill" | "player" | "npc" | "world";

/**
 * The engine's systems, a few switches at a time. Each switch turns a whole group on or off, and
 * a group sits dimmed while one it builds on is off. What each group holds, and why it needs the
 * others, mirrors Systems::settle in src-tauri/src/ai/systems.rs:
 * - Story Recap: the Previously card after time away. Needs nothing.
 * - Skill Check: how actions turn out (the referee's dice) and fight plans.
 * - Player Tracking: reading what changed after each reply, and the player's threads.
 * - NPC Tracking: people's feelings and plans, rumors spreading, and life out of sight.
 * - World Tracking: the game master's facts, places, people and items, time of day, scenario
 *   goals, events, the wider world moving on, and the economy (prices, buying and selling, owned
 *   places; the economy also rolls the referee's dice, so it rests while Skill Check is off).
 */
const GROUPS: { id: Group; label: string; keys: Key[]; needs?: Group[] }[] = [
  { id: "recap", label: "Story Recap", keys: ["recap"] },
  { id: "skill", label: "Skill Check", keys: ["referee", "tactics"], needs: ["world"] },
  { id: "player", label: "Player Tracking", keys: ["tracker", "archivist"], needs: ["world"] },
  { id: "npc", label: "NPC Tracking", keys: ["performer", "rumors", "offscreen"], needs: ["world"] },
  { id: "world", label: "World Tracking", keys: ["engineNarrator", "world", "time", "scenario", "events", "developer", "economy"] },
];

export function Row({ label, dim, children }: { label: string; dim?: boolean; children: ReactNode }) {
  return (
    <div className="flex min-h-16 items-center justify-between gap-6 border-b border-[var(--border)] py-5 last:border-b-0">
      <span className={cn("font-display text-[15px] font-semibold tracking-wide transition-opacity duration-300", dim && "opacity-40")}>{label}</span>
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
  // Online only (a WUPI set up before 0.2.1, until its local model is in) can't build a world:
  // everything resting on it waits with it.
  const allowed = (g: Group) => !(online && g === "world");
  const runs = (g: Group): boolean => on(g) && allowed(g) && (GROUPS.find((x) => x.id === g)!.needs ?? []).every(runs);

  return (
    <>
      {online && (
        <p className="border-b border-[var(--border)] py-4 text-sm leading-relaxed text-muted-foreground">
          Tracking needs the local model, so it rests until WUPI's local model is set up in Settings, under Local. Story Recap still works.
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
