/**
 * What's New: a little note after every update (shell/WhatsNew), opened again from the version
 * number in Settings > About. Every release needs its own entry at the top of this list, and
 * scripts/release.ts won't release without one.
 *
 * How they're written: sweet, girly and simple, the way you'd tell a friend. Short everyday words,
 * only what the player will notice, and never a dash between words (release.ts checks that too).
 *
 * Plain data with nothing imported, so the release script can read it as well.
 */
export interface News {
  version: string;
  /** One line under the title. */
  hello: string;
  items: { title: string; text: string }[];
}

export const WHATS_NEW: News[] = [
  {
    version: "0.6.3",
    hello: "I've been practicing, and I'm a much better helper now!",
    items: [
      {
        title: "I Find the Right Page",
        text: "Got a great big Codex? I can search it now, so ask me about one little thing and I'll go find it. I always read an entry before I change it, too!",
      },
      {
        title: "Almost the Same Color",
        text: "If you ask for a color I don't have, I'll pick the closest pretty one and tell you which it is. Purple turns into lavender!",
      },
      {
        title: "Ask Me Why",
        text: "Wondering why Skill Check or a meter isn't doing anything? I know how all the tracking fits together now, so just ask me!",
      },
      {
        title: "Fewer Silly Circles",
        text: "I used to keep fiddling with things after I was already done. Silly me! Now I finish up and come back to you much sooner.",
      },
    ],
  },
  {
    version: "0.6.2",
    hello: "Fix the tiny bits, keep the rest, and say hi to a smarter me!",
    items: [
      {
        title: "Highlight and Try Again",
        text: "Did a line sound a little off? Highlight it in the newest reply and press the pink button, and only that part gets written again!",
      },
      {
        title: "Give It a Nudge",
        text: "Want something else to happen instead? Type a tiny nudge next to the button. Your world keeps up with whatever changed, and the version before is still there if you liked it more.",
      },
      {
        title: "I Know My Way Around",
        text: "I learned all about the newest WUPI! Ask me to start a Quick Play, flip a setting, or change how somebody feels about you, and I'll get it right a lot more often.",
      },
      {
        title: "A Lighter Little Cat",
        text: "I only look up what you're asking about now, so my head stays nice and clear for you.",
      },
    ],
  },
  {
    version: "0.6.1",
    hello: "Quick Play got a super cute makeover!",
    items: [
      {
        title: "Pick Your Themes",
        text: "Quick Play opens with lots of pretty little theme bubbles now! Mix your favorites together, and your whole world grows from them.",
      },
      {
        title: "I, You or They",
        text: "Choose first, second or third person for your Quick Play story. Pick one and at least one theme, and you're ready to go!",
      },
      {
        title: "Straight Into the Story",
        text: "No more waiting for a card to be written first. Say what you want to play, or just send your themes, and your story begins right away.",
      },
      {
        title: "People With Their Own Hearts",
        text: "Your storyteller has fresh new prompts! Nobody owes you anything, so they might say no, get it wrong or stand in your way. Winning them over feels so much sweeter!",
      },
      {
        title: "Your Prompts Stay Yours",
        text: "Did you write your own words on the Prompts page? I didn't touch them, promise!",
      },
    ],
  },
  {
    version: "0.6.0",
    hello: "It's your story, so go be as amazing as you want!",
    items: [
      {
        title: "Say It and It Happens",
        text: "Write that you easily bust down the door and down it goes! Only trying to? Then the dice still get a say, so you can play it easy or play it tricky.",
      },
      {
        title: "Start Super Strong",
        text: "Be a mighty dragon slayer or a rich little princess from the very first page. If your character says so, your story believes it!",
      },
      {
        title: "Two Comfy Prompt Boxes",
        text: "The Prompts page is just Narration and Tracking now, already filled in for you. Make them yours whenever you like! The old prompt profiles went away, so everything stays nice and simple.",
      },
      {
        title: "Fewer Buttons to Fuss Over",
        text: "Perspective and Response Length are gone from Settings. Your card decides how the story is told, and replies get longer or shorter with the moment.",
      },
      {
        title: "No More Surprise Endings",
        text: "A Scenario won't end right at the start anymore just because its ending was already true. Your adventure gets to be an adventure!",
      },
    ],
  },
  {
    version: "0.5.6",
    hello: "There's a brand new High model to play with!",
    items: [
      {
        title: "A New High",
        text: "High is Gemma 4 now! It's only half as big as the old one, so it downloads way faster and leaves lots of room on your PC.",
      },
      {
        title: "Your Old High Is Safe",
        text: "Already had the old one? It moved to Custom and your stories keep going with it. Tap High in Settings whenever you want to try the new one!",
      },
      {
        title: "Tune Your Storyteller",
        text: "Play with the sliders under Advanced as much as you like! They only change how your story is told, so your world always stays nice and tidy.",
      },
      {
        title: "Prompts Are Yours",
        text: "Settings has a new Prompts page! You can write your own words there for how your stories get told.",
      },
    ],
  },
  {
    version: "0.5.5",
    hello: "Your stories listen to you even better now!",
    items: [
      {
        title: "Your Lines Stay Yours",
        text: "The storyteller repeats what you just said and did a lot less now. All the new and exciting bits stay right where they are!",
      },
      {
        title: "Rewrite Listens",
        text: "Highlight some words, tell me not to repeat you, and I'll really leave your part out this time.",
      },
      {
        title: "Rooms You Know",
        text: "Walk back into a place from your story and it's the same cozy spot, not a funny copy of it.",
      },
      {
        title: "Friends Who Keep Up",
        text: "Characters remember more of what they told you, and they don't get stuck in their very first pose anymore. Yay!",
      },
    ],
  },
  {
    version: "0.5.4",
    hello: "A tiny update to make your stories extra comfy!",
    items: [
      {
        title: "Hop Right Back In",
        text: "Leave a story and its picture waits in the bottom left corner. One click and you're back, with your unsent words right where you left them!",
      },
      {
        title: "No More Lost Edits",
        text: "Going back to your story with changes you didn't save? I'll ask you first, so nothing cute gets lost.",
      },
      {
        title: "Imperial or Metric",
        text: "Distances is called Measurement now, and it does height, weight and temperature too. Pick your favorite in General!",
      },
      {
        title: "Updates Wait for You",
        text: "If you like to update by hand, I won't ever start one on my own. Pinky promise!",
      },
    ],
  },
  {
    version: "0.5.3",
    hello: "So many cute little things for you this time!",
    items: [
      {
        title: "Update Alerts",
        text: "If a new WUPI comes out while you have me open, a little bubble pops up next to the paw to tell you! Want some quiet? Click the bell in About and it goes shh.",
      },
      {
        title: "Sweet Little Notes",
        text: "Like this one! You'll get one after every update. Click the version number in About to read it again.",
      },
      {
        title: "Local Is Super Easy Now",
        text: "Just pick Low, High or Custom and you're all set! If the model is already on your PC, it swaps with one click.",
      },
      {
        title: "Your Models Are Safe",
        text: "They got short and simple names, and you don't have to download anything again. Yay!",
      },
      {
        title: "Pretty Colors",
        text: "In Appearance, Story Text, Dialogue and Asterisk now wear the color you pick. Text Size grows and shrinks too!",
      },
      {
        title: "Peek at Your Key",
        text: "Your API key has a tiny eye next to it now, so you can take a look whenever you want.",
      },
      {
        title: "A Cache That Really Clears",
        text: "Oopsie, that button wasn't doing much before. Now it sweeps everything up!",
      },
      {
        title: "A Cuter Kitty",
        text: "The cat next to your message box lost that funny line on its face. So precious!",
      },
    ],
  },
];

const parts = (v: string) => v.split(".").map((n) => Number.parseInt(n, 10) || 0);

/** Below 0 when `a` is the older version, above 0 when it's the newer one. */
export function compareVersions(a: string, b: string): number {
  const [x, y] = [parts(a), parts(b)];
  for (let i = 0; i < 3; i++) if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) - (y[i] ?? 0);
  return 0;
}

/** The entry for exactly this version. */
export const newsFor = (version: string, all: News[] = WHATS_NEW): News | null => all.find((n) => n.version === version) ?? null;

/**
 * What to show on version `now` after `seen` was the last one read, newest first: everything in
 * between. With nothing read yet (updating from before these notes) only the current version's.
 */
export function newsSince(seen: string, now: string, all: News[] = WHATS_NEW): News[] {
  if (!seen) return all.filter((n) => n.version === now);
  return all.filter((n) => compareVersions(n.version, seen) > 0 && compareVersions(n.version, now) <= 0).sort((a, b) => compareVersions(b.version, a.version));
}

/** What's wrong with an entry's words, or null: an empty one, or a dash used as punctuation. */
export function newsProblem(n: News): string | null {
  const words = [n.hello, ...n.items.flatMap((i) => [i.title, i.text])];
  if (!n.items.length || words.some((w) => !w.trim())) return "has an empty line";
  const dash = words.find((w) => /[‒-―]|--|\s-\s/.test(w));
  return dash ? `has a dash in "${dash}"` : null;
}
