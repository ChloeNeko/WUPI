import { useEffect, useState, type ReactNode } from "react";
import { Toggle } from "@/components/common/Field";
import { groupOn, SYSTEM_GROUPS, usePrefs, withGroup, type SystemGroup } from "@/lib/app/prefs";
import { setupStatus } from "@/lib/app/setup";
import { cn } from "@/lib/utils";

export function Row({ label, dim, children }: { label: string; dim?: boolean; children: ReactNode }) {
  return (
    <div className="flex min-h-16 items-center justify-between gap-6 border-b border-[var(--border)] py-5 last:border-b-0">
      <span className={cn("font-display text-[15px] font-semibold tracking-wide transition-opacity duration-300", dim && "opacity-40")}>{label}</span>
      {children}
    </div>
  );
}

/** Which systems run beyond the narrator, a group to a switch (prefs, SYSTEM_GROUPS). Saved as they
 *  change; the next turn uses them. A group sits dimmed while one it builds on is off. */
export function SystemsForm() {
  const { prefs, setPrefs } = usePrefs();
  const [online, setOnline] = useState(false);
  useEffect(() => {
    void setupStatus().then((st) => setOnline(st?.mode === "online"));
  }, []);
  const s = prefs.systems;
  const on = (g: SystemGroup) => groupOn(s, g);
  const set = (g: SystemGroup, value: boolean) => setPrefs({ systems: withGroup(s, g, value) });
  // Online only (a WUPI set up before 0.2.1, until its local model is in) can't build a world:
  // everything resting on it waits with it.
  const allowed = (g: SystemGroup) => !(online && g === "world");
  const runs = (g: SystemGroup): boolean => on(g) && allowed(g) && (SYSTEM_GROUPS.find((x) => x.id === g)!.needs ?? []).every(runs);

  return (
    <>
      {online && (
        <p className="border-b border-[var(--border)] py-4 text-sm leading-relaxed text-muted-foreground">
          Tracking needs the local model, so it rests until WUPI's local model is set up in Settings, under Local. Story Recap still works.
        </p>
      )}
      {SYSTEM_GROUPS.map(({ id, label, needs }) => {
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
