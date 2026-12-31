import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { NewsPrompt } from "@/components/onboarding/NewsPrompt";
import { Setup } from "@/components/onboarding/Setup";
import { REVEAL_ALL, REVEAL_NONE, Tour, type Reveal } from "@/components/onboarding/Tour";
import { Backdrop } from "@/components/shell/Backdrop";
import { Downloads } from "@/components/shell/Downloads";
import { QuickHub } from "@/components/shell/QuickHub";
import { AssistantChat } from "@/components/shell/AssistantChat";
import { ApiNotice } from "@/components/shell/ApiNotice";
import { LoadFailed } from "@/components/shell/LoadFailed";
import { PawMenu } from "@/components/shell/PawMenu";
import { StoryReturn } from "@/components/shell/StoryReturn";
import { UpdateAlert } from "@/components/shell/UpdateAlert";
import { UpdatePrompt } from "@/components/shell/UpdatePrompt";
import { Updating } from "@/components/shell/Updating";
import { WhatsNew } from "@/components/shell/WhatsNew";
import { startPhase } from "@/lib/app/setup";
import { checkForUpdates } from "@/lib/app/update";
import { NAV_BY_ID, type PageId } from "@/lib/app/nav";
import { installLockdown } from "@/lib/app/lockdown";
import { ChatsProvider, useChats } from "@/lib/story/chats";
import { LibraryProvider, useLibrary } from "@/lib/cards/library";
import { PrefsProvider, usePrefs } from "@/lib/app/prefs";
import { openSettingsAt } from "@/lib/app/settingsSection";
import { clockPhase, setSkyPhase, setSkyTint } from "@/lib/app/sky";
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

/** Finding out where to start, the first-run setup on its own screen, its tour, or the app. */
type Phase = "loading" | "setup" | "tour" | "app";

function Shell() {
  const [phase, setPhase] = useState<Phase>("loading");
  /** What of the app is built: all of it, except while the tour builds it piece by piece. */
  const [reveal, setReveal] = useState<Reveal>(REVEAL_ALL);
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

  /** The story last played, a click away from every other page (StoryReturn). */
  const [lastPlayed, setLastPlayed] = useState(playing);
  if (playing && playing !== lastPlayed) setLastPlayed(playing);

  /** The message it opens on, when it was found by searching. */
  const [playAt, setPlayAt] = useState<string>();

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
  const play = useCallback((chatId: string, at?: string) => {
    setPlaying(chatId);
    setPlayAt(at);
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

  // A new WUPI is looked for at every launch, unless updates are set to be checked by hand
  // (Settings > About); one found asks what to do or installs on closing (UpdatePrompt).
  const { prefs, setPrefs } = usePrefs();
  const updateMode = prefs.updateMode;
  useEffect(() => {
    if ((isTauri() || import.meta.env.DEV) && updateMode !== "manual") void checkForUpdates(true);
    // Once, at launch, with the setting as it was saved.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // The first time, the setup comes first and then the tour; a tour cut short starts again.
  useEffect(() => {
    void startPhase().then((p) => {
      if (p === "tour") startTour();
      else setPhase(p);
    });
    // startTour is stable; this runs once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const startTour = useCallback(() => {
    setReveal(REVEAL_NONE);
    setPlaying(null);
    setPage("home");
    setVisit((v) => v + 1);
    setPhase("tour");
  }, []);

  const endTour = useCallback(() => {
    setReveal(REVEAL_ALL);
    setPhase("app");
    go("home");
  }, [go]);

  // While the tour builds the app, each new piece pops in.
  useEffect(() => {
    document.body.classList.toggle("touring", phase === "tour");
  }, [phase]);

  // The sky takes the color of the section on screen and, outside a story, the real time of
  // day. A story sets both itself while it's open (ChatScreen): its card's color, its own clock.
  useEffect(() => {
    if (playing) return;
    setSkyTint(NAV_BY_ID[page].color);
    const tell = () => setSkyPhase(clockPhase());
    tell();
    const t = window.setInterval(tell, 5 * 60 * 1000);
    return () => window.clearInterval(t);
  }, [page, playing]);
  // Background None: the plain matte everywhere, and the sky stops running.
  const noSky = prefs.background === "none";
  // The story's own picture behind it: the story's, else its card's, else the World's it's set
  // in, unless the story has none.
  const { chats, bin, ready: chatsReady, binRead } = useChats();
  const { allCards: cards, ready: libraryReady, deleteCard } = useLibrary();
  // A Quick Play card lives only as long as its story: one whose story is gone from the bin too
  // (or never got saved) goes with it.
  useEffect(() => {
    if (!chatsReady || !libraryReady || !binRead) return;
    const used = new Set([...chats, ...bin].map((c) => c.cardId));
    for (const c of cards) if (c.quick && !used.has(c.id)) deleteCard(c.id);
  }, [chats, bin, cards, chatsReady, libraryReady, binRead, deleteCard]);
  const story = playing ? chats.find((c) => c.id === playing) : undefined;
  const storyCard = story ? cards.find((c) => c.id === story.cardId) : undefined;
  const left = !playing && lastPlayed ? chats.find((c) => c.id === lastPlayed) : undefined;
  const leftCard = left ? cards.find((c) => c.id === left.cardId) : undefined;
  const storySetting = story?.setting ? cards.find((c) => c.id === story.setting) : undefined;
  const scene = story ? (story.background === undefined ? (storyCard?.background ?? storySetting?.background ?? null) : story.background) : null;

  // The setup has the sky to itself: none of the app shows until it's done.
  if (phase === "loading" || phase === "setup") {
    return (
      <>
        <Backdrop matte={false} reroll="setup" />
        {phase === "setup" && (
          <Setup
            onDone={(tour) => {
              // Everything is new to someone who just set WUPI up, so there's no What's New.
              setPrefs({ whatsNew: __APP_VERSION__ });
              if (tour) startTour();
              else endTour();
            }}
          />
        )}
        <UpdatePrompt />
        <Updating />
      </>
    );
  }

  return (
    <>
      <Backdrop matte={!!playing || noSky} reroll={playing ? `play-${playing}` : `${page}-${visit}`} image={scene} />
      {reveal.paw && <PawMenu />}
      {phase === "app" && left && leftCard && <StoryReturn card={leftCard} onReturn={() => play(left.id)} />}
      <QuickHub current={playing ? null : page} onNavigate={go} shown={reveal.hub} forceOpen={reveal.hubOpen} keys={phase === "app"} />
      {reveal.cat && <AssistantChat page={page} playing={playing} go={go} play={play} openCards={openCards} />}

      {playing ? (
        <main className="h-full" key={`play-${playing}-${visit}`}>
          <PlayPage chatId={playing} at={playAt} onPlay={play} />
        </main>
      ) : (
        <main className="scroll-area h-full transition-opacity duration-700" style={{ opacity: reveal.page ? 1 : 0 }} key={`${page}-${visit}`}>
          {/* The tour shows Home and Cards filled out with example cards, not the player's own. */}
          {page === "home" && <HomePage go={go} play={play} openCards={openCards} demo={phase === "tour"} />}
          {page === "explore" && <ExplorePage />}
          {page === "cards" && <CardsPage intent={cardsIntent} onPlay={play} demo={phase === "tour"} />}
          {page === "codex" && <CodexPage />}
          {page === "saves" && <SavesPage onPlay={play} />}
          {page === "player" && <PlayerPage />}
          {page === "settings" && <SettingsPage />}
        </main>
      )}
      {phase === "tour" && <Tour onReveal={setReveal} go={go} openCards={openCards} onEnd={endTour} />}
      {/* An install from before 0.2.1: what's new, and the local model it needs now. */}
      {phase === "app" && <NewsPrompt />}
      {phase === "app" && <WhatsNew />}
      {phase === "app" && <UpdateAlert />}
      <LoadFailed />
      <Downloads />
      {phase === "app" && (
        <ApiNotice
          onSettings={() => {
            openSettingsAt("online");
            go("settings");
          }}
        />
      )}
      <UpdatePrompt />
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
