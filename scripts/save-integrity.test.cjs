// Run with node --test scripts/save-integrity.test.cjs. No real saves or desktop APIs.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const ts = require("typescript");
const js = ts.transpileModule(fs.readFileSync("src/lib/disk.ts", "utf8"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;

const transpile = (file) => ts.transpileModule(fs.readFileSync(file, "utf8"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
}).outputText;

function load(invoke) {
  const api = {}, document = { body: { inert: false } };
  new Function("exports", "require", "document", js)(api, () => ({ invoke, isTauri: () => true }), document);
  return { ...api, body: document.body };
}

for (const command of ["store_put", "store_delete"]) {
  test(command + " failure blocks exit and retries without a new edit", async () => {
    let calls = 0, errors = 0, exits = 0;
    const d = load(async (cmd) => {
      assert.equal(cmd, command);
      if (++calls === 1) throw Error("disk full");
    });
    const add = command === "store_put", list = [{ id: "one" }];
    d.writer("chats", add ? [] : list, () => errors++)(add ? list : []);
    const quit = async () => { exits++; };
    await assert.rejects(d.withSavedData(quit), /disk full/);
    assert.equal(exits, 0);
    assert.equal(d.body.inert, false);
    await d.withSavedData(quit);
    assert.deepEqual([calls, errors, exits], [2, 1, 1]);
  });
}

test("timeout prevents restore, including during a multi-item batch", async () => {
  const gate = Promise.withResolvers();
  const order = [];
  const d = load(async (_, { item }) => { order.push(item.id); await gate.promise; });
  const save = d.writer("chats", [], assert.fail);
  const unregister = d.beforeFlush(() => save([{ id: "a" }, { id: "b" }]));
  const restore = async () => { order.push("restore"); };
  await assert.rejects(d.withSavedData(restore, () => true, 5), /too long/);
  unregister();
  assert.deepEqual(order, ["a"]);
  gate.resolve();
  await d.withSavedData(restore, () => true);
  save([{ id: "stale" }]);
  await new Promise(setImmediate);
  assert.deepEqual(order, ["a", "b", "restore"]);
});

test("cancelled and failed restores release held edits, concurrent operations cannot start", async () => {
  const seen = [];
  const d = load(async (_, { item }) => seen.push(item.id));
  const save = d.writer("cards", [], assert.fail);
  await d.withSavedData(async () => {
    save([{ id: "a" }]);
    await assert.rejects(d.withSavedData(assert.fail), /in progress/);
    assert.deepEqual(seen, []);
    return null;
  }, Boolean);
  await assert.rejects(d.withSavedData(async () => {
    assert.deepEqual(seen, ["a"]);
    save([{ id: "a" }, { id: "b" }]);
    throw Error("restore failed");
  }), /restore failed/);
  await d.withSavedData(async () => assert.deepEqual(seen, ["a", "b"]));
});

test("only closing WUPI is told to save around a reply still being written", async () => {
  const d = load(async () => {});
  const told = [];
  const unregister = d.beforeFlush((closing) => {
    told.push(closing);
    if (!closing) throw Error("Finish the reply");
  });
  let backups = 0, exits = 0;
  await assert.rejects(d.withSavedData(async () => { backups++; }), /Finish the reply/);
  assert.equal(d.body.inert, false);
  await d.withSavedData(async () => { exits++; }, () => true, 5000, true);
  unregister();
  assert.deepEqual([told, backups, exits], [[false, true], 0, 1]);
});

test("an unwritten reply is left out of a save, and nothing written ever is", () => {
  const api = {};
  new Function("exports", "require", transpile("src/lib/chatText.ts"))(api, () => ({}));
  const player = { id: "p", versions: [""], current: 0 };
  const fresh = { id: "n", versions: [""], current: 0 };
  const reroll = { id: "n", versions: ["One.", "Two.", ""], current: 2 };
  assert.deepEqual(api.withoutUnwritten([player, fresh], "n"), [player]);
  assert.deepEqual(api.withoutUnwritten([player, reroll], "n"), [player, { id: "n", versions: ["One.", "Two."], current: 1 }]);
  assert.deepEqual(reroll.versions, ["One.", "Two.", ""], "the story on screen is untouched");
  const written = [player, { id: "n", versions: ["One.", "Two."], current: 0 }];
  assert.equal(api.withoutUnwritten(written, "n"), written);
  assert.equal(api.withoutUnwritten(written, "not started yet"), written);
});

test("closing always goes through or asks the player, and can be tried again", async () => {
  const calls = [];
  let save = async () => { throw Error("disk full"); };
  const api = {};
  const invoke = async (cmd, args) => { calls.push(args ? [cmd, args] : cmd); };
  const withSavedData = async (run) => { await save(); return run(); };
  new Function("exports", "require", transpile("src/lib/system.ts"))(api, (id) =>
    id.includes("disk") ? { withSavedData, reason: (e) => e.message } : { invoke, isTauri: () => true });
  await api.closeAsked();
  await api.restart();
  assert.deepEqual(calls.splice(0), [
    "app_close_heard", ["app_close_ask", { why: "disk full", restart: false }],
    ["app_close_ask", { why: "disk full", restart: true }],
  ]);
  const gate = Promise.withResolvers();
  save = () => gate.promise;
  const going = api.closeAsked();
  await new Promise(setImmediate);
  // Stuck on the first one: the second isn't answered, so WUPI itself asks the player.
  await api.closeAsked();
  assert.deepEqual(calls.splice(0), ["app_close_heard"]);
  gate.resolve();
  await going;
  assert.deepEqual(calls, ["app_quit"]);
});
