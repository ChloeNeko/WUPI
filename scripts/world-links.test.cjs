// Run with node --test scripts/world-links.test.cjs. Characters in Worlds and Scenarios: the link
// between their cards, the stories set there, and WUPI's tools for it. No real library or saves.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const ts = require("typescript");

/** Loads a source file with its "@/lib" imports, and stand-ins for everything else. */
const loaded = {};
function load(name) {
  if (loaded[name]) return loaded[name];
  const file = [`src/lib/${name}.ts`, `src/lib/${name}.tsx`].find((f) => fs.existsSync(f));
  const js = ts.transpileModule(fs.readFileSync(file, "utf8"), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  const api = (loaded[name] = {});
  const stub = new Proxy({}, { get: (_, k) => (k === "createContext" ? () => ({}) : () => undefined) });
  new Function("exports", "require", js.replaceAll("import.meta.env", "({})"))(api, (id) => (id.startsWith("@/lib/") ? load(id.slice(6)) : stub));
  return api;
}

const { membersOf, castOf, settingOf, settingsOf, withSetting, withCard, storyLore } = load("cards");
const { newChat, storiesToBring, broughtInto } = load("chats");

const card = (id, kind, more = {}) => ({ id, kind, name: id, description: "", introductions: [], codex: [], members: [], image: null, createdAt: 0, updatedAt: 0, ...more });
const ids = (l) => l.map((c) => c.id);
const by = (l, id) => l.find((c) => c.id === id);
const library = () => [
  card("mira", "character"),
  card("finn", "character"),
  card("duo", "character", { cast: "group", members: ["mira", "finn"] }),
  card("vale", "world", { members: ["mira"] }),
  card("siege", "scenario"),
];

test("a character is in one World or Scenario, read the same from either card", () => {
  let cards = library();
  assert.equal(settingOf(by(cards, "mira"), cards).id, "vale");
  assert.equal(settingOf(by(cards, "finn"), cards), null);
  // From the character's card.
  cards = withSetting(cards, "mira", "siege");
  assert.deepEqual(by(cards, "vale").members, []);
  assert.deepEqual(by(cards, "siege").members, ["mira"]);
  // From the World's card.
  cards = withCard(cards, { ...by(cards, "vale"), members: ["finn", "mira"] });
  assert.deepEqual(by(cards, "siege").members, []);
  assert.equal(settingOf(by(cards, "mira"), cards).id, "vale");
  // Out of every one, and a Group's own members never change with any of it.
  cards = withSetting(cards, "mira", null);
  assert.equal(settingOf(by(cards, "mira"), cards), null);
  assert.deepEqual(by(cards, "duo").members, ["mira", "finn"]);
});

test("cards that already had a character in several Worlds stay as they are until one is picked", () => {
  let cards = library();
  cards = cards.map((c) => (c.id === "siege" ? { ...c, members: ["mira"] } : c));
  assert.deepEqual(ids(settingsOf(by(cards, "mira"), cards)), ["vale", "siege"]);
  assert.equal(settingOf(by(cards, "mira"), cards), null, "no guess at which");
  cards = withCard(cards, { ...by(cards, "vale"), name: "Vale", members: ["mira", "finn"] });
  assert.deepEqual(by(cards, "siege").members, ["mira"], "an unrelated edit takes no one out");
  cards = withSetting(cards, "mira", "siege");
  assert.deepEqual(by(cards, "vale").members, ["finn"]);
});

test("a Quick Play card's own world is never one to be put in", () => {
  const cards = [card("mira", "character"), card("q", "world", { quick: true, members: ["mira"] })];
  assert.deepEqual(settingsOf(cards[0], cards), []);
  assert.deepEqual(withSetting(cards, "mira", null), cards);
});

test("a Group in a World comes with its members, each once, and only people have a face", () => {
  const cards = library().map((c) => (c.id === "vale" ? { ...c, members: ["mira", "duo", "gone"] } : c));
  assert.deepEqual(ids(membersOf(by(cards, "vale"), cards)), ["mira", "duo", "finn"]);
  assert.deepEqual(ids(castOf(by(cards, "vale"), cards)), ["mira", "finn"]);
  assert.deepEqual(ids(membersOf(by(cards, "duo"), cards)), ["mira", "finn"]);
  assert.deepEqual(membersOf(by(cards, "mira"), cards), []);
});

test("the World's Codex never replaces what a character's own says", () => {
  const book = (id, ...entries) => ({ id, name: id, entries: entries.map(([keywords, description], i) => ({ id: `${id}${i}`, keywords, description })) });
  const codex = [
    book("world", [["Ashford", "the capital"], "a grim fortress"], [["river"], "a wide river"], [["ashford "], "gone"]),
    book("hers", [["ashford"], "her sleepy home village"]),
    book("mine", [["ring"], "a ring"]),
  ];
  const lore = storyLore(codex, ["hers"], ["mine"], ["world"]);
  assert.deepEqual(lore.map((e) => [e.keywords, e.description]), [
    [["ashford"], "her sleepy home village"],
    [["ring"], "a ring"],
    [["the capital"], "a grim fortress"],
    [["river"], "a wide river"],
  ]);
  assert.equal(storyLore(codex, ["hers"], ["hers"], ["hers"]).length, 1, "a Codex on several cards is read once");
});

const said = (id, more = {}) => ({ id, cardId: "mira", playerId: null, createdAt: 1, updatedAt: 1, messages: [{ id: "m1", role: "narrator" }, { id: "m2", role: "player" }], ...more });

test("the stories offered are the ones that could go on there, newest first", () => {
  const chats = [
    said("old"),
    said("new", { updatedAt: 9 }),
    said("there", { setting: "vale" }),
    said("elsewhere", { setting: "siege", updatedAt: 5 }),
    said("unplayed", { messages: [{ id: "m1", role: "narrator" }] }),
    said("over", { messages: [{ id: "m2", role: "player" }, { id: "m3", role: "narrator", epilogue: true }] }),
    said("finn's", { cardId: "finn" }),
  ];
  assert.deepEqual(ids(storiesToBring(chats, "mira", "vale")), ["new", "elsewhere", "old"]);
});

test("a story brought along is a new save that keeps everything, and the first is untouched", () => {
  const chat = said("a", { kept: ["x"], playerId: "p" });
  const before = structuredClone(chat);
  const copy = broughtInto(chat, "b", "vale");
  assert.deepEqual(chat, before);
  assert.deepEqual([copy.id, copy.setting, copy.cardId, copy.playerId, copy.kept], ["b", "vale", "mira", "p", ["x"]]);
  assert.deepEqual(copy.messages, chat.messages);
  assert.ok(copy.updatedAt > chat.updatedAt);
  // An ending played on past is remembered, unless the plot it belonged to was left behind.
  const past = said("c", { endingSeen: "Victory" });
  assert.equal(broughtInto(past, "d", "vale", false).endingSeen, "Victory");
  assert.equal(broughtInto(past, "d", "vale", true).endingSeen, undefined);
});

test("a new story remembers the World it began in, and one with none says nothing of it", () => {
  const cards = library();
  assert.equal(newChat(by(cards, "mira"), null, "Ari", by(cards, "vale")).setting, "vale");
  assert.ok(!("setting" in newChat(by(cards, "finn"), null, "Ari", null)));
});

test("WUPI's tools move a character between Worlds, start their story there, and undo it all", async () => {
  const { ToolRunner, undoSteps } = load("wupiTools");
  const env = { cards: library(), players: [], codex: [], chats: [], prefs: { callName: "Ari" }, playing: null, play: () => {}, saveChat: (c) => (env.chats = [c, ...env.chats]) };
  env.saveCard = (c) => (env.cards = withCard(env.cards, c));
  env.deleteCard = (id) => (env.cards = env.cards.filter((c) => c.id !== id));
  const before = structuredClone(env.cards);
  const wupi = new ToolRunner(() => env);
  const refs = wupi.refs();
  assert.equal(refs.characters.length, 3);
  const ref = Object.fromEntries((await wupi.run({ tool: "list_cards" })).result.map((c) => [c.name, c.card]));

  const moved = await wupi.run({ tool: "update_card", args: { card: ref.siege, members: [ref.mira, ref.duo] } });
  assert.ok(moved.ok, moved.error);
  assert.deepEqual(by(env.cards, "siege").members, ["mira", "duo"]);
  assert.deepEqual(by(env.cards, "vale").members, []);
  assert.equal((await wupi.run({ tool: "read_card", args: { card: ref.mira } })).result.in[0].name, "siege");
  await wupi.run({ tool: "play_card", args: { card: ref.mira } });
  assert.equal(env.chats[0].setting, "siege");

  assert.match((await wupi.run({ tool: "update_card", args: { card: ref.siege, members: [ref.vale] } })).error, /isn't a character/);
  const made = await wupi.run({ tool: "create_card", args: { kind: "world", name: "New", members: [ref.mira] } });
  assert.deepEqual(by(env.cards, "siege").members, ["duo"]);
  assert.match((await wupi.run({ tool: "create_card", args: { kind: "character", cast: "group", name: "G", members: [ref.duo] } })).error, /isn't a Solo/);

  assert.deepEqual(await undoSteps([...moved.undo, ...made.undo], env), []);
  assert.deepEqual(env.cards.map((c) => [c.id, c.members]), before.map((c) => [c.id, c.members]));
});

test("a character brought into one story joins its cast there and nowhere else", () => {
  const cards = library();
  const vale = by(cards, "vale");
  assert.deepEqual(ids(castOf(vale, cards, ["finn", "mira", "gone"])), ["mira", "finn"]);
  assert.deepEqual(ids(castOf(vale, cards)), ["mira"]);
  assert.deepEqual(ids(membersOf(by(cards, "mira"), cards, ["finn"])), [], "a story of one stays one");
});

test("a branch picks the story up at the moment it was made", () => {
  const { branchCut, branchedAt } = load("chats");
  const m = (id, role, more = {}) => ({ id, role, versions: [id], current: 0, ...more });
  const messages = [m("intro", "narrator"), m("p1", "player", { nudge: "rain" }), m("n1", "narrator"), m("end", "narrator", { epilogue: true })];
  assert.deepEqual(messages.map((_, i) => branchCut(messages, i)), [1, 1, 3, null]);
  assert.equal(branchCut([m("p1", "player"), m("n1", "narrator")], 0), null, "nothing before it");
  assert.equal(branchCut([m("q", "player", { premise: true }), m("p1", "player")], 1), null, "nor only Quick Play's premise");
  const chat = { id: "a", cardId: "vale", playerId: null, messages, guests: ["finn"], createdAt: 1, updatedAt: 1 };
  const b = branchedAt(chat, "b", 1, "Day 2, 09:00", messages[1]);
  assert.deepEqual([ids(b.messages), b.branch, b.draft, b.nudges, b.guests], [["intro"], { from: "a", time: "Day 2, 09:00" }, "p1", ["rain"], ["finn"]]);
  assert.equal(branchedAt(chat, "b", 1, undefined, messages[1], "I run.").draft, "I run.");
  const after = branchedAt(chat, "b", 3);
  assert.deepEqual([ids(after.messages), after.draft, after.nudges], [["intro", "p1", "n1"], undefined, undefined]);
  assert.equal(chat.messages.length, 4, "the first story is untouched");
});

test("a character fitted to one story reads that way there and nowhere else", () => {
  const { asFitted } = load("cards");
  const cards = library();
  assert.equal(asFitted(cards, undefined), cards);
  const here = asFitted(cards, { finn: "A ferryman." });
  assert.equal(by(castOf(by(here, "vale"), here, ["finn"]), "finn").description, "A ferryman.");
  assert.deepEqual([by(cards, "finn").description, by(here, "mira") === by(cards, "mira")], ["", true]);
});

test("a story as text has the words on screen, the player's moves marked, and nothing from outside it", () => {
  const { storyText } = load("storyText");
  const say = (id, role, text, more = {}) => ({ id, role, versions: ["an older version", text], current: 1, ...more });
  const chat = { id: "a", updatedAt: 0, messages: [
    say("i", "narrator", "Rain.\n\n[Mira]\n“You're late.”"), say("p", "player", "I sit.\n\n“Sorry.”", { nudge: "make it tense" }), say("c", "player", "", { cue: ["Mira"] }),
    say("e", "narrator", "Years pass.", { epilogue: true }), say("q", "player", "Was it Finn?", { afterword: true }),
  ] };
  const text = storyText(chat, { title: "Vale", who: "Wren", setting: "", cast: ["Mira"] });
  assert.match(text, /^Vale\n\nPlayed as Wren · [^·]+\n\n\* \* \*\n\n/);
  assert.equal(text.split("* * *\n\n").slice(1).join("|"), "Rain.\n\nMira\n“You're late.”\n\n> I sit.\n\n> “Sorry.”\n\n|Epilogue\n\nYears pass.\n");
});

test("meters reach the engine whole, in range and with a name", () => {
  const { soundMeters, newMeter, METER_STARTS } = load("meters");
  const [a, ...rest] = soundMeters([{ id: "x", label: "  San<i>ty ", min: 5, max: 5, initial: 900, daily: -2.7, levels: ["low", " ", "a|b"], weighs: "sideways" }, { id: "y", label: " " }, { label: "No id" }]);
  assert.deepEqual(a, { id: "x", label: "San i ty", min: 5, max: 6, initial: 6, daily: -2, enabled: true, rises: "", falls: "", levels: ["low", "a b"], weighs: "" });
  assert.equal(rest.length, 0);
  const named = (label) => soundMeters([{ id: "x", label }])[0]?.label;
  assert.deepEqual(["Crew’s Trust!", "7 Seals (left)", "Mana: blue", "100%"].map(named), ["Crew's Trust", "Seals left", "Mana blue", undefined], "only names the engine takes");
  for (const s of METER_STARTS) {
    const made = newMeter(s);
    assert.deepEqual(soundMeters([made]), [made], `${s.label} is sound as it is`);
  }
  assert.deepEqual(soundMeters(undefined), []);
});
