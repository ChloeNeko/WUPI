import { useEffect, useState, type ReactNode } from "react";
import { Toggle } from "@/components/common/Field";
import { SYSTEMS_OFF, usePrefs, type Systems } from "@/lib/prefs";
import { setupStatus } from "@/lib/setup";
import { cn } from "@/lib/utils";

type Key = keyof Systems;

/** Each system, and the ones it can't run without. A toggle whose needs are off sits dimmed. */
const LIST: { key: Key; label: string; needs?: Key[] }[] = [
  { key: "engineNarrator", label: "GM Prompt" },
  { key: "world", label: "World Building" },
  // The Referee's outcomes are only explained to the narrator by the GM Prompt; without it the
  // narrator judges outcomes itself and the two disagree. Mirrors Systems::settle in Rust.
  { key: "referee", label: "Referee", needs: ["world", "engineNarrator"] },
  { key: "economy", label: "Economy", needs: ["world", "referee"] },
  { key: "tracker", label: "Tracker", needs: ["world"] },
  { key: "performer", label: "Performer", needs: ["world"] },
  { key: "tactics", label: "Fight Tactics", needs: ["world", "referee", "performer"] },
  { key: "rumors", label: "Rumors", needs: ["world"] },
  { key: "events", label: "Events", needs: ["world"] },
  { key: "time", label: "Time of Day", needs: ["world"] },
  { key: "archivist", label: "Archivist", needs: ["world"] },
  { key: "scenario", label: "Scenario Goals", needs: ["world"] },
  { key: "offscreen", label: "Offscreen Life", needs: ["world"] },
  { key: "developer", label: "Developer", needs: ["world"] },
  { key: "recap", label: "Recap" },
];

/** What only runs on the local model, so rests in Online Only. Mirrors Systems::local_off in Rust. */
const LOCAL_ONLY: Key[] = ["world", "engineNarrator"];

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
  const set = (patch: Partial<Systems>) => setPrefs({ systems: { ...s, ...patch } });
  const allOn = LIST.every((x) => s[x.key]);
  const setAll = (on: boolean) => setPrefs({ systems: Object.fromEntries(Object.keys(SYSTEMS_OFF).map((k) => [k, on])) as unknown as Systems });
  // Online Only can't run these at all, whatever they're set to.
  const allowed = (k: Key) => !(online && LOCAL_ONLY.includes(k));

  return (
    <>
      {online && (
        <p className="border-b border-[var(--border)] py-4 text-sm leading-relaxed text-muted-foreground">
          WUPI runs Online Only, so World Building and the GM Prompt rest for now, and the systems built on them with it. Recap still runs.
        </p>
      )}
      <Row label="All Systems">
        <Toggle label="All Systems" checked={allOn} onChange={setAll} />
      </Row>
      {LIST.map(({ key, label, needs }) => {
        // Ready when everything it needs really runs, needs of needs included.
        const runs = (k: Key): boolean => s[k] && allowed(k) && (LIST.find((x) => x.key === k)?.needs ?? []).every(runs);
        const ready = allowed(key) && (needs ?? []).every(runs);
        return (
          <Row key={key} label={label} dim={!ready}>
            {/* Kept as set while dimmed, so turning its needs back on brings it back as it was. */}
            <Toggle label={label} checked={s[key] && ready} disabled={!ready} onChange={(on) => set({ [key]: on })} />
          </Row>
        );
      })}
    </>
  );
}
