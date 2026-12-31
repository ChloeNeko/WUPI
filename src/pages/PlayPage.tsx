import { BookX } from "lucide-react";
import { ChatScreen } from "@/components/chat/ChatScreen";
import { EmptyState, Page } from "@/components/common/Page";
import { useChats } from "@/lib/story/chats";
import { useLibrary } from "@/lib/cards/library";
import { usePrefs } from "@/lib/app/prefs";

/** The roleplay itself. Opened from a card, Continue on Home, or Saves. */
export function PlayPage({ chatId, at, onPlay }: { chatId: string; at?: string; onPlay: (chatId: string) => void }) {
  const { ready: chatsReady, chats } = useChats();
  // Every card, Quick Play's own included.
  const { ready: libraryReady, allCards: cards, players } = useLibrary();
  const { prefs } = usePrefs();

  if (!chatsReady || !libraryReady) return null;

  const chat = chats.find((c) => c.id === chatId);
  const card = chat && cards.find((c) => c.id === chat.cardId);
  if (!chat || !card) {
    return (
      <Page>
        <EmptyState icon={BookX} title="Story Not Found" />
      </Page>
    );
  }

  const pc = chat.playerId ? players.find((p) => p.id === chat.playerId) : undefined;
  // Without a Player Card the user plays under the Name in Settings. The Profile's Description
  // is only for WUPI's own chat (how WUPI describes them), so it stays out of the story.
  const player = {
    name: pc?.name.trim() || prefs.callName.trim() || "Traveler",
    description: pc ? pc.description : "",
    image: pc?.image ?? null,
    codex: pc?.codex ?? [],
  };

  return <ChatScreen key={chat.id} initial={chat} at={at} card={card} player={player} onPlay={onPlay} />;
}
