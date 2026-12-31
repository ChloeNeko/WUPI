/**
 * Where the player was in a story when they left it for another page: the words not sent yet and
 * the spot they had scrolled up to. Coming back puts both as they were. Kept while WUPI is open.
 */
export interface StoryPlace {
  words: string;
  /** The message at the top of the screen and how far it sat from the top. Null at the newest one. */
  at: { id: string; offset: number } | null;
}

const places = new Map<string, StoryPlace>();

export const placeOf = (chatId: string): StoryPlace | undefined => places.get(chatId);

export function keepPlace(chatId: string, place: StoryPlace) {
  if (place.words.trim() || place.at) places.set(chatId, place);
  else places.delete(chatId);
}
