import { expect, test } from "bun:test";
import { ToolRunner, type ToolEnv } from "../src/lib/assistant/wupiTools";
import { ASTERISKS, DIALOGUES, STORY_TEXTS } from "../src/lib/app/prefs";
import { blankCodex, type Codex } from "../src/lib/cards/cards";

/** A long Codex is searched. A short one always comes whole. */
async function library(long = true) {
  const book = {
    ...blankCodex(),
    name: "Harbor",
    entries: [
      { id: "a", keywords: ["Quay"], description: "The ferry stops here." },
      { id: "b", keywords: ["Lantern"], description: `The light is green.${long ? " It burns all night.".repeat(700) : ""}` },
    ],
  };
  const env = {
    cards: [], players: [], chats: [], codex: [book], playing: null, prefs: { dialogue: "pink", asterisk: "gray", storyText: "soft", systems: {} } as Record<string, unknown>,
    saveCodex: (x: Codex) => { env.codex = [x]; },
    setPrefs: (p: object) => { env.prefs = { ...env.prefs, ...p }; },
  };
  const runner = new ToolRunner(() => env as unknown as ToolEnv);
  const run = (tool: string, args = {}) => runner.run({ tool, args });
  await run("list_codex");
  return { runner, run: (tool: string, args = {}) => run(tool, { codex: "codex1", ...args }), set: (changes: object[]) => run("change_settings", { changes }), env };
}

test("a search in a long Codex finds entries by keyword or text and names the others", async () => {
  const { run } = await library();
  for (const search of [" QUAY ", "ferry stops"]) {
    expect((await run("read_codex", { search })).result).toMatchObject({
      total_entries: 2,
      entries: [{ entry: "entry1", keywords: ["Quay"], description: "The ferry stops here." }],
      other_entries: [{ entry: "entry2", keywords: ["Lantern"] }],
    });
  }
  expect((await run("read_codex", { search: "desert" })).result).toMatchObject({ entries: [], total_entries: 2 });
});

test("an entry is changed only once it was read, and a first try reads it", async () => {
  const { run, env } = await library();
  const guess = await run("update_codex", { remove_entries: ["entry1"] });
  expect(guess.error).toContain("read_codex first");
  await run("read_codex", { search: "quay" });
  const change = { edit_entries: [{ entry: "entry1", description: "Closed" }, { entry: "entry2", description: "Red" }] };
  const first = await run("update_codex", change);
  expect(first).toMatchObject({ ok: false, undo: [] });
  expect(first.error).toContain("The light is green.");
  expect(first.error).not.toContain("The ferry stops here.");
  expect(env.codex[0].entries[0].description).toBe("The ferry stops here.");
  const second = await run("update_codex", change);
  expect(second.undo).toHaveLength(1);
  expect(env.codex[0].entries.map((e) => e.description)).toEqual(["Closed", "Red"]);
  expect((await run("update_codex", { remove_entries: ["entry2"] })).ok).toBe(true);
  expect(env.codex[0].entries.map((e) => e.id)).toEqual(["a"]);
});

test("a short Codex comes whole even when searched", async () => {
  const { run } = await library(false);
  const whole = (await run("read_codex", { search: "quay" })).result;
  expect(whole).toMatchObject({ entries: [{ entry: "entry1" }, { entry: "entry2" }] });
  expect(whole).not.toHaveProperty("other_entries");
  expect((await run("update_codex", { edit_entries: [{ entry: "entry2", description: "Red" }] })).ok).toBe(true);
});

test("a color that isn't there changes nothing and brings the ones that are", async () => {
  const { set, env } = await library();
  const miss = await set([{ field: "asterisks", value: "blue" }, { field: "dialogue", value: "octarine" }]);
  expect(miss.ok).toBe(false);
  for (const c of DIALOGUES) expect(miss.error).toContain(c.id);
  expect(env.prefs).toMatchObject({ dialogue: "pink", asterisk: "gray" });
  expect((await set([{ field: "dialogue", value: "Lavender" }])).ok).toBe(true);
  expect(env.prefs.dialogue).toBe("lavender");
});

test("an ordinary color that isn't there becomes the closest one, and WUPI is told", async () => {
  const { set, env } = await library();
  const near = await set([{ field: "story_text", value: "purple" }, { field: "dialogue", value: "Purple" }, { field: "asterisks", value: "red" }]);
  expect(near.ok).toBe(true);
  expect(env.prefs).toMatchObject({ storyText: "lilac", dialogue: "lavender", asterisk: "red" });
  expect((near.result as { note: string }).note).toBe("there is no purple for story_text, so it is lilac now, the closest; there is no purple for dialogue, so it is lavender now, the closest");
  for (const field of ["story_text", "dialogue", "asterisks"]) {
    for (const value of ["purple", "violet", "blue", "cyan", "turquoise", "green", "yellow", "orange", "red", "pink", "grey", "gray"]) {
      if (field === "dialogue" && value.startsWith("gr") && value !== "green") continue;
      expect((await set([{ field, value }])).ok).toBe(true);
    }
  }
});

test("the settings guide names every color", async () => {
  const guide = (await Bun.file(new URL("../src-tauri/src/prompts.rs", import.meta.url)).text()).split('"story_text" is ')[1].split('"#')[0];
  for (const c of [...STORY_TEXTS, ...DIALOGUES, ...ASTERISKS]) expect(guide).toContain(c.id);
});
