import { Heart } from "lucide-react";
import { useEffect, useState, useSyncExternalStore, type CSSProperties } from "react";
import { PawLogo } from "@/components/brand/PawLogo";
import { Button } from "@/components/common/Button";
import { usePrefs } from "@/lib/app/prefs";
import { useUpdate } from "@/lib/app/update";
import { WHATS_NEW, newsFor, newsSince, type News } from "@/lib/app/whatsNew";

const COLORS = ["var(--pastel-pink)", "var(--pastel-lavender)", "var(--pastel-sky)", "var(--pastel-mint)", "var(--pastel-butter)"];

/** `bun run dev` in a plain browser with ?whatsnew shows the newest entry. */
const PREVIEW = import.meta.env.DEV && typeof location !== "undefined" && /[?&]whatsnew\b/.test(location.search);

let reopened = false;
const listeners = new Set<() => void>();
function setReopened(on: boolean) {
  reopened = on;
  listeners.forEach((l) => l());
}

/** There's a note for the version running now, so it can be opened again. */
export const hasNews = () => PREVIEW || newsFor(__APP_VERSION__) !== null;
/** Opens this version's note again (Settings > About). */
export const openWhatsNew = () => setReopened(true);

/**
 * What's New in this version, in the middle of the screen: once after an update, with whatever
 * other versions came in between, and again whenever the version number in About is clicked. A
 * fresh install doesn't get one: its setup marks the version as seen.
 */
export function WhatsNew() {
  const { prefs, setPrefs, ready } = usePrefs();
  const u = useUpdate();
  const again = useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => reopened,
  );
  const [fresh, setFresh] = useState<News[]>(PREVIEW ? WHATS_NEW.slice(0, 1) : []);

  useEffect(() => {
    if (!ready || PREVIEW || prefs.whatsNew === __APP_VERSION__) return;
    const news = newsSince(prefs.whatsNew, __APP_VERSION__);
    if (news.length) setFresh(news);
    else setPrefs({ whatsNew: __APP_VERSION__ });
    // Once, as soon as Settings are read.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ready]);

  const mine = PREVIEW ? WHATS_NEW[0] : newsFor(__APP_VERSION__);
  const news = fresh.length ? fresh : again && mine ? [mine] : [];
  // An update being asked about or going in comes first.
  const open = news.length > 0 && !u.asking && u.phase !== "downloading" && u.phase !== "installing";

  const close = () => {
    setFresh([]);
    setReopened(false);
    if (!PREVIEW && prefs.whatsNew !== __APP_VERSION__) setPrefs({ whatsNew: __APP_VERSION__ });
  };

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      close();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  if (!open) return null;
  return (
    <div className="fixed inset-0 z-[93] grid place-items-center bg-[oklch(0.1_0.012_295/70%)] p-8 backdrop-blur-md" role="dialog" aria-modal="true" aria-label={`What's New in Version ${news[0].version}`}>
      <div className="welcome-panel glass-strong flex max-h-[min(46rem,calc(100vh-4rem))] w-[35rem] max-w-full flex-col items-center rounded-[2rem] pt-8 pb-7">
        <PawLogo className="update-bob size-14 shrink-0" />
        <h2 className="mt-3 shrink-0 px-10 text-center font-display text-2xl font-semibold tracking-wide">What's New in Version {news[0].version}</h2>
        <p className="mt-1 shrink-0 px-10 text-center text-[14.5px] text-muted-foreground">{news[0].hello}</p>
        <div className="scroll-area mt-5 min-h-0 w-full overflow-y-auto px-10 pb-2">
          {news.map((n, at) => (
            <section key={n.version}>
              {at > 0 && <h3 className="mt-8 mb-4 text-center font-display text-lg font-semibold tracking-wide">Version {n.version}</h3>}
              <ul className="flex flex-col gap-4">
                {n.items.map((item, i) => (
                  <li key={item.title} className="flex gap-3.5" style={{ "--c": COLORS[i % COLORS.length] } as CSSProperties}>
                    <Heart className="mt-1 size-4 shrink-0 fill-[var(--c)] text-[var(--c)] drop-shadow-[0_0_6px_color-mix(in_oklch,var(--c)_50%,transparent)]" aria-hidden />
                    <div>
                      <p className="font-display text-[15.5px] font-semibold tracking-wide text-[var(--c)]">{item.title}</p>
                      <p className="mt-0.5 text-[14.5px] leading-relaxed text-foreground/85">{item.text}</p>
                    </div>
                  </li>
                ))}
              </ul>
            </section>
          ))}
        </div>
        <Button variant="primary" className="mt-5 shrink-0 px-9" onClick={close} autoFocus>
          Yay!
        </Button>
      </div>
    </div>
  );
}
