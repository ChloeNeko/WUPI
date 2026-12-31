import type { Card, CardKind } from "@/lib/cards/cards";
import type { Chat } from "@/lib/story/chats";
import type { Glance } from "@/lib/story/narrator";

/**
 * Example cards and stories the tour shows on Home and Cards, so a brand new player sees the app
 * filled out instead of their own empty pages. Only ever shown, never saved, and none of it can
 * be opened or played.
 */

/** A simple painted scene for a card's cover: a sky, a glow and hills, in the card's colors. */
function scene(sky: [string, string], glow: string, hills: [string, string, string], stars = false): string {
  const dots = stars
    ? Array.from({ length: 22 }, (_, i) => {
        const x = (i * 137) % 300;
        const y = (i * 71) % 190;
        return `<circle cx="${x}" cy="${y}" r="${i % 4 === 0 ? 1.6 : 0.9}" fill="#fff" opacity="${0.35 + (i % 3) * 0.2}"/>`;
      }).join("")
    : "";
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 400" preserveAspectRatio="xMidYMid slice">
<defs>
<linearGradient id="s" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${sky[0]}"/><stop offset="1" stop-color="${sky[1]}"/></linearGradient>
<radialGradient id="g"><stop offset="0" stop-color="${glow}" stop-opacity="0.9"/><stop offset="1" stop-color="${glow}" stop-opacity="0"/></radialGradient>
</defs>
<rect width="300" height="400" fill="url(#s)"/>${dots}
<circle cx="205" cy="120" r="110" fill="url(#g)"/>
<circle cx="205" cy="120" r="30" fill="${glow}"/>
<path d="M0 250 Q70 200 140 235 T300 215 V400 H0Z" fill="${hills[0]}"/>
<path d="M0 295 Q90 255 175 285 T300 270 V400 H0Z" fill="${hills[1]}"/>
<path d="M0 340 Q110 310 200 335 T300 325 V400 H0Z" fill="${hills[2]}"/>
</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

const HOUR = 60 * 60 * 1000;
/** Fixed times, so the order never changes. */
const T = 1_700_000_000_000;

function card(id: string, kind: CardKind, name: string, image: string, cast?: "solo" | "group"): Card {
  return {
    id: `demo-${id}`,
    kind,
    name,
    image,
    description: "",
    introductions: [""],
    codex: [],
    ...(kind === "character" ? { cast: cast ?? "solo", members: [] } : {}),
    createdAt: T,
    updatedAt: T,
  };
}

export const DEMO_CARDS: Card[] = [
  card("mira", "character", "Mira Ashvale", scene(["#2a1f4a", "#c17aa8"], "#ffd9c2", ["#5a3a6e", "#3a2752", "#221838"])),
  card("market", "scenario", "The Lantern Market", scene(["#1c1530", "#a8553f"], "#ffc27a", ["#6b3a32", "#45261f", "#2a1814"], true)),
  card("hollowmere", "world", "Hollowmere", scene(["#123033", "#5fa39a"], "#e6fff6", ["#2f5f58", "#1f4440", "#122a28"])),
  card("rook", "character", "Captain Rook", scene(["#0f1b33", "#3f6ea8"], "#dfe9ff", ["#24426b", "#172d4d", "#0d1b30"], true)),
  card("wayfarers", "character", "The Wayfarers", scene(["#2b2140", "#d29a6a"], "#fff0c9", ["#6a4b5c", "#473246", "#2b1f2e"]), "group"),
  card("starfall", "scenario", "Starfall Academy", scene(["#0c0a22", "#4b3d8f"], "#cbbcff", ["#2e2860", "#1f1a45", "#120f2b"], true)),
];

function chat(id: string, cardId: string, hoursAgo: number, line: string): Chat {
  return {
    id: `demo-chat-${id}`,
    cardId: `demo-${cardId}`,
    playerId: null,
    messages: [{ id: `demo-msg-${id}`, role: "narrator", versions: [line], current: 0 }],
    createdAt: T - (hoursAgo + 48) * HOUR,
    updatedAt: T - hoursAgo * HOUR,
  };
}

export const DEMO_CHATS: Chat[] = [
  chat("mira", "mira", 1, "Mira unrolls the old map across the table and taps a coastline that shouldn't exist. “There. That's where the lights were.”"),
  chat("market", "market", 20, "Paper lanterns sway overhead as the merchant leans closer, lowering her voice."),
  chat("hollowmere", "hollowmere", 50, "Mist curls off the lake as the ferry bumps against the dock."),
  chat("rook", "rook", 80, "The deck lurches under a wave, and Rook only grins wider."),
  chat("wayfarers", "wayfarers", 120, "The campfire crackles while the others argue over which road to take."),
];

export const DEMO_GLANCES: Record<string, Glance> = {
  "demo-chat-mira": { chatId: "demo-chat-mira", time: "Day 4, 21:40", sky: "night", place: "The Salt Road Inn", fallen: false },
  "demo-chat-market": { chatId: "demo-chat-market", time: "Day 2, 19:05", sky: "evening", place: "Lantern Row", fallen: false },
  "demo-chat-hollowmere": { chatId: "demo-chat-hollowmere", time: "Day 7, 06:20", sky: "dawn", place: "Hollowmere Docks", fallen: false },
  "demo-chat-rook": { chatId: "demo-chat-rook", time: "Day 12, 14:30", sky: "afternoon", place: "The Gray Gull", fallen: false },
  "demo-chat-wayfarers": { chatId: "demo-chat-wayfarers", time: "Day 1, 22:15", sky: "night", place: "Crossroads Camp", fallen: false },
};
