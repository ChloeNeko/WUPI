import { Compass, Play, Sparkles } from "lucide-react";
import { Button } from "@/components/common/Button";
import { Page, SectionTitle } from "@/components/common/Page";
import { KIND_BY_ID } from "@/lib/cards";
import { messageText, useChats } from "@/lib/chats";
import { useLibrary } from "@/lib/library";
import type { PageId } from "@/lib/nav";
import { usePrefs } from "@/lib/prefs";
import { chatsWithCards } from "@/lib/recent";

interface HomePageProps {
  go: (id: PageId) => void;
  play: (chatId: string) => void;
}

function greeting() {
  const h = new Date().getHours();
  if (h < 5) return "Up Late";
  if (h < 12) return "Good Morning";
  if (h < 18) return "Good Afternoon";
  return "Good Evening";
}

export function HomePage({ go, play }: HomePageProps) {
  const { prefs } = usePrefs();
  const { chats } = useChats();
  const { cards } = useLibrary();
  const name = prefs.callName.trim() || "Traveler";
  const recent = chatsWithCards(chats, cards)[0];
  const kind = recent ? KIND_BY_ID[recent.card.kind] : null;
  const lastMessage = recent?.chat.messages.at(-1);
  const lastLine = lastMessage ? messageText(lastMessage) : "";

  return (
    <Page>
      <section className="mb-12">
        <p className="mb-2 font-display text-[15px] font-medium tracking-wide text-muted-foreground">{greeting()},</p>
        <h1 className="font-display text-5xl font-semibold tracking-wide">
          <span
            className="bg-clip-text text-transparent"
            style={{ backgroundImage: "linear-gradient(100deg, var(--primary), var(--pastel-lavender) 55%, var(--pastel-sky))" }}
          >
            {name}
          </span>
        </h1>
      </section>

      <section>
        <SectionTitle>Continue</SectionTitle>
        <div className="glass relative flex items-center justify-between gap-8 overflow-hidden rounded-[2rem] p-8">
          <span
            aria-hidden
            className="absolute -left-16 -top-24 size-72 rounded-full opacity-20 blur-3xl"
            style={{ background: kind?.color ?? "var(--primary)" }}
          />
          {recent && kind ? (
            <div className="relative flex min-w-0 items-center gap-5">
              <span
                className="grid size-16 shrink-0 place-items-center overflow-hidden rounded-3xl border border-[var(--border-strong)] bg-white/[0.04]"
                style={{ color: kind.color }}
              >
                {recent.card.image ? (
                  <img src={recent.card.image} alt="" draggable={false} className="size-full object-cover" />
                ) : (
                  <kind.icon className="size-7" strokeWidth={1.8} />
                )}
              </span>
              <div className="min-w-0">
                <p className="truncate font-display text-2xl font-semibold tracking-wide">{recent.card.name.trim() || "Untitled"}</p>
                {lastLine && <p className="mt-1 line-clamp-2 max-w-2xl text-sm leading-relaxed text-muted-foreground">{lastLine}</p>}
              </div>
            </div>
          ) : (
            <div className="relative flex items-center gap-5">
              <span className="grid size-16 place-items-center rounded-3xl border border-[var(--border-strong)] bg-white/[0.04] text-primary">
                <Play className="size-7 translate-x-0.5" strokeWidth={1.8} />
              </span>
              <p className="font-display text-2xl font-medium tracking-wide text-muted-foreground">No Adventures Yet</p>
            </div>
          )}
          <div className="relative flex shrink-0 gap-3">
            <Button variant="glass" size="icon-lg" aria-label="Explore" onClick={() => go("explore")}>
              <Compass />
            </Button>
            <Button variant={recent ? "glass" : "primary"} size="icon-lg" aria-label="Start New" onClick={() => go("cards")}>
              <Sparkles />
            </Button>
            {recent && (
              <Button variant="primary" size="icon-lg" aria-label="Continue" onClick={() => play(recent.chat.id)}>
                <Play className="translate-x-px" />
              </Button>
            )}
          </div>
        </div>
      </section>
    </Page>
  );
}
