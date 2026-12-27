const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const ts = require("typescript");
const js = ts.transpileModule(fs.readFileSync("src/lib/whatsNew.ts", "utf8"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;
const api = {};
new Function("exports", js)(api);

const entry = (version, text = "Yay!") => ({ version, hello: "Hi!", items: [{ title: "New", text }] });
const versions = (list) => list.map((n) => n.version);

test("every note is filled in, has no dashes, and the newest comes first", () => {
  for (const n of api.WHATS_NEW) assert.equal(api.newsProblem(n), null, `${n.version} ${api.newsProblem(n)}`);
  for (let i = 1; i < api.WHATS_NEW.length; i++) assert.ok(api.compareVersions(api.WHATS_NEW[i - 1].version, api.WHATS_NEW[i].version) > 0);
});

test("dashes used as punctuation are caught, hyphens inside a word aren't", () => {
  for (const bad of ["Faster \u2014 yay", "Faster \u2013 yay", "Faster -- yay", "Faster - yay"]) assert.match(api.newsProblem(entry("1.0.0", bad)), /dash/);
  assert.equal(api.newsProblem(entry("1.0.0", "A one-click swap")), null);
  assert.match(api.newsProblem(entry("1.0.0", " ")), /empty/);
});

test("an update shows everything since the last version read, up to this one", () => {
  const all = ["0.10.0", "0.9.1", "0.9.0", "0.8.0"].map((v) => entry(v));
  assert.deepEqual(versions(api.newsSince("0.8.0", "0.9.1", all)), ["0.9.1", "0.9.0"]);
  assert.deepEqual(versions(api.newsSince("0.9.1", "0.10.0", all)), ["0.10.0"]);
  assert.deepEqual(versions(api.newsSince("0.10.0", "0.10.0", all)), []);
  // Nothing read yet: only this version's.
  assert.deepEqual(versions(api.newsSince("", "0.9.1", all)), ["0.9.1"]);
  assert.deepEqual(versions(api.newsSince("", "0.9.2", all)), []);
});
