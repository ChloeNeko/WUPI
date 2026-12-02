import { useCallback, useEffect, useState } from "react";
import { Backdrop } from "@/components/shell/Backdrop";
import { QuickHub } from "@/components/shell/QuickHub";
import { AssistantChat } from "@/components/shell/AssistantChat";
import { LoadFailed } from "@/components/shell/LoadFailed";
import { PawMenu } from "@/components/shell/PawMenu";
import { Updating } from "@/components/shell/Updating";
import { Welcome } from "@/components/shell/Welcome";
import { isTauri } from "@tauri-apps/api/core";
import { checkForUpdates } from "@/lib/update";
import { NAV_BY_ID, type PageId } from "@/lib/nav";
import { installLockdown } from "@/lib/lockdown";
import { ChatsProvider } from "@/lib/chats";
import { LibraryProvider } from "@/lib/library";
import { PrefsProvider, usePrefs } from "@/lib/prefs";
import { clockPhase, setSkyPhase, setSkyTint } from "@/lib/sky";
import { CardsPage, type CardsIntent } from "@/pages/CardsPage";
import { CodexPage } from "@/pages/CodexPage";
import { ExplorePage } from "@/pages/ExplorePage";
import { HomePage } from "@/pages/HomePage";
import { PlayPage } from "@/pages/PlayPage";
import { PlayerPage } from "@/pages/PlayerPage";
import { SavesPage } from "@/pages/SavesPage";
import { SettingsPage } from "@/pages/SettingsPage";

/** Where the open story is remembered, so a reload of the page lands back in it. */
const PLAYING_KEY = "wupi.playing";

function Shell() {
  const [page, setPage] = useState<PageId>("home");
  const [cardsIntent, setCardsIntent] = useState<CardsIntent>({ filter: "all" });
  const [visit, setVisit] = useState(0);
  /** The story being played, shown instead of the pages. */
  const [playing, setPlaying] = useState<string | null>(() => {
    try {
      return sessionStorage.getItem(PLAYING_KEY);
    } catch {
      return null;
    }
  });

  useEffect(() => {
    try {
      if (playing) sessionStorage.setItem(PLAYING_KEY, playing);
      else sessionStorage.removeItem(PLAYING_KEY);
    } catch {
      // Without session storage a reload simply starts at Home.
    }
  }, [playing]);

  const go = useCallback((id: PageId) => {
    if (id === "cards") setCardsIntent({ filter: "all" });
    setPlaying(null);
    setPage(id);
    setVisit((v) => v + 1);
  }, []);
  const play = useCallback((chatId: string) => {
    setPlaying(chatId);
    setVisit((v) => v + 1);
  }, []);
  /** Cards, opened straight into something: a new card of a kind, or one card's editor. */
  const openCards = useCallback((intent: CardsIntent) => {
    setCardsIntent(intent);
    setPlaying(null);
    setPage("cards");
    setVisit((v) => v + 1);
  }, []);

  // No browser shortcuts, right click, zoom or dragging. Text boxes still edit normally.
  useEffect(() => installLockdown(), []);

  // A new WUPI is looked for at every launch and, like Steam or Discord, installed right away.
  useEffect(() => {
    if (isTauri()) void checkForUpdates(true);
  }, []);

  // The sky takes the color of the section on screen and, outside a story, the real time of
  // day. A story sets both itself while it's open (ChatScreen): its card's color, its own clock.
  const { prefs } = usePrefs();
  const livingSky = prefs.livingSky;
  useEffect(() => {
    if (playing) return;
    setSkyTint(NAV_BY_ID[page].color);
    const tell = () => setSkyPhase(livingSky ? clockPhase() : "night");
    tell();
    const t = window.setInterval(tell, 5 * 60 * 1000);
    return () => window.clearInterval(t);
  }, [page, playing, livingSky]);

  return (
    <>
      <Backdrop matte={!!playing} reroll={playing ? `play-${playing}` : `${page}-${visit}`} />
      <PawMenu />
      <QuickHub current={playing ? null : page} onNavigate={go} />
      <AssistantChat page={page} playing={playing} go={go} play={play} openCards={openCards} />

      {playing ? (
        <main className="h-full" key={`play-${playing}-${visit}`}>
          <PlayPage chatId={playing} onPlay={play} />
        </main>
      ) : (
        <main className="scroll-area h-full" key={`${page}-${visit}`}>
          {page === "home" && <HomePage go={go} play={play} openCards={openCards} />}
          {page === "explore" && <ExplorePage />}
          {page === "cards" && <CardsPage intent={cardsIntent} onPlay={play} />}
          {page === "codex" && <CodexPage />}
          {page === "saves" && <SavesPage onPlay={play} />}
          {page === "player" && <PlayerPage />}
          {page === "settings" && <SettingsPage />}
        </main>
      )}
      <LoadFailed />
      <Welcome />
      <Updating />
    </>
  );
}

export default function App() {
  return (
    <PrefsProvider>
      <LibraryProvider>
        <ChatsProvider>
          <Shell />
        </ChatsProvider>
      </LibraryProvider>
    </PrefsProvider>
  );
}
