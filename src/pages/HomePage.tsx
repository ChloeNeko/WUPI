import { ArrowRight, LoaderCircle, Play, Sprout, TriangleAlert, UserRound, WandSparkles, Zap } from "lucide-react";
import { QuickPlay } from "@/components/chat/QuickPlay";
import type { CSSProperties } from "react";
import { ArtCard } from "@/components/cards/ArtCard";
import { playedAs, SetIn, StoryMeta, useGlances } from "@/components/cards/StoryMeta";
import { PawLogo } from "@/components/brand/PawLogo";
import { PlayButton } from "@/components/chat/PlayButton";
import { Button } from "@/components/common/Button";
import { Page, SectionTitle } from "@/components/common/Page";
import { CARD_KINDS, KIND_BY_ID, type Card } from "@/lib/cards/cards";
import { messageText, useChats, type Chat } from "@/lib/story/chats";
import { useLibrary } from "@/lib/cards/library";
import type { Glance } from "@/lib/story/narrator";
import type { PageId } from "@/lib/app/nav";
import { usePrefs } from "@/lib/app/prefs";
import { DEMO_CARDS, DEMO_CHATS, DEMO_GLANCES } from "@/lib/cards/demo";
import { chatsWithCards } from "@/lib/story/recent";
import { useEngine } from "@/lib/app/useEngine";
import type { CardsIntent } from "@/pages/CardsPage";

interface HomePageProps {
  go: (id: PageId) => void;
  play: (chatId: string) => void;
  openCards: (intent: CardsIntent) => void;
  /** The tour: example stories and cards (lib/cards/demo) instead of the player's own, none of them live. */
  demo?: boolean;
}

const nothing = () => {};

function greeting() {
  const h = new Date().getHours();
  if (h < 5) return "Up Late";
  if (h < 12) return "Good Morning";
  if (h < 18) return "Good Afternoon";
  return "Good Evening";
}

function badgeOf(card: Card) {
  if (card.quick) return "Quick Play";
  return card.kind === "character" && card.cast === "group" ? "Group" : KIND_BY_ID[card.kind].label;
}

interface StoryProps {
  chat: Chat;
  card: Card;
  /** Who it's played as. */
  as: string;
  /** The World or Scenario its character's story is set in. */
  setting: Card | undefined;
  /** Its time and place, once known. */
  at: Glance | undefined;
  onPlay: () => void;
}

/** The newest story, the whole width of the page: one click and you're back in it. */
function ContinueStory({ chat, card, as, setting, at, onPlay }: StoryProps) {
  const kind = KIND_BY_ID[card.kind];
  // The newest words: a turn the player only passed to someone (a cue) has none of its own.
  const last = [...chat.messages].reverse().find((m) => messageText(m).trim());
  const line = last ? messageText(last) : "";
  return (
    <button
      type="button"
      aria-label="Continue"
      onClick={onPlay}
      className="home-hero glass relative flex w-full items-stretch gap-7 overflow-hidden rounded-[2rem] p-6 text-left outline-none"
      style={{ "--c": kind.color } as CSSProperties}
    >
      {card.image && <img src={card.image} alt="" draggable={false} className="home-hero-art" />}
      <span aria-hidden className="home-hero-veil" />

      <span
        className="relative grid aspect-[3/4] w-36 shrink-0 place-items-center overflow-hidden rounded-3xl border border-[var(--border-strong)] bg-white/[0.04]"
        style={{ color: kind.color }}
      >
        {card.image ? (
          <img src={card.image} alt="" draggable={false} className="size-full object-cover" />
        ) : (
          <kind.icon className="size-11 opacity-50" strokeWidth={1.4} />
        )}
      </span>

      <span className="relative flex min-w-0 flex-1 flex-col justify-center gap-2.5 py-1">
        <span className="flex items-center gap-2 font-display text-xs font-semibold tracking-wide" style={{ color: kind.color }}>
          <kind.icon className="size-4" strokeWidth={2.2} aria-hidden />
          {badgeOf(card)}
        </span>
        <span className="truncate font-display text-[2rem] leading-tight font-semibold tracking-wide">{card.name.trim() || "Untitled"}</span>
        <span className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[13px] text-muted-foreground">
          <span className="flex items-center gap-1.5">
            <UserRound className="size-3.5" strokeWidth={2.2} aria-hidden />
            {as}
          </span>
          {chat.legacy && (
            <span className="flex items-center gap-1.5">
              <Sprout className="size-3.5" strokeWidth={2.2} aria-hidden />
              After {chat.legacy.previousName}
            </span>
          )}
          <SetIn setting={setting} />
          <StoryMeta at={at} />
        </span>
        {line && <span className="line-clamp-2 max-w-3xl text-[15px] leading-relaxed text-foreground/70">{line}</span>}
      </span>

      <span aria-hidden className="home-hero-play relative shrink-0 self-center">
        <Play className="size-7 translate-x-0.5" strokeWidth={2.2} />
      </span>
    </button>
  );
}

/** One of the other recent stories. */
function StoryTile({ chat, card, as, setting, at, onPlay }: StoryProps) {
  const kind = KIND_BY_ID[card.kind];
  return (
    <button
      type="button"
      onClick={onPlay}
      className="home-tile glass flex min-w-0 items-center gap-4 rounded-3xl p-3 pr-5 text-left outline-none"
      style={{ "--c": kind.color } as CSSProperties}
    >
      <span
        className="grid aspect-[3/4] w-14 shrink-0 place-items-center overflow-hidden rounded-2xl border border-[var(--border)] bg-white/[0.04]"
        style={{ color: kind.color }}
      >
        {card.image ? (
          <img src={card.image} alt="" draggable={false} className="size-full object-cover" />
        ) : (
          <kind.icon className="size-6 opacity-60" strokeWidth={1.6} />
        )}
      </span>
      <span className="flex min-w-0 flex-1 flex-col gap-1">
        <span className="truncate font-display text-base font-semibold tracking-wide">{card.name.trim() || "Untitled"}</span>
        <span className="flex items-center gap-1.5 text-[13px] text-muted-foreground">
          <UserRound className="size-3.5 shrink-0" strokeWidth={2.2} aria-hidden />
          <span className="truncate">{chat.legacy ? `${as}, After ${chat.legacy.previousName}` : as}</span>
        </span>
        <SetIn setting={setting} />
        <StoryMeta at={at} />
      </span>
    </button>
  );
}

/**
 * Home: straight back into the newest story, the other recent ones a click away, and the cards
 * still waiting to be played beside the three ways to make a new one.
 */
export function HomePage({ go, play, openCards, demo = false }: HomePageProps) {
  const { prefs } = usePrefs();
  const own = useChats();
  const library = useLibrary();
  const live = useEngine();
  const engine = demo ? null : live;
  const name = prefs.callName.trim() || "Traveler";
  const chats = demo ? DEMO_CHATS : own.chats;
  const cards = demo ? DEMO_CARDS : library.cards;
  const players = demo ? [] : library.players;

  // Quick Play stories with the card the Designer wrote for them.
  const stories = chatsWithCards(chats, demo ? DEMO_CARDS : library.allCards);
  const [newest, ...rest] = stories;
  const others = rest.slice(0, 4);
  const glances = useGlances(demo ? [] : stories.slice(0, 5).map((s) => s.chat.id));
  const at = demo ? DEMO_GLANCES : glances;

  // Cards with no story yet come first: they're the ones still waiting.
  const played = new Set(chats.map((c) => c.cardId));
  const fresh = [...cards].sort((a, b) => Number(played.has(a.id)) - Number(played.has(b.id)) || b.updatedAt - a.updatedAt).slice(0, 4);

  const ready = demo || (own.ready && library.ready);
  const story = (s: { chat: Chat; card: Card }) => ({
    chat: s.chat,
    card: s.card,
    as: playedAs(s.chat, players, prefs.callName),
    setting: s.chat.setting ? library.allCards.find((c) => c.id === s.chat.setting) : undefined,
    at: at[s.chat.id],
    onPlay: demo ? nothing : () => play(s.chat.id),
  });

  return (
    <Page>
      <section className="mb-10 flex items-end justify-between gap-6">
        <div className="min-w-0">
          <p className="mb-2 font-display text-[15px] font-medium tracking-wide text-muted-foreground">{greeting()},</p>
          <h1 className="font-display text-5xl font-semibold tracking-wide">
            <span
              className="bg-clip-text text-transparent"
              style={{ backgroundImage: "linear-gradient(100deg, var(--primary), var(--pastel-lavender) 55%, var(--pastel-sky))" }}
            >
              {name}
            </span>
          </h1>
        </div>
        {/* Only while there's something to say: the model still loading, or down. */}
        {engine?.narrator === "starting" && (
          <span className="home-engine">
            <LoaderCircle className="size-4 animate-spin" strokeWidth={2.4} aria-hidden />
            Waking Up
          </span>
        )}
        {engine?.narrator === "failed" && (
          <button type="button" className="home-engine is-down" onClick={() => go("settings")}>
            <TriangleAlert className="size-4" strokeWidth={2.4} aria-hidden />
            The Engine Is Asleep
          </button>
        )}
      </section>

      {ready && (
        <>
          <section className="mb-10">
            <SectionTitle>Continue</SectionTitle>
            {newest ? (
              <ContinueStory {...story(newest)} />
            ) : (
              <div className="glass flex items-center gap-5 rounded-[2rem] p-8">
                <PawLogo className="size-14 opacity-90" />
                <p className="font-display text-2xl font-medium tracking-wide text-muted-foreground">No Adventures Yet</p>
              </div>
            )}
          </section>

          {others.length > 0 && (
            <section className="mb-10">
              <SectionTitle
                action={
                  <Button variant="ghost" size="icon" aria-label="All Saves" onClick={() => go("saves")}>
                    <ArrowRight />
                  </Button>
                }
              >
                Recent Stories
              </SectionTitle>
              <div className="grid grid-cols-2 gap-4">
                {others.map((s) => (
                  <StoryTile key={s.chat.id} {...story(s)} />
                ))}
              </div>
            </section>
          )}

          <section>
            <SectionTitle
              action={
                cards.length > fresh.length ? (
                  <Button variant="ghost" size="icon" aria-label="All Cards" onClick={() => go("cards")}>
                    <ArrowRight />
                  </Button>
                ) : undefined
              }
            >
              Begin a New Story
            </SectionTitle>
            <div className="flex flex-col gap-5">
              {/* Every way to begin, in one row of equal buttons: the two that need no card made
                  by hand on the left, lit in their own colors, then the three blank cards. One
                  row shares every edge; a column beside the cards never matched their height. */}
              <div className="home-starts">
                <div className="grid grid-cols-2 gap-3">
                  {/* No card first: the first message says what to play. */}
                  {demo ? (
                    <button type="button" className="home-new home-lit glass" style={{ "--c": "var(--primary)" } as CSSProperties}>
                      <span className="home-new-icon">
                        <Zap className="size-5" strokeWidth={1.9} aria-hidden />
                      </span>
                      Quick Play
                    </button>
                  ) : (
                    <QuickPlay onStart={play} className="home-new home-lit glass" />
                  )}
                  {/* A card designed together with the AI, in a conversation. */}
                  <button
                    type="button"
                    className="home-new home-lit glass"
                    style={{ "--c": "var(--pastel-sky)" } as CSSProperties}
                    onClick={demo ? nothing : () => openCards({ filter: "all", wizard: true })}
                  >
                    <span className="home-new-icon">
                      <WandSparkles className="size-5" strokeWidth={1.9} aria-hidden />
                    </span>
                    Card Wizard
                  </button>
                </div>
                <div className="home-split" aria-hidden />
                <div className="grid grid-cols-3 gap-3">
                  {CARD_KINDS.map((k) => (
                    <button
                      key={k.id}
                      type="button"
                      className="home-new glass"
                      style={{ "--c": k.color } as CSSProperties}
                      onClick={() => openCards({ filter: k.id, create: k.id })}
                    >
                      <span className="home-new-icon">
                        <k.icon className="size-5" strokeWidth={1.9} aria-hidden />
                      </span>
                      New {k.label}
                    </button>
                  ))}
                </div>
              </div>
              {fresh.length > 0 ? (
                <div className="grid grid-cols-4 gap-5">
                  {fresh.map((c) => {
                    const k = KIND_BY_ID[c.kind];
                    return (
                      <ArtCard
                        key={c.id}
                        name={c.name}
                        image={c.image}
                        icon={k.icon}
                        color={k.color}
                        badge={badgeOf(c)}
                        onClick={demo ? nothing : () => openCards({ filter: "all", editId: c.id })}
                        action={demo ? undefined : <PlayButton card={c} onStart={play} />}
                      />
                    );
                  })}
                </div>
              ) : (
                <div className="glass grid min-h-44 place-items-center rounded-3xl font-display text-lg font-medium tracking-wide text-muted-foreground">
                  No Cards Yet
                </div>
              )}
            </div>
          </section>
        </>
      )}
    </Page>
  );
}
