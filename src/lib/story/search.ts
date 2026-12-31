import { useEffect, useState } from "react";
import { messageText, type Chat } from "@/lib/story/chats";

/** Searching the stories: every message as it stands on screen, all of it already in memory. */

/** The letters a plain one stands for as well: "cafe" finds "café". */
let accented: Map<string, string> | null = null;
function forms(letter: string): string {
  if (!accented) {
    accented = new Map();
    for (const [from, to] of [[0xc0, 0x24f], [0x1e00, 0x1eff]]) {
      for (let i = from; i <= to; i++) {
        const c = String.fromCharCode(i);
        const plain = c.normalize("NFD")[0];
        if (c === c.toLowerCase() && plain >= "a" && plain <= "z") accented.set(plain, (accented.get(plain) ?? "") + c);
      }
    }
  }
  return accented.get(letter) ?? "";
}

function pattern(word: string): string {
  return [...word.normalize("NFC").toLowerCase()]
    .map((c) => {
      if ("'‘’".includes(c)) return "['‘’]";
      if ('"“”'.includes(c)) return '["“”]';
      if ("-–—".includes(c)) return "[-–—]";
      const plain = c.normalize("NFD")[0];
      const more = forms(plain);
      return more ? `[${plain}${more}]` : c.replace(/[.*+?^${}()|[\]\\/]/g, "\\$&");
    })
    .join("");
}

/** What's looked for: each word anywhere, in any order, and all of them as they were typed. */
export interface Query {
  words: RegExp[];
  phrase: RegExp;
}

/** Null for a search too short to mean anything. */
export function queryOf(typed: string): Query | null {
  const words = typed.trim().split(/\s+/);
  if (words.join("").length < 2) return null;
  return { words: words.map((w) => new RegExp(pattern(w), "iu")), phrase: new RegExp(words.map(pattern).join("\\s+"), "iu") };
}

/** The messages of a story that have every word, the ones with the words together first, then
 *  newest first. A word its heading has (the card's name, who it's played as) isn't asked of its
 *  messages; when the heading has them all, the story itself is what was looked for: an empty
 *  list. Null when it isn't in there. */
export function searchStory(chat: Chat, heading: string, q: Query): string[] | null {
  const rest = q.words.filter((w) => !w.test(heading));
  if (!rest.length) return [];
  const together: string[] = [];
  const apart: string[] = [];
  for (let i = chat.messages.length - 1; i >= 0; i--) {
    const m = chat.messages[i];
    const text = messageText(m);
    if (rest.every((w) => w.test(text))) (q.phrase.test(text) ? together : apart).push(m.id);
  }
  const hits = together.concat(apart);
  return hits.length ? hits : null;
}

/** The words around a stretch of a message, on one line and cut between words. */
export function lineAt(text: string, at: number, length: number, before = 50, after = 130): string {
  let from = Math.max(0, at - before);
  let to = Math.min(text.length, at + after);
  if (from > 0) from = Math.min(at, text.slice(0, at).indexOf(" ", from) + 1 || at);
  if (to < text.length) to = Math.max(at + length, text.lastIndexOf(" ", to));
  const line = text
    .slice(from, to)
    // A speaker's name line ("[Mira]") reads as "Mira:".
    .replace(/^[ \t]*\[\[?([^[\]\n]{1,48})\]\]?[ \t]*:?\s*/gm, "$1: ")
    .replace(/\*/g, "")
    .replace(/\s+/g, " ")
    .trim();
  return `${from > 0 ? "… " : ""}${line}${to < text.length ? " …" : ""}`;
}

/** The line of a message where the words are, cut into runs: true for the words themselves. */
export function excerpt(text: string, q: Query): [string, boolean][] {
  const phrase = q.phrase.exec(text);
  const first = phrase ?? q.words.map((w) => w.exec(text)).filter((m) => !!m).sort((a, b) => a.index - b.index)[0];
  if (!first) return [[lineAt(text, 0, 0), false]];
  const line = lineAt(text, first.index, first[0].length);
  const find = new RegExp(phrase ? q.phrase.source : q.words.map((w) => w.source).join("|"), "giu");
  const out: [string, boolean][] = [];
  let end = 0;
  for (const m of line.matchAll(find)) {
    if (m.index > end) out.push([line.slice(end, m.index), false]);
    out.push([m[0], true]);
    end = m.index + m[0].length;
  }
  if (end < line.length) out.push([line.slice(end), false]);
  return out;
}

/** A story a search found, with the ids of its messages. */
export interface Found {
  chat: Chat;
  hits: string[];
}

/** Searches the stories as the player types. A large library is read in short stretches, so the
 *  page never stalls on it. `found` is null until the first answer. */
export function useSearch(typed: string, stories: { chat: Chat; heading: string }[]): { query: Query; found: Found[] } | null {
  const [result, setResult] = useState<{ query: Query; found: Found[] } | null>(null);
  useEffect(() => {
    const query = queryOf(typed);
    if (!query) return setResult(null);
    let live = true;
    const start = window.setTimeout(async () => {
      const found: Found[] = [];
      let since = performance.now();
      for (const { chat, heading } of stories) {
        const hits = searchStory(chat, heading, query);
        if (hits) found.push({ chat, hits });
        if (performance.now() - since > 12) {
          await new Promise((r) => window.setTimeout(r));
          if (!live) return;
          since = performance.now();
        }
      }
      setResult({ query, found });
    }, 120);
    return () => {
      live = false;
      window.clearTimeout(start);
    };
  }, [typed, stories]);
  return result;
}
