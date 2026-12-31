/**
 * Spelling for the text boxes (Settings > General > Autocorrect): which words are misspelled,
 * and the likeliest fixes first. Hunspell's English dictionary (dictionary-en, MIT/BSD) read by
 * nspell, loaded the first time it's needed: about half a MB, parsed once.
 */
import nspell from "nspell";
import { useEffect, useState } from "react";
import affUrl from "@/assets/spell/en.aff?url";
import dicUrl from "@/assets/spell/en.dic?url";
import { log } from "@/lib/app/log";
import { CONTRACTIONS, distance, plain, rankOf, sameCase, WORD } from "@/lib/typing/words";

export interface Speller {
  /** Whether a word is spelled right (or one the player added). */
  ok(word: string): boolean;
  /** Up to `n` fixes, likeliest first. */
  fixes(word: string, n?: number): string[];
  /** Dictionary words starting with these letters, most used first. */
  starting(prefix: string, n: number): string[];
  add(word: string): void;
}

let loading: Promise<Speller | null> | null = null;
let ready: Speller | null = null;

function build(aff: string, dic: string): Speller {
  const sp = nspell(aff, dic);
  const seen = new Map<string, boolean>();
  // Plain lowercase dictionary words, sorted, for finishing a word half typed (lib/typing/predict).
  const list = dic
    .split("\n")
    .slice(1)
    .map((l) => l.split("/")[0].trim())
    .filter((w) => w.length > 1 && /^[a-z']+$/.test(w))
    .sort();

  const ok = (raw: string) => {
    const w = plain(raw);
    let hit = seen.get(w);
    if (hit === undefined) {
      hit = sp.correct(w) || sp.correct(w.toLowerCase());
      if (seen.size > 20000) seen.clear();
      seen.set(w, hit);
    }
    return hit;
  };

  return {
    ok,
    fixes(raw, n = 6) {
      const w = plain(raw);
      const found = sp.suggest(w.toLowerCase() === w ? w : w.toLowerCase());
      // Hunspell's order, nudged: fewest changes first, then the more common word, then one that
      // keeps the first letter (people rarely miss the first letter).
      const ranked = found
        .map((s, i) => ({ s, i, d: distance(w, s), r: rankOf(s), first: s[0]?.toLowerCase() === w[0]?.toLowerCase() ? 0 : 1 }))
        .sort((a, b) => a.d - b.d || a.first - b.first || a.r - b.r || a.i - b.i);
      const out: string[] = [];
      const short = CONTRACTIONS[w.toLowerCase()];
      if (short) out.push(short === "I'm" || short === "I've" ? short : sameCase(raw, short));
      for (const { s } of ranked) {
        const fixed = sameCase(raw, s);
        if (!out.includes(fixed)) out.push(fixed);
        if (out.length >= n) break;
      }
      return out;
    },
    starting(prefix, n) {
      const p = plain(prefix).toLowerCase();
      if (!p) return [];
      // Binary search to the first word with the prefix, then walk while it matches.
      let lo = 0;
      let hi = list.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (list[mid] < p) lo = mid + 1;
        else hi = mid;
      }
      const hits: string[] = [];
      for (let i = lo; i < list.length && list[i].startsWith(p) && hits.length < 4000; i++) hits.push(list[i]);
      return hits
        .filter((w) => w !== p)
        .sort((a, b) => rankOf(a) - rankOf(b) || a.length - b.length)
        .slice(0, n);
    },
    add(word) {
      sp.add(plain(word));
      seen.clear();
    },
  };
}

/** The speller, loading it the first time. Null when the dictionary couldn't be read. */
export function loadSpeller(): Promise<Speller | null> {
  if (ready) return Promise.resolve(ready);
  loading ??= Promise.all([fetch(affUrl).then((r) => r.text()), fetch(dicUrl).then((r) => r.text())])
    .then(([aff, dic]) => {
      const t = performance.now();
      // Windows line endings (git may check the files out that way) would leave a \r on every
      // rule and word.
      const lf = (s: string) => s.replace(/\r\n?/g, "\n");
      ready = build(lf(aff), lf(dic));
      log("info", `[spell] dictionary ready in ${Math.round(performance.now() - t)}ms`);
      return ready;
    })
    .catch((e) => {
      log("warn", `[spell] the dictionary couldn't be loaded: ${e}`);
      loading = null;
      return null;
    });
  return loading;
}

/** The speller once it's loaded, with the player's own words added; null while off or loading. */
export function useSpeller(on: boolean, own: string[]) {
  const [sp, setSp] = useState<Speller | null>(ready);
  useEffect(() => {
    if (!on) return;
    let live = true;
    void loadSpeller().then((s) => {
      if (live) setSp(s);
    });
    return () => {
      live = false;
    };
  }, [on]);
  useEffect(() => {
    if (sp) for (const w of own) sp.add(w);
  }, [sp, own]);
  return on ? sp : null;
}

export interface Misspelt {
  start: number;
  end: number;
  word: string;
}

/**
 * The misspelled words in a text. Left alone: the word being typed at the caret (it isn't done
 * yet), words with capitals inside (names, acronyms, CamelCase), and Capitalized words in the
 * middle of a sentence, since in a story those are nearly always names.
 */
export function misspelt(sp: Speller, text: string, caret: number | null): Misspelt[] {
  const out: Misspelt[] = [];
  for (const m of text.matchAll(WORD)) {
    const word = m[0];
    const start = m.index ?? 0;
    const end = start + word.length;
    if (word.length < 2) continue;
    if (caret !== null && end === caret) continue;
    if (/[A-Z]/.test(word.slice(1))) continue;
    if (/^[A-Z]/.test(word) && !startsSentence(text, start)) continue;
    if (!sp.ok(word)) out.push({ start, end, word });
  }
  return out;
}

function startsSentence(text: string, at: number) {
  for (let i = at - 1; i >= 0; i--) {
    const ch = text[i];
    if (ch === "\n") return true;
    if (/[\s"'\u201C\u2018*(\u2014-]/.test(ch)) continue;
    return /[.!?\n]/.test(ch);
  }
  return true;
}
