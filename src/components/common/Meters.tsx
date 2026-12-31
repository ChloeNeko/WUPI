import { Plus, WandSparkles } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Input } from "@/components/common/Field";
import { assistMeter } from "@/lib/cards/designer";
import { log } from "@/lib/app/log";
import { METER_STARTS, MOST_METERS, newMeter, soundMeters, type Meter } from "@/lib/story/meters";

const FIELD = "h-10 min-w-0 px-3 text-sm";
const BUTTON = "rounded-xl px-3 py-1.5 text-sm text-muted-foreground outline-none transition-colors duration-200 hover:bg-white/[0.06] hover:text-foreground focus-visible:bg-white/[0.06]";

function Labeled({ label, wide, children }: { label: string; wide?: boolean; children: ReactNode }) {
  return (
    <label className={`flex min-w-0 flex-col gap-1 text-sm text-muted-foreground ${wide ? "col-span-full" : ""}`}>
      {label}
      {children}
    </label>
  );
}

/** A whole number that can be typed freely, a minus sign or an empty box included. */
function Whole({ value, disabled, onChange }: { value: number; disabled?: boolean; onChange: (n: number) => void }) {
  const [typed, setTyped] = useState<string | null>(null);
  return (
    <Input
      className={FIELD}
      inputMode="numeric"
      disabled={disabled}
      value={typed ?? String(value)}
      onChange={(e) => {
        const text = e.target.value.replace(/[^\d-]/g, "").slice(0, 8);
        setTyped(text);
        onChange(Math.trunc(Number(text)) || 0);
      }}
      onBlur={() => setTyped(null)}
    />
  );
}

/** Levels as one line, lowest first, with commas between. */
function Levels({ value, onChange }: { value: string[]; onChange: (levels: string[]) => void }) {
  const [typed, setTyped] = useState<string | null>(null);
  return (
    <Input
      className={FIELD}
      placeholder="Broken, shaken, steady"
      maxLength={260}
      value={typed ?? value.join(", ")}
      onChange={(e) => {
        setTyped(e.target.value);
        onChange(e.target.value.split(",").map((l) => l.trim()).filter(Boolean));
      }}
      onBlur={() => setTyped(null)}
    />
  );
}

/** A meter from the player's own words: the AI fills it in, and it's theirs to change like any other. */
function Describe({ taken, onMeter }: { taken: string[]; onMeter: (m: Meter) => void }) {
  const [words, setWords] = useState("");
  const [state, setState] = useState<"" | "busy" | "failed">("");
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);
  const add = useRef(onMeter);
  add.current = onMeter;
  const go = async () => {
    if (state === "busy" || !words.trim()) return;
    setState("busy");
    try {
      const [m] = soundMeters([newMeter(await assistMeter(words, taken))]);
      if (!m) throw new Error("nothing came back");
      if (!live.current) return;
      add.current(m);
      setWords("");
      setState("");
    } catch (e) {
      log("warn", `[designer] a meter couldn't be written: ${String(e)}`);
      if (live.current) setState("failed");
    }
  };
  return (
    <div className="flex flex-col gap-1">
      <div className="relative">
        <Input
          className={`${FIELD} w-full pr-11`}
          placeholder="Describe a Meter"
          aria-label="Describe a Meter"
          maxLength={600}
          value={words}
          disabled={state === "busy"}
          onChange={(e) => {
            setWords(e.target.value);
            setState("");
          }}
          onKeyDown={(e) => {
            if (e.key !== "Enter") return;
            e.preventDefault();
            void go();
          }}
        />
        <button
          type="button"
          className={`assist-btn meter-wand ${state === "busy" ? "is-busy" : ""}`}
          aria-label="Write Meter"
          disabled={!words.trim() && state !== "busy"}
          onClick={() => void go()}
        >
          <WandSparkles strokeWidth={2.1} aria-hidden />
        </button>
      </div>
      {state === "failed" && <p role="alert" className="px-3 text-sm text-muted-foreground">Couldn't write that. Try again.</p>}
    </div>
  );
}

interface MetersProps {
  value: Meter[];
  onChange: (meters: Meter[]) => void;
  /** In a story: these are in use, so their name and range stay, and they're switched off instead of removed. */
  inUse?: string[];
}

/** The meters a card gives its stories, or a story's own. */
export function Meters({ value, onChange, inUse }: MetersProps) {
  const patch = (id: string, change: Partial<Meter>) => onChange(value.map((m) => (m.id === id ? { ...m, ...change } : m)));
  const taken = value.map((m) => m.label.trim().toLowerCase());
  const full = value.length >= MOST_METERS;
  return (
    <div className="flex flex-col gap-3">
      {value.map((m) => {
        const kept = inUse?.includes(m.id);
        return (
          <div key={m.id} role="group" className="flex flex-col gap-3 rounded-2xl border border-[var(--border)] p-4" aria-label={m.label || "New Meter"}>
            <div className="grid gap-3">
              <Labeled label="Name">
                <Input className={FIELD} value={m.label} disabled={kept} maxLength={36} onChange={(e) => patch(m.id, { label: e.target.value })} />
              </Labeled>
              <Labeled label="Rises with">
                <Input className={FIELD} value={m.rises} maxLength={160} onChange={(e) => patch(m.id, { rises: e.target.value })} />
              </Labeled>
              <Labeled label="Falls with">
                <Input className={FIELD} value={m.falls} maxLength={160} onChange={(e) => patch(m.id, { falls: e.target.value })} />
              </Labeled>
              <Labeled label="Levels, lowest first">
                <Levels value={m.levels} onChange={(levels) => patch(m.id, { levels })} />
              </Labeled>
            </div>
            <details>
              <summary className="cursor-pointer text-sm text-muted-foreground">More</summary>
              <div className="mt-3 grid grid-cols-2 gap-3 sm:grid-cols-4">
                <Labeled label="Start"><Whole value={m.initial} disabled={kept} onChange={(initial) => patch(m.id, { initial })} /></Labeled>
                <Labeled label="Lowest"><Whole value={m.min} disabled={kept} onChange={(min) => patch(m.id, { min })} /></Labeled>
                <Labeled label="Highest"><Whole value={m.max} disabled={kept} onChange={(max) => patch(m.id, { max })} /></Labeled>
                <Labeled label="Each day"><Whole value={m.daily} onChange={(daily) => patch(m.id, { daily })} /></Labeled>
                <Labeled label="Makes things harder" wide>
                  <select
                    className="h-10 w-full rounded-2xl border border-[var(--input)] bg-[var(--card)] px-3 text-sm text-foreground outline-none"
                    value={m.weighs}
                    onChange={(e) => patch(m.id, { weighs: e.target.value as Meter["weighs"] })}
                  >
                    <option value="">Never</option>
                    <option value="low">When low</option>
                    <option value="high">When high</option>
                  </select>
                </Labeled>
              </div>
            </details>
            {kept ? (
              <label className="flex items-center gap-2 text-sm text-muted-foreground">
                <input type="checkbox" checked={m.enabled} onChange={(e) => patch(m.id, { enabled: e.target.checked })} />
                In use
              </label>
            ) : (
              <button type="button" className={`${BUTTON} self-start`} onClick={() => onChange(value.filter((x) => x.id !== m.id))}>
                Remove
              </button>
            )}
          </div>
        );
      })}
      {!full && <Describe taken={value.map((m) => m.label)} onMeter={(m) => onChange([...value, m])} />}
      {!full && (
        <div className="flex flex-wrap items-center gap-1">
          <button type="button" className={`${BUTTON} inline-flex items-center gap-1.5`} onClick={() => onChange([...value, newMeter()])}>
            <Plus className="size-4" strokeWidth={2.4} aria-hidden />
            New Meter
          </button>
          {METER_STARTS.filter((s) => !taken.includes(s.label.toLowerCase())).map((s) => (
            <button key={s.label} type="button" className={BUTTON} onClick={() => onChange([...value, newMeter(s)])}>
              {s.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
