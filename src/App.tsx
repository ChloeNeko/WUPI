import { useCallback, useEffect, useState } from "react";
import { Backdrop } from "@/components/shell/Backdrop";
import { QuickHub } from "@/components/shell/QuickHub";
import { AssistantChat } from "@/components/shell/AssistantChat";
import { PawMenu } from "@/components/shell/PawMenu";
import type { PageId } from "@/lib/nav";
import { installLockdown } from "@/lib/lockdown";
import { ChatsProvider } from "@/lib/chats";
import { LibraryProvider } from "@/lib/library";
import { PrefsProvider } from "@/lib/prefs";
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

  // No browser shortcuts, right click, zoom or dragging. Text boxes still edit normally.
  useEffect(() => installLockdown(), []);

  return (
    <>
      <Backdrop />
      <PawMenu />
      <QuickHub current={playing ? null : page} onNavigate={go} />
      <AssistantChat />

      {playing ? (
        <main className="h-full" key={`play-${playing}-${visit}`}>
          <PlayPage chatId={playing} onPlay={play} />
        </main>
      ) : (
        <main className="scroll-area h-full" key={`${page}-${visit}`}>
          {page === "home" && <HomePage go={go} play={play} />}
          {page === "explore" && <ExplorePage />}
          {page === "cards" && <CardsPage intent={cardsIntent} onPlay={play} />}
          {page === "codex" && <CodexPage />}
          {page === "saves" && <SavesPage onPlay={play} />}
          {page === "player" && <PlayerPage />}
          {page === "settings" && <SettingsPage />}
        </main>
      )}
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
