/**
 * Everyday English words, most used first. Spelling fixes (lib/typing/spell) and word chips
 * (lib/typing/predict) rank by it, so "the" beats "thee" and "you" beats "yon".
 * Weighted toward how people write roleplay: first and second person, actions, speech.
 */
export const COMMON = `the I to and a you of it my is in that me what for on this your with
be not do just have so but can was at he she they we know like all are if get no out up
go about her him his them there here how one now see look back want some would will
right think say said yes yeah okay oh well let's don't i'm it's that's you're can't
won't didn't i'll i've what's let's from then when time make take come over really
into could more only good little down very way still say asks tell try maybe need feel
something thing why who where too even again because before after around through away
off sure hand hands eyes head face voice smile smiles grin nod nods sigh sighs laugh
laughs walk walks turn turns step steps sit sits stand stands lean leans pull pulls push
open close hold holds grab grabs give gives put puts keep keeps reach reaches move moves
glance glances watch watches stare stares whisper whispers shout ask answer reply
quietly slowly softly gently quickly suddenly carefully finally actually probably
already always never ever just enough much many most other another each every any
first last next new old long great big small own same few better best sorry please
thanks thank love hate help stop wait run fight find found leave left went got made
came saw took told heard felt thought knew looked turned walked asked smiled nodded
door room table chair bed floor wall window light dark night day morning moment
something someone anything anyone nothing everyone everything somewhere
our us their its were has had been being am did does doing going getting
than as by an or which these those such while until though although since
toward towards behind beside between under above across against along near
man woman girl boy friend people world life home place name word words
fine nice cute weird strange quiet happy sad angry tired hungry cold warm
should might must shall may need needs wants know knows thinks says tells`
  .split(/\s+/)
  .filter(Boolean);

/** Word → rank in COMMON (0 is the most used). Unlisted words rank after all of them. */
export const RANK = new Map<string, number>();
COMMON.forEach((w, i) => {
  const k = w.toLowerCase();
  if (!RANK.has(k)) RANK.set(k, i);
});
export const rankOf = (w: string) => RANK.get(w.toLowerCase()) ?? COMMON.length + w.length;

/** Contractions typed without the apostrophe: their fix comes first. ("ill", "id", "were" and
 *  "lets" are words of their own, so they're left alone.) */
export const CONTRACTIONS: Record<string, string> = {
  im: "I'm",
  ive: "I've",
  dont: "don't",
  doesnt: "doesn't",
  didnt: "didn't",
  cant: "can't",
  wont: "won't",
  isnt: "isn't",
  arent: "aren't",
  wasnt: "wasn't",
  werent: "weren't",
  havent: "haven't",
  hasnt: "hasn't",
  couldnt: "couldn't",
  shouldnt: "shouldn't",
  wouldnt: "wouldn't",
  youre: "you're",
  youve: "you've",
  youll: "you'll",
  theyre: "they're",
  thats: "that's",
  whats: "what's",
  theres: "there's",
  hes: "he's",
  shes: "she's",
};

/** How a message usually starts, for the chips on an empty box or after a full stop. */
export const OPENERS = ["I", "You", "The", "What", "Okay", "Yeah", "Oh", "We", "My", "She", "He", "It", "Can", "Let's"];

/** The pieces of a sentence that count as words: letters, with apostrophes inside. */
export const WORD = /[A-Za-z\u00C0-\u024F]+(?:['\u2019][A-Za-z\u00C0-\u024F]+)*/g;

/** Curly apostrophes read as straight ones. */
export const plain = (w: string) => w.replace(/\u2019/g, "'");

/** The fix written the way the word was: Capitalized stays capitalized, SHOUTED stays shouted. */
export function sameCase(like: string, word: string) {
  if (like.length > 1 && like === like.toUpperCase()) return word.toUpperCase();
  if (like[0] && like[0] === like[0].toUpperCase() && like[0] !== like[0].toLowerCase()) return word[0].toUpperCase() + word.slice(1);
  return word;
}

/** Steps between two words (letters added, dropped, changed, or two swapped). */
export function distance(a: string, b: string) {
  a = a.toLowerCase();
  b = b.toLowerCase();
  const d: number[][] = Array.from({ length: a.length + 1 }, (_, i) => [i, ...Array<number>(b.length).fill(0)]);
  for (let j = 1; j <= b.length; j++) d[0][j] = j;
  for (let i = 1; i <= a.length; i++) {
    for (let j = 1; j <= b.length; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      d[i][j] = Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + cost);
      if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) d[i][j] = Math.min(d[i][j], d[i - 2][j - 2] + 1);
    }
  }
  return d[a.length][b.length];
}
