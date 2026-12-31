/**
 * Phrase prediction (Settings > General > Phrase Prediction): five word chips above the message
 * box, like a phone keyboard. It learns from the story being played, the player's own messages
 * counting most, so names and the way they write come up first. All on this PC, instantly: no
 * model is asked.
 */
import type { Speller } from "@/lib/typing/spell";
import { COMMON, CONTRACTIONS, OPENERS, plain, rankOf, sameCase, WORD } from "@/lib/typing/words";

export interface Model {
  uni: Map<string, number>;
  bi: Map<string, Map<string, number>>;
  tri: Map<string, Map<string, number>>;
  /** How a word is usually written (names keep their capital). */
  shape: Map<string, string>;
}

const bump = (m: Map<string, Map<string, number>>, key: string, w: string, by: number) => {
  let next = m.get(key);
  if (!next) m.set(key, (next = new Map()));
  next.set(w, (next.get(w) ?? 0) + by);
};

/** Learns from texts: [text, weight] pairs. */
export function learn(texts: [string, number][]): Model {
  const model: Model = { uni: new Map(), bi: new Map(), tri: new Map(), shape: new Map() };
  for (const [text, weight] of texts) {
    // Sentences apart, so the last word of one doesn't predict the first of the next.
    for (const sentence of text.split(/[.!?\n]+/)) {
      const words = [...sentence.matchAll(WORD)].map((m) => plain(m[0]));
      words.forEach((w, i) => {
        const k = w.toLowerCase();
        model.uni.set(k, (model.uni.get(k) ?? 0) + weight);
        // A capital only counts mid-sentence: "You" opening a line is still "you".
        if (i > 0 && w !== k && w !== "I") model.shape.set(k, w);
        if (i >= 1) bump(model.bi, words[i - 1].toLowerCase(), k, weight);
        if (i >= 2) bump(model.tri, `${words[i - 2].toLowerCase()} ${words[i - 1].toLowerCase()}`, k, weight);
      });
    }
  }
  return model;
}

export interface Prediction {
  /** Letters before the caret that the chip replaces (the word half typed). */
  replace: number;
  words: string[];
}

const top = (m: Map<string, number> | undefined) =>
  m ? [...m.entries()].sort((a, b) => b[1] - a[1] || rankOf(a[0]) - rankOf(b[0])).map(([w]) => w) : [];

/** Five words for what comes next, given the text before the caret. */
export function predict(model: Model, sp: Speller | null, before: string, n = 5): Prediction {
  const tail = before.match(/[A-Za-z\u00C0-\u024F'\u2019]+$/)?.[0] ?? "";
  const head = before.slice(0, before.length - tail.length);
  const prior = [...(head.split(/[.!?\n]/).pop() ?? "").matchAll(WORD)].map((m) => plain(m[0]).toLowerCase());
  const p1 = prior.at(-1);
  const p2 = prior.length >= 2 ? `${prior.at(-2)} ${p1}` : undefined;
  const opening = prior.length === 0;

  const out: string[] = [];
  const add = (w: string | undefined) => {
    if (!w || out.length >= n) return;
    // "I I", "the the": never the word just written.
    if (!tail && w.toLowerCase() === p1) return;
    let word = model.shape.get(w.toLowerCase()) ?? (w === "i" ? "I" : w);
    if (/^i'/.test(word)) word = "I" + word.slice(1);
    if (opening) word = word[0].toUpperCase() + word.slice(1);
    if (tail) word = sameCase(tail, word);
    if (!out.some((o) => o.toLowerCase() === word.toLowerCase())) out.push(word);
  };

  if (tail) {
    const t = plain(tail).toLowerCase();
    const fits = (w: string) => w.startsWith(t) && w !== t;
    // Half a word: a fix first when it's misspelled and nothing could finish it, then the words
    // that finish it, likeliest in this spot first.
    const ctx = [...top(p2 ? model.tri.get(p2) : undefined), ...top(p1 ? model.bi.get(p1) : undefined)].filter(fits);
    const known = top(model.uni).filter(fits);
    const common = COMMON.map((w) => w.toLowerCase()).filter(fits);
    const dict = sp?.starting(t, n * 2) ?? [];
    const misspelt = sp && t.length > 2 && !sp.ok(tail) && ![...ctx, ...known, ...common, ...dict].length;
    add(CONTRACTIONS[t]);
    if (misspelt) sp.fixes(tail, 2).forEach((f) => add(f.toLowerCase()));
    [...ctx, ...known.slice(0, 40).sort((a, b) => (model.uni.get(b) ?? 0) - (model.uni.get(a) ?? 0)), ...common, ...dict].forEach(add);
    return { replace: tail.length, words: out };
  }

  if (p2) top(model.tri.get(p2)).forEach(add);
  if (p1) top(model.bi.get(p1)).forEach(add);
  if (opening) OPENERS.forEach(add);
  COMMON.forEach(add);
  return { replace: 0, words: out };
}
