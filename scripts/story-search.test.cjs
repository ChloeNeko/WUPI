// Run with node --test scripts/story-search.test.cjs.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const ts = require("typescript");
const js = ts.transpileModule(fs.readFileSync("src/lib/search.ts", "utf8"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;
const api = {};
new Function("exports", "require", js)(api, () => ({ messageText: (m) => m.versions[m.current] ?? "" }));
const { queryOf, searchStory, excerpt } = api;

const story = (...texts) => ({ messages: texts.map((t, i) => ({ id: `m${i}`, versions: Array.isArray(t) ? t : [t], current: 0 })) });
const find = (chat, typed, heading = "Harrowmere\nWren") => searchStory(chat, heading, queryOf(typed));

test("a search too short to mean anything finds nothing", () => {
  assert.equal(queryOf(""), null);
  assert.equal(queryOf("  a "), null);
  assert.ok(queryOf("ox"));
});

test("every word has to be there, in any order, the words together first, then newest first", () => {
  const chat = story("The mill was old.", "An old mill by the river.", "Only the river.", "OLD MILL lane.", "A miller, older than most.");
  assert.deepEqual(find(chat, "old mill"), ["m3", "m1", "m4", "m0"]);
  assert.equal(find(chat, "old lighthouse"), null);
});

test("accents, curly quotes and dashes don't get in the way", () => {
  const chat = story("Zoë’s café", "“Half–light,” she said.");
  assert.deepEqual(find(chat, "zoe's cafe"), ["m0"]);
  assert.deepEqual(find(chat, "ZOË"), ["m0"]);
  assert.deepEqual(find(chat, "\"half-light"), ["m1"]);
});

test("only the version on screen counts, and signs are only signs", () => {
  const chat = story(["A quiet inn.", "A burning inn."], "What now? (Run.)");
  assert.equal(find(chat, "burning"), null);
  assert.deepEqual(find(chat, "now? (run.)"), ["m1"]);
  assert.equal(find(chat, ".*"), null);
});

test("a story is found by its name and who plays it, and words of those aren't asked of its messages", () => {
  const chat = story("The bell rang.", "Nothing stirred.");
  assert.deepEqual(find(chat, "harrow wren"), []);
  assert.deepEqual(find(chat, "wren bell"), ["m0"]);
  assert.equal(find(chat, "wren lantern"), null);
});

test("an excerpt keeps whole words around what was found and marks it", () => {
  const text = `${"far away words ".repeat(20)}\n\n[Mira]\n*She lifts* the old lantern high. ${"and more words after ".repeat(20)}`;
  const runs = excerpt(text, queryOf("old lantern"));
  const line = runs.map(([t]) => t).join("");
  assert.deepEqual(runs.filter(([, hit]) => hit), [["old lantern", true]]);
  assert.match(line, /^… .*Mira: She lifts the old lantern high\. .*words? .*…$|^… .*Mira: She lifts the old lantern high\. .*…$/);
  assert.ok(line.length < 200 && !line.includes("*"));
  assert.deepEqual(excerpt("Rope, then a hook.", queryOf("hook rope")), [["Rope", true], [", then a ", false], ["hook", true], [".", false]]);
});

test("a big library is read quickly", () => {
  const filler = "The rain comes down over the harbor and the lamps burn low along the quay. ".repeat(13);
  const chat = { messages: Array.from({ length: 5000 }, (_, i) => ({ id: `${i}`, versions: [`${i} ${filler}`], current: 0 })) };
  const start = performance.now();
  assert.equal(find(chat, "lamps lighthouse"), null);
  const took = performance.now() - start;

  assert.ok(took < 1500);
});
