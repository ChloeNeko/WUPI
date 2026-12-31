import { useMemo, useState } from "react";
import { usePrefs, type Distance } from "@/lib/app/prefs";

export type Route = [number | null, number | null, boolean, string, number];
type Node = { id: number; name: string; x: number; y: number; depth: number };

/** The most places drawn at once: the ones nearest to the place in the middle. */
const SHOWN = 22;
const WIDE = 150;
const TALL = 92;

const short = (name: string) => (name.length > 20 ? name.slice(0, 19).trimEnd() + "…" : name);
/** How far a way goes, in the player's units. Nothing for a doorway or a few steps. */
function far(km: number, unit: Distance): string {
  if (km < 0.3) return "";
  const n = unit === "miles" ? km / 1.609344 : km;
  return `${n < 10 ? +n.toFixed(1) : Math.round(n)} ${unit === "miles" ? "mi" : "km"}`;
}

/**
 * Places around `focus`, ring by ring, then pushed apart until names don't sit on each other.
 * The same places always land the same way, so the map doesn't jump between visits.
 */
function layout(focus: number, places: Map<number, string>, routes: Route[]): Node[] {
  const near = new Map<number, number[]>();
  for (const [a, b] of routes) {
    if (a === null || b === null) continue;
    near.set(a, [...(near.get(a) ?? []), b]);
    near.set(b, [...(near.get(b) ?? []), a]);
  }
  const nodes: Node[] = [{ id: focus, name: places.get(focus) ?? "", x: 0, y: 0, depth: 0 }];
  const seen = new Set([focus]);
  for (let i = 0; i < nodes.length && nodes.length < SHOWN; i++) {
    const from = nodes[i];
    const next = [...new Set(near.get(from.id) ?? [])].filter(id => !seen.has(id) && places.has(id)).slice(0, SHOWN - nodes.length);
    // Onward from where it came: a full circle around the middle, a fan further out.
    const out = Math.atan2(from.y, from.x);
    next.forEach((id, k) => {
      const turn = i === 0 ? (k / next.length) * Math.PI * 2 - Math.PI / 2 : out + (k - (next.length - 1) / 2) * 0.7;
      seen.add(id);
      nodes.push({ id, name: places.get(id)!, x: from.x + Math.cos(turn), y: from.y + Math.sin(turn), depth: from.depth + 1 });
    });
  }
  const at = new Map(nodes.map(n => [n.id, n]));
  const links = routes.flatMap(([a, b]) => (a !== null && b !== null && at.has(a) && at.has(b) ? [[at.get(a)!, at.get(b)!] as const] : []));
  for (let step = 0; step < 220; step++) {
    const ease = 0.12 * (1 - step / 220);
    for (const [a, b] of links) {
      const dx = b.x - a.x, dy = b.y - a.y, d = Math.hypot(dx, dy) || 0.01;
      const pull = ((d - 1) / d) * ease;
      a.x += dx * pull; a.y += dy * pull; b.x -= dx * pull; b.y -= dy * pull;
    }
    for (let i = 0; i < nodes.length; i++) {
      for (let j = i + 1; j < nodes.length; j++) {
        const a = nodes[i], b = nodes[j];
        const dx = b.x - a.x || 0.01 * (j - i), dy = b.y - a.y || 0.01, d = Math.hypot(dx, dy);
        if (d >= 1.5) continue;
        const push = ((1.5 - d) / d) * ease * 1.4;
        a.x -= dx * push; a.y -= dy * push; b.x += dx * push; b.y += dy * push;
      }
    }
  }
  return nodes;
}

interface JournalMapProps {
  places: [number, string][];
  routes: Route[];
  here: number | null;
  /** Another place moved to the middle, or null for where the player is. */
  onPick: (id: number | null) => void;
}

/** The places the player knows and the ways between them. A way seen but not followed ends in "?". */
export function JournalMap({ places, routes, here, onPick }: JournalMapProps) {
  const unit = usePrefs().prefs.distance;
  const names = useMemo(() => new Map(places), [places]);
  const [picked, setPicked] = useState<number>();
  const pick = (id?: number) => {
    setPicked(id);
    onPick(id ?? null);
  };
  const start = here !== null && names.has(here) ? here : places[0]?.[0];
  const focus = picked !== undefined && names.has(picked) ? picked : start;
  const drawn = useMemo(() => {
    if (focus === undefined) return null;
    const nodes = layout(focus, names, routes);
    const at = new Map(nodes.map(n => [n.id, { x: n.x * WIDE, y: n.y * TALL }]));
    const lines: { key: string; x1: number; y1: number; x2: number; y2: number; label: string; arrow: boolean; title: string }[] = [];
    const stubs: { key: string; x1: number; y1: number; x2: number; y2: number; title: string }[] = [];
    // Which ways the drawn lines leave each place, so an unexplored one goes where there's room.
    const taken = new Map<number, number[]>();
    for (const [a, b] of routes) {
      const p = a === null ? undefined : at.get(a), q = b === null ? undefined : at.get(b);
      if (!p || !q) continue;
      const turn = Math.atan2(q.y - p.y, q.x - p.x);
      taken.set(a!, [...(taken.get(a!) ?? []), turn]);
      taken.set(b!, [...(taken.get(b!) ?? []), turn > 0 ? turn - Math.PI : turn + Math.PI]);
    }
    const joined = new Set<string>();
    routes.forEach(([a, b, oneWay, terrain, km], i) => {
      const from = a === null ? undefined : at.get(a), to = b === null ? undefined : at.get(b);
      if (from && to) {
        const pair = oneWay ? `${a}>${b}` : `${Math.min(a!, b!)}-${Math.max(a!, b!)}`;
        if (joined.has(pair)) return;
        joined.add(pair);
        lines.push({ key: String(i), x1: from.x, y1: from.y, x2: to.x, y2: to.y, label: far(km, unit), arrow: oneWay, title: [terrain, far(km, unit), oneWay && "one way"].filter(Boolean).join(", ") });
      } else if ((from && b === null) || (to && a === null)) {
        const id = (from ? a : b)!;
        const p = (from ?? to)!;
        // Straight down is where the name goes.
        const used = [...(taken.get(id) ?? []), Math.PI / 2].sort((x, y) => x - y);
        const gaps = used.map((t, k) => ({ t, size: (used[k + 1] ?? used[0] + Math.PI * 2) - t }));
        const widest = gaps.reduce((x, y) => (y.size > x.size ? y : x));
        const middle = widest.t + widest.size / 2, turn = middle > Math.PI ? middle - Math.PI * 2 : middle;
        taken.set(id, [...(taken.get(id) ?? []), turn]);
        stubs.push({ key: String(i), x1: p.x, y1: p.y, x2: p.x + Math.cos(turn) * 62, y2: p.y + Math.sin(turn) * 48, title: `Unexplored ${terrain}` });
      }
    });
    const xs = [...at.values(), ...stubs.map(s => ({ x: s.x2, y: s.y2 }))];
    const left = Math.min(...xs.map(p => p.x)) - 80, right = Math.max(...xs.map(p => p.x)) + 80;
    const top = Math.min(...xs.map(p => p.y)) - 36, bottom = Math.max(...xs.map(p => p.y)) + 44;
    return { nodes, at, lines, stubs, box: [left, top, Math.max(right - left, 320), Math.max(bottom - top, 200)] };
  }, [focus, names, routes, unit]);

  if (!drawn || focus === undefined) return <p>No places discovered yet.</p>;
  const { nodes, at, lines, stubs, box } = drawn;
  const shown = new Set(nodes.map(n => n.id));
  const others = places.filter(([id]) => !shown.has(id));
  return <>
    <div className="journal-map"><svg viewBox={box.join(" ")} style={{ minWidth: Math.min(box[2] * 0.85, 570), maxWidth: box[2] * 1.25 }} role="group" aria-label={`Map around ${names.get(focus)}`}>
      <defs><marker id="journal-arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto"><path d="M0 0 8 4 0 8z" /></marker></defs>
      {lines.map(l => {
        const d = Math.hypot(l.x2 - l.x1, l.y2 - l.y1) || 1, ux = (l.x2 - l.x1) / d, uy = (l.y2 - l.y1) / d;
        return <g key={l.key}><title>{l.title}</title>
          <line x1={l.x1 + ux * 12} y1={l.y1 + uy * 12} x2={l.x2 - ux * 14} y2={l.y2 - uy * 14} markerEnd={l.arrow ? "url(#journal-arrow)" : undefined} />
          {l.label && <text className="is-far" x={(l.x1 + l.x2) / 2} y={(l.y1 + l.y2) / 2 - 4}>{l.label}</text>}
        </g>;
      })}
      {stubs.map(s => <g key={s.key} className="is-unknown"><title>{s.title}</title>
        <line x1={s.x1} y1={s.y1} x2={s.x2} y2={s.y2} /><text x={s.x2} y={s.y2 + 4}>?</text></g>)}
      {nodes.map(n => {
        const p = at.get(n.id)!;
        return <g key={n.id} className={n.id === here ? "is-place is-here" : "is-place"} role="button" tabIndex={0} aria-label={n.name + (n.id === here ? ", you are here" : "")}
          onClick={() => pick(n.id)} onKeyDown={e => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); pick(n.id); } }}>
          <title>{n.name}</title>
          <circle cx={p.x} cy={p.y} r={n.id === here ? 9 : 7} />
          <text x={p.x} y={p.y + 24}>{short(n.name)}</text>
        </g>;
      })}
    </svg></div>
    {focus !== start && <button onClick={() => pick()}>Back to where you are</button>}
    {!!others.length && <><h3>Elsewhere</h3>
      <div className="journal-chips">{others.map(([id, name]) => <button key={id} onClick={() => pick(id)}>{name}</button>)}</div></>}
  </>;
}
