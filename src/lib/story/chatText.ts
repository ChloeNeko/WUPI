import type { NameHit } from "@/lib/story/names";

/** Text helpers for the play screen: curly quotes and splitting a message into styled runs. */

const OPEN = "“";
const CLOSE = "”";

/** Straight double quotes become curly: opening at the start or after a space or bracket, closing otherwise. */
export function smartQuotes(text: string): string {
  return text.replace(/"/g, (_q, i: number) => (i === 0 || /[\s([]/.test(text[i - 1]) ? OPEN : CLOSE));
}

/**
 * Fills the name placeholders cards made in other apps use: {{char}} or <BOT> is the card,
 * {{user}} or <USER> is whoever plays. Text without them comes back as it was.
 */
export function fillNames(text: string, char: string, user: string): string {
  if (!text.includes("{{") && !text.includes("<")) return text;
  const name = (who: string, found: string) => (who.toLowerCase() === "user" ? user || found : char || found);
  return text.replace(/\{\{\s*(char|user)\s*\}\}/gi, (m, who: string) => name(who, m)).replace(/<(BOT|USER)>/g, (m, who: string) => name(who, m));
}

/**
 * The messages without what the narrator hasn't finished writing into message `id`: a new message
 * goes, a reroll goes back to its last version. Nothing written is ever dropped (the words on
 * screen only join the message once it's done).
 */
export function withoutUnwritten<M extends { id: string; versions: string[]; current: number }>(messages: M[], id: string): M[] {
  const i = messages.findIndex((m) => m.id === id);
  if (i < 0 || messages[i].versions[messages[i].current]?.trim()) return messages;
  const versions = messages[i].versions.filter((_, j) => j !== messages[i].current);
  const next = messages.slice();
  if (versions.length) next[i] = { ...messages[i], versions, current: versions.length - 1 };
  else next.splice(i, 1);
  return next;
}

/** A highlighted range of a message, in character offsets. */
export interface Mark {
  start: number;
  end: number;
  className: string;
}

/** A run of text that shares one look. `offset` is where it starts in the whole message. */
export interface Segment {
  text: string;
  offset: number;
  speech: boolean;
  /** Between asterisks, the asterisks included (Settings > Appearance > Asterisk). */
  act: boolean;
  marks: string;
  /** The person named here, when the player character knows them (lib/story/names.ts). */
  who?: number;
}

/**
 * Which characters of text[from, to) sit between asterisks, the asterisks included. A run of
 * them ("**") counts as one, and they pair up in order; one left without a partner colors nothing.
 */
function asteriskSpans(text: string, from: number, to: number): boolean[] {
  const runs: [number, number][] = [];
  for (let i = from; i < to; i++) {
    if (text[i] !== "*") continue;
    let j = i;
    while (j + 1 < to && text[j + 1] === "*") j++;
    runs.push([i, j + 1]);
    i = j;
  }
  const on = new Array<boolean>(to - from).fill(false);
  for (let r = 0; r + 1 < runs.length; r += 2) {
    for (let i = runs[r][0]; i < runs[r + 1][1]; i++) on[i - from] = true;
  }
  return on;
}

/**
 * Splits a message into paragraphs (blank line separated), and each paragraph into runs:
 * spoken lines in quotes get their own color, and marks (selection, fresh rewrite) are layered on top.
 * `from` and `to` take only that stretch of the text (one speaker's part of a Group's reply),
 * with offsets and marks still counted in the whole text. `names` are the known people in it, in
 * order.
 */
export function toParagraphs(text: string, marks: Mark[] = [], from = 0, to = text.length, names: NameHit[] = []): Segment[][] {
  const chunks: [number, number][] = [];
  const re = /\n\s*\n/g;
  re.lastIndex = from;
  let start = from;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text)) && m.index < to) {
    chunks.push([start, m.index]);
    start = m.index + m[0].length;
  }
  if (start < to) chunks.push([start, to]);

  const out: Segment[][] = [];
  let next = 0;
  for (const [from, to] of chunks) {
    if (!text.slice(from, to).trim()) continue;
    const segs: Segment[] = [];
    const acts = asteriskSpans(text, from, to);
    let cur: Segment | null = null;
    let inQuote = false;
    for (let i = from; i < to; i++) {
      const ch = text[i];
      if (ch === OPEN) inQuote = true;
      const act = acts[i - from];
      let markCls = "";
      for (const mk of marks) if (i >= mk.start && i < mk.end) markCls += ` ${mk.className}`;
      while (next < names.length && names[next].end <= i) next++;
      const who = next < names.length && names[next].start <= i ? names[next].who : undefined;
      if (!cur || cur.speech !== inQuote || cur.act !== act || cur.marks !== markCls || cur.who !== who) {
        cur = { text: "", offset: i, speech: inQuote, act, marks: markCls, who };
        segs.push(cur);
      }
      cur.text += ch;
      if (ch === CLOSE) inQuote = false;
    }
    out.push(segs);
  }
  return out;
}

const WORD = /[A-Za-zÀ-ɏ'’]/;

/** Grows a selection only enough to finish words it cut in half, and trims spaces off the ends. */
export function snapToWords(text: string, start: number, end: number): [number, number] {
  const isW = (c: string | undefined) => !!c && WORD.test(c);
  let a = start;
  let b = end;
  while (a > 0 && isW(text[a - 1]) && isW(text[a])) a--;
  while (b < text.length && isW(text[b]) && isW(text[b - 1])) b++;
  while (a < b && /\s/.test(text[a])) a++;
  while (b > a && /\s/.test(text[b - 1])) b--;
  return [a, b];
}
