import { blankCard, blankCodex, blankEntry, blankPlayer, type Card, type Codex, type CodexEntry, type PlayerCard } from "@/lib/cards/cards";
import type { Chat, ChatMessage } from "@/lib/story/chats";
import { smartQuotes } from "@/lib/story/chatText";
import { cropImage } from "@/lib/cards/image";

/**
 * Bringing in what other apps made: character cards (SillyTavern, Chub, RisuAI, Agnai,
 * Pygmalion; PNG with the card inside, or JSON; versions 1 to 3), lorebooks (SillyTavern World
 * Info, character books, NovelAI, Agnai, RisuAI) and chat logs (SillyTavern .jsonl, Agnai,
 * RisuAI, plain role/content lists). Everything is read here in the app; nothing goes online.
 *
 * {{char}} and {{user}} are kept as written: they're filled in when a story starts and every
 * time the story is sent to the AI (chatText.fillNames), so they always name the card and
 * whoever is playing it.
 */

type Json = Record<string, unknown>;

const isObj = (v: unknown): v is Json => !!v && typeof v === "object" && !Array.isArray(v);
const str = (v: unknown) => (typeof v === "string" ? v : "");
const strs = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : []);

/** A failed import, said in words the user can act on. */
export class ImportError extends Error {}

/* PNG cards */

/** The text chunks of a PNG (tEXt, zTXt, iTXt), by keyword. */
async function pngText(bytes: Uint8Array): Promise<Record<string, string>> {
  const sig = [137, 80, 78, 71, 13, 10, 26, 10];
  if (bytes.length < 8 || sig.some((b, i) => bytes[i] !== b)) throw new ImportError("That Image Isn't a PNG Card");
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const latin1 = new TextDecoder("latin1");
  const utf8 = new TextDecoder("utf-8");
  const out: Record<string, string> = {};
  let p = 8;
  while (p + 12 <= bytes.length) {
    const len = view.getUint32(p);
    const type = latin1.decode(bytes.subarray(p + 4, p + 8));
    const data = bytes.subarray(p + 8, Math.min(bytes.length, p + 8 + len));
    p += 12 + len;
    if (type === "IEND") break;
    if (type !== "tEXt" && type !== "zTXt" && type !== "iTXt") continue;
    const nul = data.indexOf(0);
    if (nul <= 0) continue;
    const key = latin1.decode(data.subarray(0, nul));
    try {
      if (type === "tEXt") out[key] = latin1.decode(data.subarray(nul + 1));
      else if (type === "zTXt") out[key] = latin1.decode(await inflate(data.subarray(nul + 2)));
      else {
        // iTXt: keyword, compression flag, method, language\0, translated keyword\0, text.
        const compressed = data[nul + 1] === 1;
        const lang = data.indexOf(0, nul + 3);
        const translated = lang < 0 ? -1 : data.indexOf(0, lang + 1);
        if (translated < 0) continue;
        const body = data.subarray(translated + 1);
        out[key] = utf8.decode(compressed ? await inflate(body) : body);
      }
    } catch {
      // A chunk that won't read is skipped; the card may still be in another one.
    }
  }
  return out;
}

async function inflate(data: Uint8Array): Promise<Uint8Array> {
  // zTXt and compressed iTXt are zlib streams, which is what "deflate" reads.
  const stream = new Blob([new Uint8Array(data)]).stream().pipeThrough(new DecompressionStream("deflate"));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

/** Base64 (as cards store it) to the UTF-8 text inside. */
function fromBase64(b64: string): string {
  const bin = atob(b64.trim());
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new TextDecoder("utf-8").decode(bytes);
}

/** The card JSON inside a PNG: the V3 chunk when there is one, else the V2/V1 one. */
async function cardFromPng(bytes: Uint8Array): Promise<Json> {
  const chunks = await pngText(bytes);
  const keys = Object.keys(chunks);
  const pick = (name: string) => keys.find((k) => k.toLowerCase() === name);
  const key = pick("ccv3") ?? pick("chara");
  if (!key) throw new ImportError("That PNG Has No Character Card Inside");
  const raw = chunks[key].trim();
  try {
    return JSON.parse(raw.startsWith("{") ? raw : fromBase64(raw)) as Json;
  } catch {
    throw new ImportError("The Card Inside That PNG Couldn't Be Read");
  }
}

/** The card's picture: cropped to WUPI's 3:4 portrait at the largest crop, a little above center
 *  so faces stay in, the same way the crop tool starts. */
async function portrait(file: Blob): Promise<string | null> {
  const url = URL.createObjectURL(file);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const i = new Image();
      i.onload = () => resolve(i);
      i.onerror = reject;
      i.src = url;
    });
    const w = img.naturalWidth;
    const h = img.naturalHeight;
    if (!w || !h) return null;
    const area =
      w / h > 3 / 4
        ? { width: Math.round((h * 3) / 4), height: h, x: Math.round((w - (h * 3) / 4) / 2), y: 0 }
        : { width: w, height: Math.round((w * 4) / 3), x: 0, y: Math.round((h - (w * 4) / 3) * 0.2) };
    return await cropImage(url, area);
  } catch {
    return null;
  } finally {
    URL.revokeObjectURL(url);
  }
}

/* Character cards */

/** A character card from any app, in one shape. */
export interface ForeignCard {
  name: string;
  description: string;
  personality: string;
  scenario: string;
  firstMessage: string;
  greetings: string[];
  book: Json | null;
}

/** Reads V1, V2 and V3 cards (spec and data), Pygmalion's and Agnai's. */
function readCard(raw: Json): ForeignCard {
  const d = isObj(raw.data) && (str(raw.spec).startsWith("chara_card") || str(raw.data.name)) ? raw.data : raw;
  // Agnai keeps the personality as a persona with attributes.
  const persona = isObj(d.persona) ? d.persona : null;
  const attrs = persona && isObj(persona.attributes) ? persona.attributes : null;
  const personaText = attrs
    ? Object.entries(attrs)
        .map(([k, v]) => `${k}: ${strs(v).join(", ")}`)
        .join("\n")
    : str(d.persona);
  const card: ForeignCard = {
    name: (str(d.name) || str(d.char_name) || str(d.nickname)).trim(),
    description: str(d.description) || str(d.char_persona) || personaText,
    personality: str(d.personality),
    scenario: str(d.scenario) || str(d.world_scenario),
    firstMessage: str(d.first_mes) || str(d.char_greeting) || str(d.greeting),
    greetings: strs(d.alternate_greetings).concat(strs(d.alternateGreetings)),
    book: isObj(d.character_book) ? d.character_book : isObj(d.characterBook) ? d.characterBook : null,
  };
  if (!card.name && !card.description && !card.firstMessage) throw new ImportError("That File Isn't a Character Card");
  return card;
}

/** Cards and chats made for other apps often carry HTML (line breaks, styled spans, pictures):
 * WUPI keeps the words. <BOT> and <USER> stay, since they're names (chatText.fillNames). */
export function withoutHtml(text: string): string {
  return text
    .replace(/\r\n/g, "\n")
    .replace(/<!--[\s\S]*?-->/g, "")
    .replace(/<\s*br\s*\/?\s*>/gi, "\n")
    .replace(/<\/\s*(p|div|li|h[1-6]|blockquote|tr)\s*>/gi, "\n")
    .replace(/<(?!(?:BOT|USER)>)\/?[a-z][^<>]*>/gi, "")
    .replace(/&nbsp;/g, " ")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#0?39;|&apos;/g, "'")
    .replace(/&amp;/g, "&")
    .replace(/[ \t]+\n/g, "\n")
    .replace(/\n{3,}/g, "\n\n");
}

/** Markdown asterisks around actions (*smiles*) become plain prose, the way WUPI writes. */
export function plainProse(text: string): string {
  return withoutHtml(text).replace(/\*{1,3}([^*\n]+?)\*{1,3}/g, "$1").trim();
}

/** The description WUPI keeps: the card's own, then its personality and scenario when it has them. */
function describe(c: ForeignCard): string {
  const parts = [withoutHtml(c.description).trim()];
  if (c.personality.trim()) parts.push(`Personality: ${withoutHtml(c.personality).trim()}`);
  if (c.scenario.trim()) parts.push(`Scenario: ${withoutHtml(c.scenario).trim()}`);
  return parts.filter(Boolean).join("\n\n");
}

/** A card file: JSON, or a PNG with the card inside (its picture comes along). */
async function readCardFile(file: File): Promise<{ card: ForeignCard; image: string | null }> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  if (file.type === "image/png" || /\.png$/i.test(file.name) || (bytes[0] === 137 && bytes[1] === 80)) {
    const raw = await cardFromPng(bytes);
    return { card: readCard(raw), image: await portrait(file) };
  }
  if (/\.(charx|zip)$/i.test(file.name)) throw new ImportError("CHARX Cards Aren't Supported Yet, Save It as PNG or JSON");
  let raw: unknown;
  try {
    raw = JSON.parse(new TextDecoder("utf-8").decode(bytes));
  } catch {
    throw new ImportError("That File Isn't a PNG or JSON Card");
  }
  if (!isObj(raw)) throw new ImportError("That File Isn't a Character Card");
  try {
    return { card: readCard(raw), image: null };
  } catch (e) {
    // A lorebook dropped here (a card's World Info often comes as its own JSON) is said so.
    if (looksLikeBook(raw)) throw new ImportError("That's a Lorebook, Import It on the Codex Page");
    throw e;
  }
}

/** A lorebook's shape, in any of the apps': entries as a list or a map, or RisuAI's own. */
function looksLikeBook(raw: Json): boolean {
  const data = isObj(raw.data) ? raw.data : raw;
  return Array.isArray(data.entries) || isObj(data.entries) || (str(raw.type) === "risu" && Array.isArray(raw.data));
}

/** What importing cards made: the cards, and the Codex that came inside them. */
export interface CardImport {
  cards: Card[];
  codex: Codex[];
}

/** Character cards as WUPI Characters. A lorebook inside one becomes a Codex attached to it. */
export async function importCards(file: File): Promise<CardImport> {
  const { card: c, image } = await readCardFile(file);
  const card: Card = {
    ...blankCard("character"),
    name: c.name || stem(file.name),
    image,
    description: describe(c),
    introductions: [c.firstMessage, ...c.greetings].map(plainProse).filter(Boolean),
  };
  if (!card.introductions.length) card.introductions = [""];
  const codex: Codex[] = [];
  if (c.book) {
    const book = readBook(c.book, `${card.name}'s Lore`);
    if (book.entries.length) {
      codex.push(book);
      card.codex = [book.id];
    }
  }
  return { cards: [card], codex };
}

/** A character card as one of the user's own Player Cards. A lorebook inside it becomes a Codex
 *  attached to the Player Card. */
export async function importPlayer(file: File): Promise<{ player: PlayerCard; codex: Codex[] }> {
  const { card: c, image } = await readCardFile(file);
  const player: PlayerCard = { ...blankPlayer(), name: c.name || stem(file.name), image, description: describe(c) };
  const codex: Codex[] = [];
  if (c.book) {
    const book = readBook(c.book, `${player.name}'s Lore`);
    if (book.entries.length) {
      codex.push(book);
      player.codex = [book.id];
    }
  }
  return { player, codex };
}

/* Lorebooks */

/** Keywords as WUPI keeps them: plain words, no regex, no duplicates. */
function keywordsOf(...lists: unknown[]): string[] {
  const out: string[] = [];
  for (const l of lists) {
    const items = typeof l === "string" ? l.split(",") : strs(l).flatMap((k) => k.split(","));
    for (const k of items) {
      const t = k.trim();
      // A regex key (/pattern/flags) can't be a plain keyword.
      if (t.length < 2 || /^\/.+\/[a-z]*$/i.test(t)) continue;
      if (!out.some((x) => x.toLowerCase() === t.toLowerCase())) out.push(t);
    }
  }
  return out;
}

/** One entry from any lorebook shape, or null when it's off or empty. */
function readEntry(e: Json): CodexEntry | null {
  if (e.disable === true || e.enabled === false || e.disabled === true) return null;
  const description = withoutHtml(str(e.content) || str(e.text) || str(e.entry)).trim();
  if (!description) return null;
  const name = (str(e.comment) || str(e.name) || str(e.displayName)).trim();
  let keywords = keywordsOf(e.key, e.keys, e.keywords);
  // An entry with no usable keyword (always on, or regex only) goes in under its own name.
  if (!keywords.length && name) keywords = [name];
  if (!keywords.length) return null;
  return { ...blankEntry(), keywords, description };
}

/** A lorebook in any of the shapes the other apps write, as a Codex. */
function readBook(raw: Json, fallbackName: string): Codex {
  const data = isObj(raw.data) ? raw.data : raw;
  let list: unknown[] = [];
  if (Array.isArray(raw.data)) list = raw.data; // RisuAI: { type: "risu", data: [...] }
  else if (Array.isArray(data.entries)) list = data.entries; // character book, NovelAI, Agnai
  else if (isObj(data.entries)) list = Object.values(data.entries); // SillyTavern World Info
  else if (Array.isArray(raw)) list = raw;
  const entries = list.filter(isObj).map(readEntry).filter((e): e is CodexEntry => !!e);
  return { ...blankCodex(), name: (str(data.name) || str(raw.name) || fallbackName).trim(), entries };
}

/** A lorebook file as a Codex. A character card's own lorebook works too. */
export async function importLorebook(file: File): Promise<Codex> {
  let raw: unknown;
  const bytes = new Uint8Array(await file.arrayBuffer());
  if (bytes[0] === 137 && bytes[1] === 80) {
    const card = readCard(await cardFromPng(bytes));
    if (!card.book) throw new ImportError("That Card Has No Lorebook Inside");
    raw = card.book;
  } else {
    try {
      raw = JSON.parse(new TextDecoder("utf-8").decode(bytes));
    } catch {
      throw new ImportError("That File Isn't a Lorebook");
    }
  }
  if (Array.isArray(raw)) raw = { entries: raw };
  if (!isObj(raw)) throw new ImportError("That File Isn't a Lorebook");
  // A whole character card: its lorebook.
  const inner = isObj(raw.data) && isObj(raw.data.character_book) ? raw.data.character_book : isObj(raw.character_book) ? raw.character_book : raw;
  const codex = readBook(inner, stem(file.name));
  if (!codex.entries.length) throw new ImportError("That Lorebook Has No Entries WUPI Can Use");
  return codex;
}

/* Chat logs */

/** A chat from another app: who it's with, who played, and its messages. */
export interface ForeignChat {
  character: string;
  player: string;
  messages: ChatMessage[];
}

function message(role: ChatMessage["role"], versions: string[], current = 0): ChatMessage | null {
  // Empty swipes are dropped, so the one on screen is found again by where it was, not by number.
  const kept = versions.map((v, i) => ({ text: plainProse(v), i })).filter((v) => v.text);
  if (!kept.length) return null;
  const at = kept.findIndex((v) => v.i === current);
  return { id: crypto.randomUUID(), role, versions: kept.map((v) => smartQuotes(v.text)), current: Math.max(0, at) };
}

/** Reads SillyTavern (.jsonl), Agnai, RisuAI and plain role/content chats. */
function readChat(text: string, fileName: string): ForeignChat {
  const out: ForeignChat = { character: "", player: "", messages: [] };
  const push = (m: ChatMessage | null) => m && out.messages.push(m);
  const lines = text.split(/\r?\n/).filter((l) => l.trim());
  let parsed: unknown = null;
  try {
    parsed = JSON.parse(text);
  } catch {
    parsed = null;
  }

  if (parsed === null && lines.length) {
    // SillyTavern: one JSON object per line, the first being the chat's header.
    for (const line of lines) {
      let row: unknown;
      try {
        row = JSON.parse(line);
      } catch {
        throw new ImportError("That Chat File Couldn't Be Read");
      }
      if (!isObj(row)) continue;
      if ("user_name" in row || "character_name" in row) {
        out.player ||= str(row.user_name);
        out.character ||= str(row.character_name);
        continue;
      }
      if (row.is_system === true) continue;
      const mes = str(row.mes);
      const swipes = row.is_user ? [] : strs(row.swipes);
      const versions = swipes.length ? swipes : [mes];
      const current = swipes.length ? (typeof row.swipe_id === "number" ? row.swipe_id : swipes.indexOf(mes)) : 0;
      if (!row.is_user && !out.character) out.character = str(row.name);
      if (row.is_user && !out.player) out.player = str(row.name);
      push(message(row.is_user ? "player" : "narrator", versions, current));
    }
  } else if (isObj(parsed) && str(parsed.type) === "risuChat" && isObj(parsed.data)) {
    // RisuAI: { type: "risuChat", data: { name, message: [{ role: "user" | "char", data }] } }
    for (const m of Array.isArray(parsed.data.message) ? parsed.data.message : []) {
      if (isObj(m)) push(message(str(m.role) === "user" ? "player" : "narrator", [str(m.data)]));
    }
  } else if (isObj(parsed) && Array.isArray(parsed.messages)) {
    // Agnai: { name, greeting, messages: [{ msg, userId | characterId }] }
    out.character = str(parsed.characterName) || str(parsed.name);
    const greeting = str(parsed.greeting);
    if (greeting) push(message("narrator", [greeting]));
    for (const m of parsed.messages) {
      if (!isObj(m)) continue;
      const byUser = !!m.userId || str(m.role) === "user";
      push(message(byUser ? "player" : "narrator", [str(m.msg) || str(m.content) || str(m.text)]));
    }
  } else if (Array.isArray(parsed)) {
    // A plain list: [{ role, content }] or [{ name, is_user, mes }].
    for (const m of parsed) {
      if (!isObj(m) || str(m.role) === "system" || m.is_system === true) continue;
      const byUser = m.is_user === true || str(m.role) === "user";
      push(message(byUser ? "player" : "narrator", [str(m.content) || str(m.mes) || str(m.text)]));
    }
  } else {
    throw new ImportError("That File Isn't a Chat WUPI Can Read");
  }
  if (!out.messages.length) throw new ImportError("That Chat Has No Messages");
  out.character = out.character.trim() || stem(fileName);
  out.player = out.player.trim();
  return out;
}

/** What a chat import made: the story, and the card it needed when none had the name. */
export interface ChatImport {
  chat: Chat;
  newCard: Card | null;
}

/**
 * A chat log as a story. It goes with the card of the same name (a Character first, the newest
 * if several), or a new Character made for it. Played as the Player Card of the same name, or
 * as the user.
 */
export async function importChat(file: File, cards: Card[], players: PlayerCard[]): Promise<ChatImport> {
  const foreign = readChat(await file.text(), file.name);
  const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();
  const matches = cards.filter((c) => same(c.name, foreign.character)).sort((a, b) => Number(b.kind === "character") - Number(a.kind === "character") || b.updatedAt - a.updatedAt);
  const newCard = matches.length ? null : { ...blankCard("character"), name: foreign.character };
  const card = matches[0] ?? newCard!;
  const player = foreign.player ? players.find((p) => same(p.name, foreign.player)) : undefined;
  const messages = foreign.messages;
  // A story that opens on the narrator opens on its introduction, as one started in WUPI does.
  if (messages[0]?.role === "narrator") messages[0] = { ...messages[0], intro: true };
  const now = Date.now();
  const chat: Chat = { id: crypto.randomUUID(), cardId: card.id, playerId: player?.id ?? null, messages, createdAt: now, updatedAt: now };
  return { chat, newCard };
}

/** "Seraphina.card.png" is "Seraphina". */
function stem(fileName: string): string {
  return fileName.replace(/\.[^.]+$/, "").replace(/[._-]+(card|chara|v2|v3|spec)$/i, "").trim() || "Imported";
}
