import type { Card } from "@/lib/cards";
import type { Chat } from "@/lib/chats";

/** Chats paired with their card, newest first. Chats whose card was deleted are left out. */
export function chatsWithCards(chats: Chat[], cards: Card[]): { chat: Chat; card: Card }[] {
  return chats
    .flatMap((chat) => {
      const card = cards.find((c) => c.id === chat.cardId);
      return card ? [{ chat, card }] : [];
    })
    .sort((a, b) => b.chat.updatedAt - a.chat.updatedAt);
}
