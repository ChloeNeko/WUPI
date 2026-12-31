import { useEffect, useRef, useState, type CSSProperties } from "react";
import { NAV, type PageId } from "@/lib/app/nav";

interface QuickHubProps {
  /** Null while playing a story, so no page is marked. */
  current: PageId | null;
  onNavigate: (id: PageId) => void;
  /** How many icons are in (the tour adds them one by one). All, by default. */
  shown?: number;
  /** Held open, whatever the cursor does (the tour, showing it off). */
  forceOpen?: boolean;
  /** Escape opens and closes it. Off while the tour has the keys. */
  keys?: boolean;
}

/** Cursor within this many px of the top, near the middle, drops the hub in. */
const OPEN_Y = 36;
const OPEN_HALF_WIDTH = 440;
/** Closer than this to the top, the cue under the hub wakes up, a step before it drops. */
const NEAR_Y = 150;
/** How far the cursor can wander from the icons before they tuck away. */
const STAY_X = 90;
const STAY_Y = 120;
/** Grace period before tucking away, cancelled if the cursor comes back. */
const CLOSE_DELAY = 280;
/** How long the cue glows when a story opens, so the way back is never a mystery. */
const HINT_MS = 2800;
/** Magnification by distance from the hovered icon, dock style. */
const SCALE = [1.45, 1.16, 1.05];
/** Closing folds in from the edges toward the middle icon. */
const MID = (NAV.length - 1) / 2;

export function QuickHub({ current, onNavigate, shown = NAV.length, forceOpen = false, keys = true }: QuickHubProps) {
  const [hoverOpen, setOpen] = useState(false);
  const open = hoverOpen || forceOpen;
  const [hover, setHover] = useState<number | null>(null);
  /** The cursor is heading for the top: the cue brightens. */
  const [near, setNear] = useState(false);
  /** The cue's glow when a story opens. */
  const [hint, setHint] = useState(false);
  const listRef = useRef<HTMLUListElement>(null);
  const cueRef = useRef<HTMLButtonElement>(null);
  const openRef = useRef(false);
  const nearRef = useRef(false);
  /** Opened with Escape or a click on the cue: it stays until the cursor has been to it and
   *  left, a click lands elsewhere, or Escape again, since the cursor may be anywhere then. */
  const pinnedRef = useRef(false);
  const closeTimer = useRef<number | null>(null);
  const keysRef = useRef(keys);
  keysRef.current = keys;

  useEffect(() => {
    const cancelClose = () => {
      if (closeTimer.current !== null) {
        window.clearTimeout(closeTimer.current);
        closeTimer.current = null;
      }
    };
    const setNearTo = (v: boolean) => {
      if (nearRef.current === v) return;
      nearRef.current = v;
      setNear(v);
    };
    const show = (pin: boolean) => {
      cancelClose();
      pinnedRef.current = pin;
      openRef.current = true;
      setNearTo(false);
      setOpen(true);
    };
    const hide = () => {
      cancelClose();
      pinnedRef.current = false;
      openRef.current = false;
      setOpen(false);
    };

    const onMove = (e: MouseEvent) => {
      const { clientX: x, clientY: y } = e;
      const centered = Math.abs(x - window.innerWidth / 2) <= OPEN_HALF_WIDTH;

      if (!openRef.current) {
        if (y <= OPEN_Y && centered) show(false);
        else setNearTo(y <= NEAR_Y && centered);
        return;
      }

      const rect = listRef.current?.getBoundingClientRect();
      const close =
        rect !== undefined &&
        x >= rect.left - STAY_X &&
        x <= rect.right + STAY_X &&
        y <= rect.bottom + STAY_Y;

      if (pinnedRef.current) {
        // Pinned until the cursor reaches it; from then on it goes as a hovered hub does.
        if (close) pinnedRef.current = false;
        return;
      }
      if (close) cancelClose();
      else if (closeTimer.current === null) closeTimer.current = window.setTimeout(hide, CLOSE_DELAY);
    };
    const onDown = (e: MouseEvent) => {
      if (!openRef.current) return;
      const t = e.target as Node;
      if (listRef.current?.contains(t) || cueRef.current?.contains(t)) return;
      hide();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.repeat) return;
      if (openRef.current) {
        hide();
        return;
      }
      if (!keysRef.current) return;
      // Escape is the game menu key, but only when nothing else on screen took it (a popup,
      // the crop window, an edit): those call preventDefault, and they all hear it first.
      window.setTimeout(() => {
        if (!e.defaultPrevented && !openRef.current && keysRef.current) show(true);
      }, 0);
    };
    const onLeave = () => setNearTo(false);
    const onCue = () => show(true);

    const cue = cueRef.current;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    document.documentElement.addEventListener("mouseleave", onLeave);
    cue?.addEventListener("click", onCue);
    return () => {
      cancelClose();
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
      document.documentElement.removeEventListener("mouseleave", onLeave);
      cue?.removeEventListener("click", onCue);
    };
  }, []);

  useEffect(() => {
    if (!open) setHover(null);
  }, [open]);

  // Opening a story (or WUPI opening back into one) lights the cue for a moment.
  const playing = current === null;
  useEffect(() => {
    if (!playing) {
      setHint(false);
      return;
    }
    setHint(true);
    const t = window.setTimeout(() => setHint(false), HINT_MS);
    return () => window.clearTimeout(t);
  }, [playing]);

  return (
    <>
      {/* The cue: a small glowing bar at the top center, always there while the hub is tucked
          away, so the way to every page (and out of a story) can be found at a glance. */}
      <button
        ref={cueRef}
        type="button"
        aria-label="Menu"
        tabIndex={open ? -1 : 0}
        data-near={near}
        data-hint={hint && !near}
        data-hidden={open || shown < NAV.length}
        className="hub-cue"
      >
        <span className="hub-cue-bar" />
      </button>

      <nav
        aria-label="Quick Access"
        data-open={open}
        className="hub pointer-events-none fixed inset-x-0 top-0 z-40 flex justify-center pt-1"
      >
        <ul ref={listRef} className="flex items-start gap-7" onMouseLeave={() => setHover(null)}>
          {NAV.map((item, i) => {
            const dist = hover === null ? -1 : Math.abs(hover - i);
            const scale = dist >= 0 && dist < SCALE.length ? SCALE[dist] : 1;
            const hot = hover === i;
            const active = current === item.id;
            const Icon = item.icon;

            return (
              <li
                key={item.id}
                data-shown={i < shown}
                className="hub-item pointer-events-auto"
                style={{ "--i": i, "--d": MID - Math.abs(i - MID) } as CSSProperties}
              >
                <button
                  type="button"
                  aria-label={item.label}
                  aria-current={active ? "page" : undefined}
                  tabIndex={open ? 0 : -1}
                  onMouseEnter={() => setHover(i)}
                  onFocus={() => {
                    openRef.current = true;
                    setOpen(true);
                    setHover(i);
                  }}
                  onBlur={() => setHover(null)}
                  onClick={() => {
                    pinnedRef.current = false;
                    onNavigate(item.id);
                  }}
                  className="relative grid size-14 place-items-center outline-none"
                  style={{ "--c": item.color } as CSSProperties}
                >
                  <span
                    data-hot={hot}
                    data-active={active}
                    className="hub-icon relative"
                    style={{ transform: `scale(${scale})` }}
                  >
                    <Icon className="size-[26px]" strokeWidth={1.9} />
                  </span>

                  {/* Active marker, swapped for the label while hovered */}
                  <span
                    aria-hidden
                    className="absolute top-[44px] size-1.5 rounded-full transition-opacity duration-200"
                    style={{
                      background: item.color,
                      boxShadow: `0 0 6px color-mix(in oklch, ${item.color} 60%, transparent)`,
                      opacity: active && !hot ? 0.9 : 0,
                    }}
                  />
                  <span
                    className="hub-label pointer-events-none absolute top-[47px] font-display text-[11px] font-semibold whitespace-nowrap uppercase"
                    style={{
                      color: item.color,
                      opacity: hot ? 1 : 0,
                      transform: `translateY(${hot ? 0 : -3}px)`,
                      letterSpacing: hot ? "0.2em" : "0.08em",
                      textShadow: `0 0 8px color-mix(in oklch, ${item.color} 35%, transparent), 0 1px 4px oklch(0 0 0 / 70%)`,
                    }}
                  >
                    {item.label}
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      </nav>
    </>
  );
}
