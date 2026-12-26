/** The names in a story that belong to someone the player character knows, for the play screen to
 *  make them clickable. Who they are and what each can be called is the engine's (World::called). */

/** Someone known: their id, their whole name, and any word of it that means only them. */
export type Called = [id: number, forms: string[]];

export interface Names {
  find: RegExp;
  ids: Map<string, number>;
  /** Names that are everyday words too ("Rose", "Will"): opening a sentence, they may be either. */
  words: Set<string>;
}

export interface NameHit {
  start: number;
  end: number;
  who: number;
}

/** Names are written with either apostrophe. */
const plain = (s: string) => s.replace(/’/g, "'");
const anyOf = (names: string[]) =>
  new RegExp(`(?<![\\p{L}\\p{M}\\p{N}])(?:${names.map((n) => plain(n).replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(/'/g, "['’]")).join("|")})(?![\\p{L}\\p{M}\\p{N}])`, "gu");

/** `texts` is the story: a name it also uses in lower case is one of its everyday words. */
export function namesOf(called: Called[], texts: string[]): Names | null {
  const ids = new Map<string, number>();
  for (const [id, forms] of called) for (const f of forms) if (f.trim()) ids.set(plain(f.trim()), id);
  if (!ids.size) return null;
  // The longest first: "Mira Vale" before "Mira".
  const all = [...ids.keys()].sort((a, b) => b.length - a.length);
  const low = all.filter((n) => !n.includes(" ")).map((n) => n.toLowerCase());
  const words = new Set<string>();
  if (low.length) {
    const re = anyOf(low);
    for (const t of texts) for (const m of t.matchAll(re)) words.add(plain(m[0]));
  }
  return { find: anyOf(all), ids, words };
}

/** Where a text names someone known. */
export function namesIn(text: string, names: Names): NameHit[] {
  const hits: NameHit[] = [];
  for (const m of text.matchAll(names.find)) {
    const name = plain(m[0]);
    if (names.words.has(name.toLowerCase()) && /(?:^|[.!?…:“"‘*\n])\s*$/.test(text.slice(Math.max(0, m.index - 4), m.index))) continue;
    hits.push({ start: m.index, end: m.index + m[0].length, who: names.ids.get(name)! });
  }
  return hits;
}
