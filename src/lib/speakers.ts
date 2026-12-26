/**
 * A Group's story is written member by member: each part of a reply opens on a line with only
 * that person's name in square brackets (prompt.rs, NARRATOR_GROUP), and the play screen shows
 * each part under its own portrait and name, as if each of them answered in turn. What comes
 * before the first name is the scene, shown under the group's own card. A reply without names
 * (an introduction written by hand, an older story) is one part, as before.
 */

/** One part of a reply: who leads it (null for the scene before any name) and where its text
 *  runs in the whole reply, so highlights and rewrites keep the reply's own offsets. */
export interface Part {
  name: string | null;
  start: number;
  end: number;
}

/** A line opening on [Name] or [[Name]], bold or not, with an optional colon after it. */
const LABEL = /^[ \t]*(?:\*\*|__)?\[\[?[ \t]*([^[\]\n]{1,48}?)[ \t]*\]\]?(?:\*\*|__)?[ \t]*:?[ \t]*/u;
/** A name as a person has one: starts with a capital, then letters and the odd apostrophe, dot,
 *  dash or space. A label with digits ("[Day 3]") is never a name. */
const NAME_LIKE = /^\p{Lu}[\p{L}\p{M}'’. -]*$/u;
/** Bracketed words that open a line but aren't anyone. */
const NOT_NAMES = new Set(["later", "meanwhile", "earlier", "elsewhere", "scene", "narrator", "narration", "ooc", "note", "end", "the end"]);

const norm = (s: string) =>
  s
    .normalize("NFKD")
    .replace(/\p{M}/gu, "")
    .toLowerCase()
    .replace(/[^\p{L}' -]/gu, "")
    .replace(/\s+/g, " ")
    .trim();
const firstWord = (s: string) => s.split(" ")[0] ?? "";

/** The same person by name: the whole name, or one side's first name being the other's name. */
export function sameName(a: string, b: string): boolean {
  if (a === NARRATION_CUE || b === NARRATION_CUE) return a === b;
  const x = norm(a);
  const y = norm(b);
  if (!x || !y) return false;
  if (x === y) return true;
  return (y.length >= 3 && firstWord(x) === y) || (x.length >= 3 && firstWord(y) === x);
}

/** Who a label names: one of `known` as it's written there, anyone else with a name, or null
 *  when the label isn't a person. The scene labels ("[Narrator]", "[Scene]") are null too. */
function speakerOf(raw: string, known: string[]): string | null | undefined {
  const t = raw.trim().replace(/\s+/g, " ");
  const hit = known.find((k) => sameName(k, t));
  if (hit) return hit;
  const low = t.toLowerCase();
  if (low === "narrator" || low === "scene" || low === "narration") return null;
  if (NOT_NAMES.has(low) || /\d/.test(t) || t.split(" ").length > 4 || !NAME_LIKE.test(t)) return undefined;
  return t;
}

/** Splits a reply at its name lines. `known` are the names the story has (the members, the
 *  group itself), matched loosely so "[Mira]" finds Mira Solis. */
export function speakerParts(text: string, known: string[]): Part[] {
  const parts: Part[] = [];
  const push = (name: string | null, from: number, to: number) => {
    let s = from;
    let e = to;
    while (s < e && /\s/.test(text[s])) s++;
    while (e > s && /\s/.test(text[e - 1])) e--;
    if (s >= e) return;
    // Two parts for the same person in a row read as one.
    const prev = parts[parts.length - 1];
    if (prev && prev.name === name) prev.end = e;
    else parts.push({ name, start: s, end: e });
  };
  let name: string | null = null;
  let start = 0;
  let pos = 0;
  for (;;) {
    const nl = text.indexOf("\n", pos);
    const lineEnd = nl < 0 ? text.length : nl;
    const m = LABEL.exec(text.slice(pos, lineEnd));
    if (m) {
      const who = speakerOf(m[1], known);
      if (who !== undefined) {
        push(name, start, pos);
        name = who;
        start = pos + m[0].length;
      }
    }
    if (nl < 0) break;
    pos = nl + 1;
  }
  push(name, start, text.length);
  return parts;
}


/** The pastels a face without a picture is tinted with, one per name, so the same person keeps
 *  the same color everywhere (the cast portraits, a newcomer's part in a reply). */
const TINTS = ["var(--pastel-pink)", "var(--pastel-sky)", "var(--pastel-lavender)", "var(--pastel-mint)", "var(--pastel-peach)", "var(--pastel-butter)", "var(--pastel-periwinkle)"];

/** The World or Scenario itself in a cue: the first portrait beside the message box on those
 *  stories, sent as this so the narrator writes the world's own part there (compose::SCENE_CUE). */
export const NARRATION_CUE = "[Scene]";

/** The setting owns the scene cue even when play starts from a character. */
export function sceneCard<T extends { kind: string }>(card: T, setting: T | null): T | null {
  const source = card.kind === "character" ? setting : card;
  return source?.kind === "world" || source?.kind === "scenario" ? source : null;
}

export function tintOf(name: string): string {
  // By first name, so "Mira" in a reply and "Mira Solis" on her card match.
  const key = firstWord(norm(name));
  let h = 0;
  for (let i = 0; i < key.length; i++) h = (h * 31 + key.charCodeAt(i)) | 0;
  return TINTS[Math.abs(h) % TINTS.length];
}

/* A reply with no name lines. Some models skip them however they're asked (Qwen 4 in the lab,
   2026-12-18, on turns nobody was cued for), so a story with a cast still shows each person
   under their own face: each paragraph goes to who speaks in it. Paragraphs without speech are
   the scene's. Who speaks is, in order: the one a dialogue tag names right after the first line
   of speech ("Depends," Mira says), else the one named in the sentence leading into it, else the
   first one named in the paragraph, else (for "she says") the speaker of the paragraph before,
   or the one person it named. Only the
   people the story knows count (its characters, and the important people the world says are
   here), and never a name said inside the speech itself. */

const QUOTES = /["\u201C\u201D]/g;

/** Where each known person is named outside the speech in a paragraph, in order. */
function namedIn(p: string, people: string[]): { at: number; name: string }[] {
  // Spans inside quotes, so a name said aloud isn't taken for the speaker.
  const inside: [number, number][] = [];
  let open = -1;
  for (const m of p.matchAll(QUOTES)) {
    const i = m.index ?? 0;
    const ch = m[0];
    if (open < 0 && ch !== "\u201D") open = i;
    else if (open >= 0 && ch !== "\u201C") {
      inside.push([open, i]);
      open = -1;
    }
  }
  if (open >= 0) inside.push([open, p.length]);
  const quoted = (i: number) => inside.some(([a, b]) => i > a && i < b);
  const hits: { at: number; name: string }[] = [];
  for (const person of people) {
    const forms = new Set([person.trim()]);
    const first = person.trim().split(/\s+/)[0] ?? "";
    if (first.length >= 3) forms.add(first);
    for (const f of forms) {
      if (!f) continue;
      const re = new RegExp(`(?<![\\p{L}\\p{M}])${f.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?![\\p{L}\\p{M}])`, "gu");
      for (const m of p.matchAll(re)) {
        const at = m.index ?? 0;
        if (!quoted(at)) hits.push({ at, name: person });
      }
    }
  }
  return hits.sort((a, b) => a.at - b.at);
}

/** Who speaks in a paragraph, or null when nobody the story knows does. `last` is the person
 *  named most recently before it. */
function speakerIn(p: string, people: string[], last: string | null): string | null {
  const q = p.search(/["\u201C]/);
  if (q < 0) return null;
  const hits = namedIn(p, people);
  // A dialogue tag right after the first line of speech: "...," Mira says, or "...," says Mira.
  const close = p.slice(q + 1).search(/["\u201D]/);
  if (close >= 0) {
    const after = q + 1 + close + 1;
    const tag = hits.find((h) => h.at >= after && h.at <= after + 16 && /^[\s,]*(?:\p{L}+\s+)?$/u.test(p.slice(after, h.at)));
    if (tag) return tag.name;
  }
  // The sentence leading into the speech.
  let pre = p.slice(0, q).trimEnd();
  if (/[.!?\u2026]$/.test(pre)) pre = pre.slice(0, -1);
  const from = Math.max(pre.lastIndexOf(". "), pre.lastIndexOf("! "), pre.lastIndexOf("? "), pre.lastIndexOf("\n")) + 1;
  const lead = hits.filter((h) => h.at >= from && h.at < q);
  if (lead.length) return lead[lead.length - 1].name;
  if (hits.length && hits[0].at < q) return hits[0].name;
  return last;
}

/** A reply with no name lines, split by who speaks in each paragraph (see above). */
export function inferParts(text: string, people: string[]): Part[] {
  const parts: Part[] = [];
  let last: string | null = null;
  for (const m of text.matchAll(/[^\n]+(?:\n(?![ \t]*\n)[^\n]*)*/g)) {
    const p = m[0];
    if (!p.trim()) continue;
    const start = m.index ?? 0;
    const end = start + p.length;
    const who = speakerIn(p, people, last);
    const prev = parts[parts.length - 1];
    if (prev && prev.name === who) prev.end = end;
    else parts.push({ name: who, start, end });
    // Who a "she says" in the next paragraph can mean: this one's speaker, or the one person it
    // names (two named, like "the booth where Mira and Kaito sit", could be either: nobody).
    const named = [...new Set(namedIn(p, people).map((h) => h.name))];
    last = who ?? (named.length === 1 ? named[0] : null);
  }
  return parts.length ? parts : [{ name: null, start: 0, end: text.length }];
}

/** A reply's parts: by its name lines when it has any, else by who speaks in each paragraph
 *  among `people` (inferParts). */
export function partsOf(text: string, known: string[], people: string[]): Part[] {
  const labeled = speakerParts(text, known);
  if (labeled.some((p) => p.name !== null) || !people.length) return labeled;
  return inferParts(text, people);
}
