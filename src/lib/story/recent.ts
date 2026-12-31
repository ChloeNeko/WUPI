import type { Card } from "@/lib/cards/cards";
import type { Chat } from "@/lib/story/chats";

/** Chats paired with their card, newest first. Chats whose card was deleted are left out. */
export function chatsWithCards(chats: Chat[], cards: Card[]): { chat: Chat; card: Card }[] {
  return chats
    .flatMap((chat) => {
      const card = cards.find((c) => c.id === chat.cardId);
      return card ? [{ chat, card }] : [];
    })
    .sort((a, b) => b.chat.updatedAt - a.chat.updatedAt);
}

/** Chats whose card was deleted. They can't be played anymore, only deleted. */
export function orphanedChats(chats: Chat[], cards: Card[]): Chat[] {
  const ids = new Set(cards.map((c) => c.id));
  return chats.filter((c) => !ids.has(c.cardId)).sort((a, b) => b.updatedAt - a.updatedAt);
}
