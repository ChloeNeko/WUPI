import { useEffect, useRef, useState, type CSSProperties } from "react";

const NOISE =
  "url(\"data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='160' height='160'><filter id='n'><feTurbulence type='fractalNoise' baseFrequency='0.85' numOctaves='3' stitchTiles='stitch'/><feColorMatrix values='0 0 0 0 1  0 0 0 0 1  0 0 0 0 1  0 0 0 0.5 0'/></filter><rect width='100%' height='100%' filter='url(%23n)'/></svg>\")";

/** Seeded, so the field of stars is the same every time WUPI opens. */
function seeded(seed: number) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const between = (lo: number, hi: number) => lo + Math.random() * (hi - lo);
const pick = <T,>(xs: readonly T[]): T => xs[Math.floor(Math.random() * xs.length)];

/** Mostly white and pale lavender, with the odd pastel one. */
const WHITES = ["255,255,255", "238,228,255"];
const PASTELS = ["255,212,234", "204,230,255", "255,243,204", "204,246,228", "226,214,255"];

function star(g: CanvasRenderingContext2D, x: number, y: number, r: number, a: number, tint: string) {
  if (r > 1.05) {
    const glow = g.createRadialGradient(x, y, 0, x, y, r * 5);
    glow.addColorStop(0, `rgba(${tint},${a * 0.32})`);
    glow.addColorStop(1, `rgba(${tint},0)`);
    g.fillStyle = glow;
    g.beginPath();
    g.arc(x, y, r * 5, 0, Math.PI * 2);
    g.fill();
  }
  g.fillStyle = `rgba(${tint},${a})`;
  g.beginPath();
  g.arc(x, y, r, 0, Math.PI * 2);
  g.fill();
}

function fit(canvas: HTMLCanvasElement) {
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const w = window.innerWidth;
  const h = window.innerHeight;
  canvas.width = Math.round(w * dpr);
  canvas.height = Math.round(h * dpr);
  const g = canvas.getContext("2d");
  g?.setTransform(dpr, 0, 0, dpr, 0, 0);
  g?.clearRect(0, 0, w, h);
  return { g, w, h };
}

/**
 * Paints one layer of stars. Layer 0 is the steady sky; the others are sparser and fade in and
 * out in CSS, which is all the twinkling there is: nothing is redrawn per frame, so the sky
 * costs the GPU next to nothing while the model is writing.
 */
function paintStars(canvas: HTMLCanvasElement, layer: number) {
  const { g, w, h } = fit(canvas);
  if (!g) return;
  const rand = seeded(layer * 7919 + 17);
  const count = Math.round((layer === 0 ? 240 : 64) * ((w * h) / (1920 * 1080)));
  for (let i = 0; i < count; i++) {
    const x = rand() * w;
    // Thicker toward the top, thinning out before the hills.
    const y = Math.pow(rand(), 1.5) * h * 0.8;
    const r = 0.35 + Math.pow(rand(), 4) * 1.5;
    const a = 0.25 + rand() * 0.6;
    const tint = rand() < 0.74 ? WHITES[rand() < 0.5 ? 0 : 1] : PASTELS[Math.floor(rand() * PASTELS.length)];
    star(g, x, y, r, a, tint);
  }
}

/* Constellations: stars in a unit box and the lines between them. Stars left out of every line
   (a cat's eyes, a fish's eye) shine on their own. */
type Figure = { name: string; stars: [number, number][]; lines: [number, number][] };
const ring = (n: number, from = 0): [number, number][] => Array.from({ length: n }, (_, i) => [from + i, from + ((i + 1) % n)]);
const chain = (n: number, from = 0): [number, number][] => Array.from({ length: n - 1 }, (_, i) => [from + i, from + i + 1]);

const FIGURES: Figure[] = [
  {
    name: "paw",
    stars: [[0.14, 0.46], [0.36, 0.2], [0.64, 0.2], [0.86, 0.46], [0.5, 0.56], [0.27, 0.8], [0.5, 0.93], [0.73, 0.8]],
    lines: [...chain(4), [4, 5], [5, 6], [6, 7], [7, 4]],
  },
  {
    name: "cat",
    stars: [[0.2, 0.45], [0.24, 0.04], [0.5, 0.3], [0.76, 0.04], [0.8, 0.45], [0.7, 0.84], [0.5, 0.95], [0.3, 0.84], [0.38, 0.56], [0.62, 0.56]],
    lines: ring(8),
  },
  {
    name: "fish",
    stars: [[0, 0.22], [0, 0.78], [0.26, 0.5], [0.56, 0.24], [1, 0.5], [0.56, 0.76], [0.8, 0.44]],
    lines: [[0, 2], [1, 2], [2, 3], [3, 4], [4, 5], [5, 2], [0, 1]],
  },
  {
    name: "crown",
    stars: [[0.1, 0.88], [0, 0.28], [0.3, 0.56], [0.5, 0.08], [0.7, 0.56], [1, 0.28], [0.9, 0.88]],
    lines: ring(7),
  },
  {
    name: "key",
    stars: [[0.04, 0.5], [0.18, 0.3], [0.32, 0.5], [0.18, 0.7], [1, 0.5], [0.8, 0.5], [0.8, 0.74], [0.93, 0.5], [0.93, 0.7]],
    lines: [...ring(4), [2, 5], [5, 7], [7, 4], [5, 6], [7, 8]],
  },
  {
    name: "sword",
    stars: [[0.5, 0], [0.5, 0.66], [0.26, 0.66], [0.74, 0.66], [0.5, 0.88], [0.5, 1]],
    lines: [[0, 1], [2, 1], [1, 3], [1, 4], [4, 5]],
  },
  {
    name: "moon",
    stars: [[0.58, 0.02], [0.26, 0.12], [0.06, 0.4], [0.08, 0.68], [0.3, 0.92], [0.62, 0.98], [0.4, 0.76], [0.3, 0.5], [0.38, 0.24]],
    lines: ring(9),
  },
  {
    name: "lantern",
    stars: [[0.5, 0], [0.3, 0.2], [0.7, 0.2], [0.18, 0.55], [0.82, 0.55], [0.32, 0.9], [0.68, 0.9], [0.5, 0.55]],
    lines: [[0, 1], [0, 2], [1, 3], [2, 4], [3, 5], [4, 6], [5, 6], [1, 2]],
  },
];

/** Where a figure sits, as fractions of the window so a resize keeps it in place. */
type Placed = { figure: Figure; x: number; y: number; size: number; turn: number; flip: boolean; tint: string };

/**
 * A fresh set of constellations, never the figures or the spots of the last set. They keep to
 * the margins beside the page when there's room for them there.
 */
function placeFigures(before: Placed[]): Placed[] {
  const w = window.innerWidth;
  const h = window.innerHeight;
  const scale = Math.min(w, h) / 1080;
  const margin = (w - 1140) / 2;
  const sides = margin > 150 * scale + 40;
  const count = sides ? (w > 2300 ? 3 : 2) : 1;
  const used = new Set(before.map((p) => p.figure.name));
  const pool = FIGURES.filter((f) => !used.has(f.name)).sort(() => Math.random() - 0.5);
  const out: Placed[] = [];
  for (let n = 0; n < count && pool.length; n++) {
    const size = between(96, 150) * Math.max(scale, 0.7);
    // Alternate sides so two figures never crowd one margin.
    const left = n % 2 === 0 ? Math.random() < 0.5 : !(out[0].x < 0.5);
    let best: { x: number; y: number } | null = null;
    for (let tries = 0; tries < 40; tries++) {
      const px = sides
        ? left
          ? between(w * 0.025, Math.max(w * 0.03, margin - size - 30))
          : between(Math.min(w * 0.97 - size, w - margin + 30), w * 0.975 - size)
        : between(w * 0.04, w * 0.96 - size);
      const py = between(h * 0.07, h * 0.6 - size);
      const cx = (px + size / 2) / w;
      const cy = (py + size / 2) / h;
      const clear = [...before, ...out].every((p) => Math.hypot((p.x - cx) * w, (p.y - cy) * h) > (p.size + size) * 0.85);
      best = { x: cx, y: cy };
      if (clear) break;
    }
    if (best) out.push({ figure: pool[n], ...best, size, turn: between(-0.4, 0.4), flip: Math.random() < 0.5, tint: pick(PASTELS) });
  }
  return out;
}

function paintFigures(canvas: HTMLCanvasElement, placed: Placed[]) {
  const { g, w, h } = fit(canvas);
  if (!g) return;
  for (const p of placed) {
    const cos = Math.cos(p.turn);
    const sin = Math.sin(p.turn);
    const at = ([sx, sy]: [number, number]): [number, number] => {
      const dx = ((p.flip ? 1 - sx : sx) - 0.5) * p.size;
      const dy = (sy - 0.5) * p.size;
      return [p.x * w + dx * cos - dy * sin, p.y * h + dx * sin + dy * cos];
    };
    const pts = p.figure.stars.map(at);
    g.lineWidth = 1;
    g.strokeStyle = "rgba(238,228,255,0.14)";
    g.beginPath();
    for (const [a, b] of p.figure.lines) {
      g.moveTo(...pts[a]);
      g.lineTo(...pts[b]);
    }
    g.stroke();
    const linked = new Set(p.figure.lines.flat());
    pts.forEach(([x, y], i) => star(g, x, y, linked.has(i) ? 1.4 : 1.15, linked.has(i) ? 0.92 : 0.8, i % 3 ? WHITES[0] : p.tint));
  }
}

/* Sky events: now and then, something happens up there. */
type Spawn = (sky: HTMLElement, near: HTMLElement, land: HTMLElement) => number;

/** Adds a short lived element and takes it away again after `ms`. */
function spawn(host: HTMLElement, className: string, style: Record<string, string | number>, ms: number) {
  const el = document.createElement("span");
  el.className = className;
  for (const [k, v] of Object.entries(style)) el.style.setProperty(k, String(v));
  host.appendChild(el);
  window.setTimeout(() => el.remove(), ms + 400);
  return el;
}

/** A streak, heading down to the left or the right. */
function streak(host: HTMLElement, x: number, y: number, angle: number, length: number, dist: number, ms: number, delay = 0, cls = "sky-ev-shoot") {
  spawn(host, cls, { left: `${x}%`, top: `${y}%`, width: `${length}px`, "--angle": `${angle}deg`, "--dist": `${dist}vw`, "animation-duration": `${ms}ms`, "animation-delay": `${delay}ms` }, ms + delay);
}
const heading = () => (Math.random() < 0.5 ? between(144, 162) : between(18, 36));

const EVENTS: { weight: number; run: Spawn; night?: boolean }[] = [
  // A shooting star.
  { weight: 30, night: true, run: (sky) => (streak(sky, between(15, 85), between(4, 30), heading(), between(110, 170), between(26, 44), 1300), 1700) },
  // A meteor shower: a handful of streaks from the same corner of the sky.
  {
    weight: 10,
    night: true,
    run: (sky) => {
      const angle = heading();
      const x = between(25, 75);
      const y = between(4, 18);
      const n = 4 + Math.floor(Math.random() * 3);
      for (let i = 0; i < n; i++) streak(sky, x + between(-12, 12), y + between(-4, 10), angle + between(-3, 3), between(70, 130), between(16, 30), between(900, 1300), i * between(220, 520));
      return 4200;
    },
  },
  // A comet, slow and nearly level, its tail long behind it.
  { weight: 9, night: true, run: (sky) => (streak(sky, between(30, 70), between(6, 22), Math.random() < 0.5 ? between(168, 176) : between(4, 12), between(220, 300), between(46, 62), between(11000, 14000), 0, "sky-ev-comet"), 14500) },
  // A star that flares bright for a moment.
  { weight: 16, night: true, run: (sky) => (spawn(sky, "sky-ev-flare", { left: `${between(6, 94)}%`, top: `${between(5, 52)}%`, "--spin": `${between(-30, 30)}deg` }, 2600), 2600) },
  // A sky lantern, let go from somewhere beyond the hills.
  { weight: 14, run: (_, near) => (spawn(near, "sky-ev-lantern", { left: `${between(12, 88)}%`, "--sway": `${between(-1, 1) < 0 ? -1 : 1}` }, 19000), 19000) },
  // A wisp of cloud drifting past.
  { weight: 9, run: (_, near) => (spawn(near, "sky-ev-cloud", { top: `${between(8, 34)}%`, "--from": Math.random() < 0.5 ? "-1" : "1", width: `${between(22, 34)}vw` }, 42000), 42000) },
  // The cat on the hill twitches an ear.
  { weight: 8, run: (_, __, land) => (flash(land.querySelector(".sky-cat"), "is-twitch", 1200), 1200) },
  // Someone passes the tower window.
  { weight: 7, run: (_, __, land) => (flash(land.querySelector(".sky-window"), "is-passing", 2400), 2400) },
];

function flash(el: Element | null, cls: string, ms: number) {
  if (!el) return;
  el.classList.remove(cls);
  void (el as HTMLElement).getBoundingClientRect?.();
  el.classList.add(cls);
  window.setTimeout(() => el.classList.remove(cls), ms);
}

function stillSky() {
  return document.documentElement.classList.contains("reduce-motion") || window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/** Fireflies over the hills: where each one floats, how long its loop is, when it starts. */
const MOTES: [left: number, bottom: number, seconds: number, delay: number][] = [
  [7, 15, 19, 0],
  [18, 23, 24, -7],
  [31, 13, 21, -13],
  [46, 20, 26, -4],
  [61, 12, 22, -16],
  [74, 22, 25, -10],
  [90, 16, 20, -2],
];

/**
 * The sky behind every glass surface: a night over a far country. Slow aurora in the color of
 * wherever you are (--sky-tint), stars with a few constellations among them (new ones on every
 * page), hills on the horizon with a lit tower and a cat watching it all, and now and then
 * something in the sky. It follows the time of day through html[data-sky] (lib/app/sky.ts).
 * While a story is open (`matte`) it all fades to a plain dark matte, so the story has the
 * screen to itself and the sky stops running. A story with a background of its own (`image`,
 * from the story or its card) shows that picture over the matte instead, kept dim.
 */
export function Backdrop({ matte = false, reroll = "", image = null }: { matte?: boolean; reroll?: string; image?: string | null }) {
  const layers = useRef<(HTMLCanvasElement | null)[]>([]);
  const figures = useRef<(HTMLCanvasElement | null)[]>([]);
  const placed = useRef<Placed[]>([]);
  const front = useRef(0);
  const sky = useRef<HTMLDivElement>(null);
  const near = useRef<HTMLDivElement>(null);
  const land = useRef<HTMLDivElement>(null);

  useEffect(() => {
    document.documentElement.dataset.backdrop = matte ? "matte" : "sky";
  }, [matte]);

  // The picture stays while it fades out, so taking it away doesn't blink.
  const [photo, setPhoto] = useState(image);
  useEffect(() => {
    if (image) setPhoto(image);
    document.documentElement.dataset.photo = image ? "true" : "false";
  }, [image]);

  // The fixed stars, redrawn only when the window changes size.
  useEffect(() => {
    const draw = () => {
      layers.current.forEach((c, i) => c && paintStars(c, i));
      const c = figures.current[front.current];
      if (c) paintFigures(c, placed.current);
    };
    draw();
    let t = 0;
    const onResize = () => {
      window.clearTimeout(t);
      t = window.setTimeout(draw, 180);
    };
    window.addEventListener("resize", onResize);
    return () => {
      window.clearTimeout(t);
      window.removeEventListener("resize", onResize);
    };
  }, []);

  // New constellations on every page: drawn on the hidden canvas, then crossfaded in.
  useEffect(() => {
    if (matte) return;
    const next = 1 - front.current;
    const c = figures.current[next];
    if (!c) return;
    placed.current = placeFigures(placed.current);
    paintFigures(c, placed.current);
    figures.current[front.current]?.classList.remove("is-on");
    c.classList.add("is-on");
    front.current = next;
  }, [reroll, matte]);

  // Now and then, something happens in the sky. Never while it's hidden, asleep or still.
  useEffect(() => {
    if (matte) return;
    let t = window.setTimeout(tick, between(5000, 12000));
    function tick() {
      let wait = between(15000, 40000);
      const s = sky.current;
      const n = near.current;
      const l = land.current;
      if (s && n && l && document.visibilityState === "visible" && !stillSky()) {
        const night = (document.documentElement.dataset.sky ?? "night") !== "day";
        const open = EVENTS.filter((e) => night || !e.night);
        let roll = Math.random() * open.reduce((sum, e) => sum + e.weight, 0);
        const event = open.find((e) => (roll -= e.weight) < 0) ?? open[0];
        wait += event.run(s, n, l);
      }
      t = window.setTimeout(tick, wait);
    }
    return () => window.clearTimeout(t);
  }, [matte]);

  return (
    <div aria-hidden className="sky pointer-events-none fixed inset-0 -z-10 overflow-hidden">
      <div className="sky-scene">
        <div className="sky-aurora sky-aurora-a" />
        <div className="sky-aurora sky-aurora-b" />
        <div className="sky-aurora sky-aurora-c" />

        <div className="sky-stars">
          {[0, 1, 2].map((i) => (
            <canvas
              key={i}
              ref={(el) => {
                layers.current[i] = el;
              }}
              className={i ? `sky-twinkle sky-twinkle-${i}` : undefined}
            />
          ))}
          {[0, 1].map((i) => (
            <canvas
              key={`f${i}`}
              ref={(el) => {
                figures.current[i] = el;
              }}
              className="sky-figures"
            />
          ))}
          <div ref={sky} className="sky-events" />
        </div>

        <div className="sky-glow" />
        <div ref={near} className="sky-events" />

        <div ref={land} className="sky-land">
          <svg className="sky-hills" viewBox="0 0 1440 220" preserveAspectRatio="none">
            <path
              className="sky-hill-far"
              d="M0,150 C120,120 220,95 340,110 C460,125 520,70 640,78 C760,86 820,130 940,118 C1060,106 1130,60 1250,72 C1340,81 1400,110 1440,100 L1440,220 L0,220 Z"
            />
            <path
              className="sky-hill-near"
              d="M0,190 C140,160 260,172 400,186 C540,200 640,150 780,160 C920,170 1010,196 1150,184 C1270,174 1360,150 1440,160 L1440,220 L0,220 Z"
            />
          </svg>
          {/* A tower on the far ridge, one window lit. */}
          <svg className="sky-tower" viewBox="0 0 30 60">
            <path d="M9,60 L9,18 L5,18 L15,2 L25,18 L21,18 L21,60 Z" />
            <rect className="sky-window" x="13.4" y="27" width="3.2" height="5.4" rx="1.4" />
          </svg>
          {/* And a cat on the near hill, watching the sky. */}
          <svg className="sky-cat" viewBox="0 0 44 46">
            <path d="M11,46 C8,32 12,21 21,21 C30,21 34,32 31,46 Z" />
            <circle cx="21" cy="15" r="8.4" />
            <path className="sky-cat-ear sky-cat-ear-l" d="M13.4,11.5 L14.6,1.2 L21.4,8 Z" />
            <path className="sky-cat-ear sky-cat-ear-r" d="M28.6,11.5 L27.4,1.2 L20.6,8 Z" />
            <path className="sky-cat-tail" d="M30,43 C39,44 42,36 36.5,31" />
          </svg>
          {MOTES.map(([left, bottom, seconds, delay], i) => (
            <span
              key={i}
              className="sky-mote"
              style={{ left: `${left}%`, bottom: `${bottom}vh`, animationDuration: `${seconds}s`, animationDelay: `${delay}s` } as CSSProperties}
            />
          ))}
        </div>
        <div className="sky-vignette" />
      </div>

      {/* The story's backdrop: a plain dark plum, matte. */}
      <div className="sky-matte" />
      {/* Or the story's own picture. */}
      <div className="sky-photo" data-on={!!image} style={photo ? { backgroundImage: `url("${photo}")` } : undefined} />
      {/* Settings > Appearance > Background: Dim lays this over the sky and the matte alike. */}
      <div className="sky-shade" />
      <div className="absolute inset-0 opacity-[0.035] mix-blend-overlay" style={{ backgroundImage: NOISE }} />
    </div>
  );
}
