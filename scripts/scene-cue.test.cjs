const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const ts = require("typescript");
const js = ts.transpileModule(fs.readFileSync("src/lib/speakers.ts", "utf8"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;
const api = {};
new Function("exports", js)(api);

test("a scene belongs to the main or attached setting, including solo play", () => {
  for (const kind of ["world", "scenario"]) {
    const setting = { kind, name: "Harbor" };
    assert.equal(api.sceneCard(setting, null), setting);
    for (const cast of ["solo", "group"]) {
      const card = { kind: "character", cast };
      assert.equal(api.sceneCard(card, setting), setting);
      assert.equal(api.sceneCard(card, null), null);
      assert.equal(api.sceneCard(card, card), null);
    }
  }
});

test("the scene cue stays separate from a person named Scene", () => {
  assert.ok(api.sameName(api.NARRATION_CUE, "[Scene]"));
  assert.ok(!api.sameName("Scene", api.NARRATION_CUE));
  assert.ok(api.sameName("Mira", "Mira Solis"));
});

test("the scene stays first and selected in the portrait stack with or without other speakers", () => {
  const { createElement } = require("react");
  const { renderToStaticMarkup } = require("react-dom/server");
  const row = {};
  const source = ts.transpileModule(fs.readFileSync("src/components/chat/CastRow.tsx", "utf8"), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
  }).outputText;
  new Function("exports", "require", source)(row, (name) =>
    name === "@/lib/speakers" ? api : name === "@/lib/utils" ? { cn: require("clsx").clsx } : require(name)
  );
  const scene = { name: api.NARRATION_CUE, narrator: { label: "Harbor", icon: () => null, color: "blue" } };
  for (const people of [[scene], [scene, { name: "Mira" }]]) {
    const html = renderToStaticMarkup(createElement(row.CastRow, { people, picked: [api.NARRATION_CUE], disabled: false }));
    const first = html.match(/<button[^>]*>/)[0];
    assert.match(first, /aria-label="Scene reply from Harbor"/);
    assert.match(first, /aria-pressed="true"/);
    assert.doesNotMatch(first, /disabled/);
  }
});

test("pasted openings and blank scene cues reach the storyteller without modifying saved text", () => {
  const compile = (name, extra = "") => ts.transpileModule(fs.readFileSync("src/lib/" + name + ".ts", "utf8").replaceAll("import.meta.env.DEV", "false") + extra, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText;
  const text = {}, narrator = {};
  new Function("exports", compile("chatText"))(text);
  new Function("exports", "require", compile("narrator", "\nexport { story };"))(
    narrator, (name) => name === "@/lib/chatText" ? text : { soundMeters: () => [] }
  );
  const history = [
    { role: "player", text: "{{User}} meets {{char}}." },
    { role: "narrator", text: "A literal {{user}}." },
    { role: "player", text: "", cue: [api.NARRATION_CUE] },
  ];
  const out = narrator.story({
    card: { kind: "character", name: "Mira", description: "" },
    setting: { kind: "scenario", name: "At sea", description: "" },
    player: { name: "Kai", description: "" }, members: [], codex: [], history,
  });
  assert.equal(out.history[0].text, "Kai meets Mira.");
  assert.equal(history[0].text, "{{User}} meets {{char}}.");
  assert.equal(out.history[1].text, history[1].text);
  assert.deepEqual(out.history[2].cue, ["[Scene]"]);
  assert.equal(out.setting.name, "At sea");
});
