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

