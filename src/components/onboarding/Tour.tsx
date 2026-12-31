import { ArrowLeft, ArrowRight, Check, Compass, X } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { Button } from "@/components/common/Button";
import type { CardsIntent } from "@/pages/CardsPage";
import { NAV, type PageId } from "@/lib/app/nav";
import { usePrefs } from "@/lib/app/prefs";
import { tourDone, usePlan } from "@/lib/app/setup";

/** What of the app is built so far. The tour adds to it step by step; outside the tour it's all. */
export interface Reveal {
  /** How many hub icons are in. */
  hub: number;
  /** The hub held open, to show it off. */
  hubOpen: boolean;
  /** The page itself. */
  page: boolean;
  paw: boolean;
  cat: boolean;
}

export const REVEAL_ALL: Reveal = { hub: NAV.length, hubOpen: false, page: true, paw: true, cat: true };
export const REVEAL_NONE: Reveal = { hub: 0, hubOpen: false, page: false, paw: false, cat: false };

/** Where a step happens: a page, or a new Character open in the card editor. */
type Place = PageId | "editor";

interface Step {
  id: string;
  title: string;
  text: string;
  place: Place;
  /** What it adds to the app. hubOpen only lasts the step. */
  reveal?: Partial<Reveal>;
  /** What to light up, all of it together. Nothing: the coach sits in the middle. */
  target?: string[];
  extra?: "hub";
  /** The light is a circle around something round (the cat), not a rounded box. */
  round?: boolean;
}

const STEPS: Step[] = [
  {
    id: "build",
    title: "Let's Build Your WUPI",
    text: "Here's a quick look around. Watch it come together, piece by piece.",
    place: "home",
  },
  {
    id: "hub",
    title: "The Hub",
    text: "Every page lives up here. It tucks away while you play; bring your mouse to the top center of the screen and it drops down.",
    place: "home",
    reveal: { hub: NAV.length, hubOpen: true },
    target: ['nav[aria-label="Quick Access"] ul'],
    extra: "hub",
  },
  {
    id: "home",
    title: "Home",
    text: "WUPI always opens here. Pick up your newest story in one click, see your recent ones, or begin something new.",
    place: "home",
    reveal: { page: true },
    target: ["main"],
  },
  {
    id: "paw",
    title: "The Paw",
    text: "Your menu. Sleep tucks WUPI into the system tray with its AI still loaded, and here are Restart, Shutdown and Check for Updates. When a new version is out, WUPI asks whether to install it now or when you close it.",
    place: "home",
    reveal: { paw: true },
    target: ['[aria-label="WUPI Menu"]'],
  },
  {
    id: "cards",
    title: "Cards",
    text: "Every story starts with a card: a Character to talk to, a Scenario already in motion, or a World to explore. The plus makes a new one, and the button at the top right brings in cards from other apps.",
    place: "cards",
    target: ['[aria-label="Import Cards"]', '[aria-label="New Card"]'],
  },
  {
    id: "art",
    title: "Making a Character",
    text: "Let's make one together. Start with a portrait: click or drop an image here and crop it to fit.",
    place: "editor",
    target: ['[data-tour="card-art"]'],
  },
  {
    id: "name",
    title: "A Name",
    text: "What everyone in the story will call them.",
    place: "editor",
    target: ['[data-tour="card-name"]'],
  },
  {
    id: "card-codex",
    title: "Attach a Codex",
    text: "Give the card your lorebooks, so the storyteller knows the places, people and history of its world.",
    place: "editor",
    target: ['[data-tour="card-codex"]'],
  },
  {
    id: "description",
    title: "The Description",
    text: "Everything the storyteller knows about them: how they look, talk and act, what they want, their past, and the world around them. The more vivid you make it, the more alive they feel.",
    place: "editor",
    target: ['[data-tour="card-description"]'],
  },
  {
    id: "introductions",
    title: "Introductions",
    text: "How the story opens: the first scene, with you in it. Write a few, and each new story can start a different way.",
    place: "editor",
    target: ['[data-tour="card-introductions"]'],
  },
  {
    id: "save",
    title: "Save It",
    text: "Cards save with this button, not as you type. Then to play, hover any card on the Cards page and press its triangle.",
    place: "editor",
    target: ['[aria-label="Save"]'],
  },
  {
    id: "codex",
    title: "Codex",
    text: "Lorebooks for your worlds. Each entry has keywords, and when one comes up in a story, that entry reaches the storyteller right when it matters. The button at the top right brings in lorebooks from other apps.",
    place: "codex",
    target: ['[aria-label="Import Lorebooks"]', '[aria-label="New Codex"]'],
  },
  {
    id: "player",
    title: "Player",
    text: "Who you play as. Give a Player Card your hero's looks, skills, gear and money, and WUPI asks who you are when a story starts. The button at the top right brings in characters from other apps to play as.",
    place: "player",
    target: ['[aria-label="Import Player Cards"]', '[aria-label="Add Player"]'],
  },
  {
    id: "settings",
    title: "Settings",
    text: "Your name, how stories are told, how WUPI looks, the AI on your PC and the storyteller online. Everything saves the moment you change it.",
    place: "settings",
    target: ["main aside"],
  },
  {
    id: "wupi",
    title: "Meet WUPI",
    text: "That's me, the cat in the corner! Ask me anything about the app, or ask me to do things: make a card, change a setting, even peek inside a story. The little arrow hides me, and I peek back out when your mouse comes near.",
    place: "home",
    reveal: { cat: true },
    target: [".cat-button"],
    round: true,
  },
  {
    id: "done",
    title: "You're Ready",
    text: "",
    place: "home",
  },
];

const HUB_LINES: Record<PageId, string> = {
  home: "Where you left off",
  explore: "Coming soon",
  cards: "Who and what you play",
  codex: "Lore for your worlds",
  saves: "All your stories",
  player: "Who you play as",
  settings: "Make WUPI yours",
};

/** What the app looks like at step `i`: everything earlier steps added, plus this step's own. */
function revealAt(i: number): Reveal {
  const r = STEPS.slice(0, i + 1).reduce<Reveal>((acc, s) => ({ ...acc, ...s.reveal }), REVEAL_NONE);
  return { ...r, hubOpen: !!STEPS[i].reveal?.hubOpen };
}

type Box = { left: number; top: number; width: number; height: number };
const PAD = 10;

/** A target on screen with room around it, kept inside the window. */
function padded(r: DOMRect): Box {
  const left = Math.max(8, r.left - PAD);
  const top = Math.max(8, r.top - PAD);
  const right = Math.min(window.innerWidth - 8, r.right + PAD);
  const bottom = Math.min(window.innerHeight - 8, r.bottom + PAD);
  return { left, top, width: right - left, height: bottom - top };
}

const same = (a: Box[], b: Box[]) =>
  a.length === b.length &&
  a.every((x, i) => Math.abs(x.left - b[i].left) < 1 && Math.abs(x.top - b[i].top) < 1 && Math.abs(x.width - b[i].width) < 1 && Math.abs(x.height - b[i].height) < 1);

/** All the boxes together, for placing the coach beside them. */
function union(boxes: Box[]): Box | null {
  if (!boxes.length) return null;
  const left = Math.min(...boxes.map((b) => b.left));
  const top = Math.min(...boxes.map((b) => b.top));
  return { left, top, width: Math.max(...boxes.map((b) => b.left + b.width)) - left, height: Math.max(...boxes.map((b) => b.top + b.height)) - top };
}

/** How close two lights may come before they become one: side by side buttons (Import and the
    plus) share a single light instead of two that run into each other. */
const JOIN = 12;

/** The lights as drawn: any two that touch or nearly do become one around both. */
function joined(boxes: Box[]): Box[] {
  const out = [...boxes];
  const near = (a: Box, b: Box) =>
    !(a.left > b.left + b.width + JOIN || b.left > a.left + a.width + JOIN || a.top > b.top + b.height + JOIN || b.top > a.top + a.height + JOIN);
  // Joined until no two are near: a bigger light can reach one that was apart before.
  for (let changed = true; changed; ) {
    changed = false;
    for (let i = 0; i < out.length && !changed; i++) {
      for (let j = i + 1; j < out.length && !changed; j++) {
        if (!near(out[i], out[j])) continue;
        out[i] = union([out[i], out[j]])!;
        out.splice(j, 1);
        changed = true;
      }
    }
  }
  return out;
}

/** Nearly the same place, closer than `same`: for telling whether something has stopped moving. */
const still = (a: Box[], b: Box[]) =>
  a.length === b.length &&
  a.every((x, i) => Math.abs(x.left - b[i].left) < 0.25 && Math.abs(x.top - b[i].top) < 0.25 && Math.abs(x.width - b[i].width) < 0.25 && Math.abs(x.height - b[i].height) < 0.25);

/** What changes where something is or how big. A fade or the sky's color shifting doesn't. */
const PLACING = /^(transform|translate|scale|rotate|left|top|right|bottom|inset|width|height|margin|padding|grid-template)/;

/** An animation this close to its end has all but stopped moving things: the lights set off. */
const NEARLY_DONE = 160;

/** Whether a page slide, a pop in or a hub drop is still moving this element (or what holds it).
    Endless animations (a bobbing icon) don't count: they never finish. */
function moving(el: Element) {
  return document.getAnimations().some((a) => {
    if (a.playState !== "running") return false;
    const effect = a.effect as KeyframeEffect | null;
    const target = effect?.target;
    if (!effect || !(target instanceof Element) || !target.contains(el)) return false;
    const timing = effect.getComputedTiming();
    if (timing.iterations === Infinity) return false;
    if (Number(timing.endTime ?? 0) - Number(timing.localTime ?? 0) < NEARLY_DONE) return false;
    const props = a instanceof CSSTransition ? [a.transitionProperty] : effect.getKeyframes().flatMap((k) => Object.keys(k));
    return props.some((p) => PLACING.test(p.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)));
  });
}

/** Frames in a row a target has to hold still before the lights move to it. */
const SETTLE_FRAMES = 3;
/** The longest the lights wait for a new step's page to settle. */
const SETTLE_MAX = 1400;

/**
 * Where each of the step's targets is on screen. A new step's lights only move once what they
 * light has settled (a page sliding in, the editor opening, a long page scrolling to it), so they
 * glide once, straight to where it ends up, instead of chasing it as it moves. After that they
 * follow the layout as it changes, again once each change has settled.
 */
function useTarget(selectors: string[] | undefined, step: number, round: boolean): { boxes: Box[]; round: boolean } {
  // The shape goes with the boxes, so a circle never shows on the last step's target.
  const [lit, setLit] = useState<{ boxes: Box[]; round: boolean }>({ boxes: [], round: false });
  const setBoxes = (next: Box[] | ((b: Box[]) => Box[])) =>
    setLit((l) => {
      const boxes = typeof next === "function" ? next(l.boxes) : next;
      return boxes === l.boxes && l.round === round ? l : { boxes, round };
    });
  useEffect(() => {
    if (!selectors?.length) {
      setBoxes([]);
      return;
    }
    const began = performance.now();
    let frame = 0;
    let last: Box[] = [];
    let held = 0;
    let shown = false;
    let scrolled = false;
    const tick = () => {
      const els = selectors.map((s) => document.querySelector(s)).filter((e): e is Element => !!e);
      const next = els
        .map((e) => e.getBoundingClientRect())
        .filter((r) => r.width > 0 && r.height > 0)
        .map(padded);
      held = next.length > 0 && still(last, next) && !els.some(moving) ? held + 1 : 0;
      last = next;
      const late = !shown && performance.now() - began > SETTLE_MAX;
      if (held >= SETTLE_FRAMES || late) {
        // What's lit has to be on screen: a long page scrolls to it first, then the lights go.
        const first = els[0]?.getBoundingClientRect();
        if (!scrolled && first && (first.top < 0 || first.bottom > window.innerHeight)) {
          scrolled = true;
          held = 0;
          els[0].scrollIntoView({ block: "center", behavior: "smooth" });
        } else {
          scrolled = true;
          shown = true;
          const lights = joined(next);
          setBoxes((b) => (same(b, lights) ? b : lights));
        }
      }
      frame = window.requestAnimationFrame(tick);
    };
    frame = window.requestAnimationFrame(tick);
    return () => window.cancelAnimationFrame(frame);
    // The step is what matters: its selectors are fixed per step.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step]);
  return lit;
}

/** How round a light's corners are: a circle around something round, else a soft box. */
const radius = (b: Box, round: boolean) => (round ? Math.min(b.width, b.height) / 2 : 20);

/** A hole in the dim, or (nothing to light) a point in the middle of the screen. */
function holeStyle(b: Box | undefined, round: boolean): CSSProperties {
  const x = b ?? { left: window.innerWidth / 2, top: window.innerHeight / 2, width: 0, height: 0 };
  return { x: x.left, y: x.top, width: x.width, height: x.height, rx: radius(x, round), ry: radius(x, round) } as CSSProperties;
}

function ringStyle(b: Box | undefined, round: boolean): CSSProperties {
  const x = b ?? { left: window.innerWidth / 2, top: window.innerHeight / 2, width: 0, height: 0 };
  return { left: x.left, top: x.top, width: x.width, height: x.height, borderRadius: radius(x, round) };
}

/** Where the coach card goes: beside the light, wherever it fits, else in the middle. */
function placeCoach(box: Box | null, w: number, h: number): CSSProperties {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const gap = 18;
  const m = 16;
  if (!box) return { left: (vw - w) / 2, top: (vh - h) / 2 };
  const cx = Math.min(Math.max(box.left + box.width / 2 - w / 2, m), vw - w - m);
  const cy = Math.min(Math.max(box.top + box.height / 2 - h / 2, m), vh - h - m);
  if (box.top + box.height + gap + h <= vh - m) return { left: cx, top: box.top + box.height + gap };
  if (box.top - gap - h >= m) return { left: cx, top: box.top - gap - h };
  if (box.left + box.width + gap + w <= vw - m) return { left: box.left + box.width + gap, top: cy };
  if (box.left - gap - w >= m) return { left: box.left - gap - w, top: cy };
  // The light covers most of the screen (a whole page): the coach sits low in the middle.
  return { left: (vw - w) / 2, top: vh - h - 40 };
}

/**
 * The tour after the setup. The app builds itself in front of the player: the hub's icons drop
 * in one by one, then the page, the paw and the cat, while a coach card explains each piece with
 * a light on it. Then it walks through making a Character in the real card editor (nothing is
 * saved), and the Codex, Player and Settings pages. It can be skipped at any point, with a word
 * about asking WUPI instead.
 */
export function Tour({
  onReveal,
  go,
  openCards,
  onEnd,
}: {
  onReveal: (r: Reveal) => void;
  go: (id: PageId) => void;
  openCards: (intent: CardsIntent) => void;
  onEnd: () => void;
}) {
  const { prefs } = usePrefs();
  const plan = usePlan();
  const [at, setAt] = useState(0);
  const [hubCount, setHubCount] = useState(0);
  const [asking, setAsking] = useState(false);
  const place = useRef<Place>("home");
  const coach = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 400, h: 240 });

  const step = STEPS[at];
  const { boxes, round } = useTarget(step.target, at, !!step.round);
  const box = union(boxes);
  const reveal = revealAt(at);

  // The app as built so far. The hub's icons come in one at a time.
  useEffect(() => {
    if (hubCount === reveal.hub) return;
    const t = window.setTimeout(() => setHubCount((n) => (n < reveal.hub ? n + 1 : reveal.hub)), hubCount === 0 ? 350 : 170);
    return () => window.clearTimeout(t);
  }, [hubCount, reveal.hub]);

  useEffect(() => {
    onReveal({ ...reveal, hub: hubCount });
    // reveal is derived from `at`; listing it would loop.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [at, hubCount, onReveal]);

  // Each step happens in its place: the page it's about, or a new Character in the editor.
  useEffect(() => {
    if (step.place === place.current) return;
    place.current = step.place;
    if (step.place === "editor") openCards({ filter: "character", create: "character" });
    else go(step.place);
  }, [step.place, go, openCards]);

  // Nothing on the page keeps the keyboard while the tour talks (the editor focuses its name).
  useEffect(() => {
    const t = window.setTimeout(() => (document.activeElement as HTMLElement | null)?.blur?.(), 60);
    return () => window.clearTimeout(t);
  }, [at]);

  // The coach's own size, for placing it, kept as its words change. Only a real change is kept,
  // or this would loop.
  useLayoutEffect(() => {
    const el = coach.current;
    if (!el) return;
    const read = () => setSize((s) => (s.w === el.offsetWidth && s.h === el.offsetHeight ? s : { w: el.offsetWidth, h: el.offsetHeight }));
    read();
    const watch = new ResizeObserver(read);
    watch.observe(el);
    return () => watch.disconnect();
  }, []);

  const end = useCallback(() => {
    void tourDone();
    onEnd();
  }, [onEnd]);

  const next = useCallback(() => (at === STEPS.length - 1 ? end() : setAt((i) => Math.min(i + 1, STEPS.length - 1))), [at, end]);
  const back = useCallback(() => setAt((i) => Math.max(i - 1, 0)), []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (asking) {
        if (e.key === "Escape") {
          e.preventDefault();
          setAsking(false);
        }
        return;
      }
      if (e.key === "ArrowRight" || e.key === "Enter") next();
      else if (e.key === "ArrowLeft") back();
      else if (e.key === "Escape") setAsking(true);
      else return;
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [asking, next, back]);

  const name = prefs.callName.trim();
  const text =
    step.id === "done"
      ? `Have fun out there${name ? `, ${name}` : ""}. Make your first card, or ask WUPI for help anytime.${plan.running ? " WUPI's AI is still downloading; the bar at the top right shows how far along it is." : ""}`
      : step.text;

  let body: ReactNode;
  if (asking) {
    body = (
      <>
        <p className="font-display text-[19px] font-semibold tracking-wide text-[var(--pastel-butter)]">Skip the Tour?</p>
        <p className="mt-2 text-[14.5px] leading-relaxed text-muted-foreground">
          No problem. If you ever get stuck, ask WUPI, the cat in the bottom right corner. It knows the whole app and can even do things for you.
        </p>
        <div className="mt-5 flex items-center justify-end gap-3">
          <Button variant="glass" size="icon" aria-label="Keep Going" onClick={() => setAsking(false)} autoFocus>
            <Compass />
          </Button>
          <Button variant="primary" size="icon" aria-label="Skip the Tour" onClick={end}>
            <Check />
          </Button>
        </div>
      </>
    );
  } else {
    body = (
      <>
        <p className="pr-8 font-display text-[19px] font-semibold tracking-wide">{step.title}</p>
        <p className="mt-2 text-[14.5px] leading-relaxed text-muted-foreground">{text}</p>
        {step.extra === "hub" && (
          <div className="mt-4 grid grid-cols-2 gap-x-4 gap-y-2.5">
            {NAV.map((n, i) => (
              <div key={n.id} className="tour-hub-line flex items-center gap-2.5" data-in={i < hubCount} style={{ "--c": n.color } as CSSProperties}>
                <n.icon className="size-4 shrink-0" style={{ color: n.color }} strokeWidth={2} />
                <div className="min-w-0">
                  <p className="font-display text-[13px] font-semibold tracking-wide">{n.label}</p>
                  <p className="truncate text-[11.5px] text-faint">{HUB_LINES[n.id]}</p>
                </div>
              </div>
            ))}
          </div>
        )}
        <div className="mt-5 flex items-center gap-3">
          <span className="flex-1 font-display text-[12px] tracking-[0.12em] text-faint tabular-nums">
            {at + 1} of {STEPS.length}
          </span>
          {at > 0 && (
            <Button variant="glass" size="icon" aria-label="Back" onClick={back}>
              <ArrowLeft />
            </Button>
          )}
          <Button variant="primary" size="icon" aria-label={at === STEPS.length - 1 ? "Finish the Tour" : "Next"} onClick={next} autoFocus>
            {at === STEPS.length - 1 ? <Check /> : <ArrowRight />}
          </Button>
        </div>
      </>
    );
  }

  return (
    <div className="tour fixed inset-0 z-[85]" role="dialog" aria-modal="true" aria-label="Tour of WUPI">
      {/* The lights: everything outside them dims, a hole for each target. Clicks stay with the
          tour. Two holes are always drawn so each can glide to its next place. */}
      <svg className="tour-dim" data-empty={!boxes.length} aria-hidden>
        <defs>
          <mask id="tour-holes">
            <rect width="100%" height="100%" fill="white" />
            {[0, 1].map((i) => (
              <rect key={i} className="tour-hole" fill="black" style={holeStyle(boxes[i] ?? boxes[0], round)} />
            ))}
          </mask>
        </defs>
        <rect width="100%" height="100%" mask="url(#tour-holes)" />
      </svg>
      {[0, 1].map((i) => (
        <div key={i} className="tour-ring" data-on={!!boxes[i]} style={ringStyle(boxes[i] ?? boxes[0], round)} />
      ))}
      {/* One card the whole tour, so it glides from place to place; only its words fade over.
          The skip button sits on the card itself, so it stays in its top right corner. */}
      <div ref={coach} className="tour-coach glass-strong fixed w-[25rem] rounded-[1.75rem] px-6 pt-5 pb-5" style={placeCoach(box, size.w, size.h)}>
        {!asking && (
          <Button variant="ghost" size="icon" className="absolute top-3 right-3 z-10" aria-label="Skip the Tour" onClick={() => setAsking(true)}>
            <X />
          </Button>
        )}
        <div key={asking ? "ask" : step.id} className="tour-coach-body">
          {body}
        </div>
      </div>
    </div>
  );
}
