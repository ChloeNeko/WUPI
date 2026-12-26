// Run with node --test scripts/story-names.test.cjs.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const ts = require("typescript");
const load = (file) => {
  const js = ts.transpileModule(fs.readFileSync(file, "utf8"), { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } }).outputText;
  const api = {};
  new Function("exports", "require", js)(api, () => ({}));
  return api;
};
const { namesOf, namesIn } = load("src/lib/names.ts");
const { toParagraphs } = load("src/lib/chatText.ts");
const said = (text, names) => namesIn(text, names).map((h) => `${text.slice(h.start, h.end)}:${h.who}`);

test("the longest name wins, and only whole words count", () => {
  const names = namesOf([[1, ["Mira Vale", "Mira"]], [2, ["Seán O'Dell", "Seán", "O'Dell"]]], []);
  assert.deepEqual(said("Mira Vale met Mira’s aunt Miranda. Seán O’Dell and O'Dell, not mira.", names), ["Mira Vale:1", "Mira:1", "Seán O’Dell:2", "O'Dell:2"]);
  assert.equal(namesOf([], ["text"]), null);
  assert.deepEqual(said("Nobody here.", names), []);
});

test("a name that is an everyday word isn't taken for one where a sentence opens", () => {
  const names = namesOf([[1, ["Rose"]], [2, ["Oda"]]], ["The sun rose.", "Oda waits."]);
  assert.deepEqual(said("Rose petals fell. Then Rose laughed. “Rose!” Oda called.\n\nOda left.", names), ["Rose:1", "Oda:2", "Oda:2"]);
  const plain = namesOf([[1, ["Rose"]]], ["Rose laughed."]);
  assert.deepEqual(said("Rose laughed.", plain), ["Rose:1"], "no other use of the word in this story");
});

test("names keep every letter in place, across speech, paragraphs and highlights", () => {
  const text = "“Mira Vale,” Oda said.\n\n*Mira* nods to Oda.";
  const names = namesOf([[1, ["Mira Vale", "Mira"]], [2, ["Oda"]]], []);
  const paragraphs = toParagraphs(text, [{ start: 4, end: 8, className: "hot" }], 0, text.length, namesIn(text, names));
  assert.equal(paragraphs.length, 2);
  for (const s of paragraphs.flat()) assert.equal(text.slice(s.offset, s.offset + s.text.length), s.text);
  assert.equal(paragraphs.map((p) => p.map((s) => s.text).join("")).join("\n\n"), text);
  const of = (who) => paragraphs.map((p) => p.filter((s) => s.who === who).map((s) => s.text).join("")).join("|");
  assert.deepEqual([of(1), of(2)], ["Mira Vale|Mira", "Oda|Oda"]);
  // One speaker's part of a reply, from the middle of the text.
  const part = toParagraphs(text, [], 24, text.length, namesIn(text, names));
  assert.deepEqual(part.flat().filter((s) => s.who).map((s) => s.text), ["Mira", "Oda"]);
});
