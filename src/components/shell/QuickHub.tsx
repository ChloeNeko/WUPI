import { useEffect, useRef, useState, type CSSProperties } from "react";
import { NAV, type PageId } from "@/lib/nav";

interface QuickHubProps {
  /** Null while playing a story, so no page is marked. */
  current: PageId | null;
  onNavigate: (id: PageId) => void;
  /** How many icons are in (the tour adds them one by one). All, by default. */
  shown?: number;
  /** Held open, whatever the cursor does (the tour, showing it off). */
  forceOpen?: boolean;
}

/** Cursor within this many px of the top, near the middle, drops the hub in. */
const OPEN_Y = 36;
const OPEN_HALF_WIDTH = 440;
/** How far the cursor can wander from the icons before they tuck away. */
const STAY_X = 90;
const STAY_Y = 120;
/** Grace period before tucking away, cancelled if the cursor comes back. */
const CLOSE_DELAY = 280;
/** Magnification by distance from the hovered icon, dock style. */
const SCALE = [1.45, 1.16, 1.05];
/** Closing folds in from the edges toward the middle icon. */
const MID = (NAV.length - 1) / 2;

export function QuickHub({ current, onNavigate, shown = NAV.length, forceOpen = false }: QuickHubProps) {
  const [hoverOpen, setOpen] = useState(false);
  const open = hoverOpen || forceOpen;
  const [hover, setHover] = useState<number | null>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const openRef = useRef(false);
  const closeTimer = useRef<number | null>(null);

  useEffect(() => {
    const cancelClose = () => {
      if (closeTimer.current !== null) {
        window.clearTimeout(closeTimer.current);
        closeTimer.current = null;
      }
    };
    const show = () => {
      cancelClose();
      openRef.current = true;
      setOpen(true);
    };
    const hide = () => {
      cancelClose();
      openRef.current = false;
      setOpen(false);
    };

    const onMove = (e: MouseEvent) => {
      const { clientX: x, clientY: y } = e;

      if (!openRef.current) {
        if (y <= OPEN_Y && Math.abs(x - window.innerWidth / 2) <= OPEN_HALF_WIDTH) show();
        return;
      }

      const rect = listRef.current?.getBoundingClientRect();
      const near =
        rect !== undefined &&
        x >= rect.left - STAY_X &&
        x <= rect.right + STAY_X &&
        y <= rect.bottom + STAY_Y;

      if (near) cancelClose();
      else if (closeTimer.current === null) closeTimer.current = window.setTimeout(hide, CLOSE_DELAY);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") hide();
    };

    window.addEventListener("mousemove", onMove);
    window.addEventListener("keydown", onKey);
    return () => {
      cancelClose();
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("keydown", onKey);
    };
  }, []);

  useEffect(() => {
    if (!open) setHover(null);
  }, [open]);

  return (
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
                onClick={() => onNavigate(item.id)}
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
  );
}
