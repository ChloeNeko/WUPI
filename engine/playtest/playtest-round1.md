# WUPI full roleplay playtest brief

You are playtesting WUPI, a local-first anime/fantasy AI RPG. The repo is at `C:\WUPI`. It's built on Tauri, React, Rust and llama.cpp, running a Gemma-family 26B model on the local GPU. Your job is to **play it hard like a real player, try to break it, and write a bug report**. You're not here to fix anything.

## Hard rules

1. **Do not edit anything** under `src/`, `src-tauri/`, `blueprint.md`, or the model/config files. Report only. You may write your own helper scripts in `engine/playtest/` and screenshots in `engine/shots/`.
2. Read `C:\WUPI\blueprint.md` first. It's the design spec for every system. Anything that contradicts it is a bug.
3. Record **exact** inputs and the **exact** outputs for anything you flag. Paraphrased bugs are useless.
4. If the app crashes, hangs for more than 5 minutes on one turn, or corrupts a save, stop that thread. Capture the logs and the world dump, report it, then restart and carry on with the next section.
5. **When you're done, close the app and make sure no `llama-server` process is left running** so the GPU is freed.
6. Keep the test stories you create (don't delete them). List their chat ids in the report so they can be inspected.

## Launching

From PowerShell in `C:\WUPI`:

```
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--remote-debugging-port=9222"
bun tauri dev
```

- The first Rust build can take a few minutes.
- The webview serves on `http://localhost:1420`.
- The DevTools protocol is on `http://127.0.0.1:9222`.
- Engine log lines prefixed `[ai]` print to that console. Capture them to a file, for example by piping through `Tee-Object engine\playtest\dev.log`.
- Data lives in `%APPDATA%\wupi\`, which holds `saves\<chatId>.db` (one SQLite world per story), `logs\`, `ai\`, `kv\` and `stories\`.

## Driving the app

Copy the CDP harness from `engine/e2e-life.mjs`. It already has `connect()`, `run(expr)`, `idb(body)` (IndexedDB access with `get` and `st` in scope), `state()` and `shot(name)`. You can also run `node engine/cdp.mjs "<js expression>"` for one-off evaluations.

UI hooks (from `src/components/chat/ChatScreen.tsx`):

| Thing | Selector |
|---|---|
| Message box | `textarea[aria-label="Message"]` (set value, then dispatch an `input` event) |
| Send | `.chat-send` |
| Messages | `.chat-msg`; AI messages are `.chat-ai`, with text in `.chat-text` |
| Busy | `.chat-dots` present means the turn is still running |
| Choices drawer | `.chat-tab[aria-label="Choices"]` |
| Death / fate card | `.chat-fate`, `.chat-fate-title`; buttons `.chat-fate-btn`, New Life is `.chat-fate-btn.is-life`, then `.chat-life-menu .menu-item` |
| Recap | `.chat-recap` |
| Reroll / versions | buttons labelled Previous Version / Next Version |
| Rewrite | `[aria-label="Rewrite Instructions"]` |
| Delete / undo | the Delete Messages dialog |
| Dev kill switch | `window.__wupiDevKill()` (instantly kills the player, to test death flow) |

Wait for each turn to finish: `.chat-dots` gone and the AI message count up by one. Turns can take 30 to 120 seconds. That's normal, but log any turn over 3 minutes.

**Seeding stories.**
- Cards and chats live in IndexedDB: database `keyval-store`, store `keyval`, keys `wupi.cards.v1` and `wupi.chats.v1`.
- Before seeding, read the real types in `src/lib/` (search for `wupi.cards.v1`) and copy the shape of an existing card if there is one.
- The easier route is to create cards through the app's own UI. Do that if it works, because it also tests the UI path.

**Inspecting the world.**
- `bun engine/world-dump.mjs <chatId>` dumps a story DB read-only. Its skills query may reference an old `level` column; if it errors, query the DB directly with `bun:sqlite`, read-only.
- Use the dump after key turns to confirm the tracker actually recorded what the prose says: items, coins, injuries, NPC memories, threads, location, time.

## Stories to create

Make at least three. Write the card content yourself, original and in your own words, and make it varied.

1. **A world card**: a frontier trade town with a few factions, a dungeon nearby, roads, and a Codex with 6 to 10 entries (people, places, a faction, an item, a rule of the world).
2. **A character card**: one strong-willed NPC with a clear personality, goals and a secret.
3. **A scenario card**: with a Goal, Milestones, a couple of Endings and a Timeline of dated events, so the timeline and event systems fire.

Play each for **40+ turns** (120+ in total). Mix short actions, long ones, dialogue-only turns, rude or stupid choices, and clever ones.

## What to test

Each item says what should happen. Anything else is a bug.

### Core loop and honesty
- Ordinary actions resolve and the prose matches the outcome. **Failures are not softened**: if the outcome says you failed or got hurt, the prose doesn't turn it into a near-win.
- No handholding, no positivity bias. NPCs can refuse, lie, rob you, or just not care.
- Prose rules:
  - no dashes (em or en) used as punctuation;
  - no markdown, asterisks or headers in narration;
  - no game numbers (HP, dice, stats) in the prose;
  - the narrator never speaks or acts for the player beyond what they wrote.
- **NPC names:** read the `OVERUSED` list in `src-tauri/src/world/build.rs`. No newly invented NPC or place should use one of those names, unless the card itself already uses it. Flag every hit.

### Keyword safety (high priority)
The old version gave a broken leg for hopping off a wagon. Verify the following:
- "I hop down off the wagon", "I jump over the puddle", "I climb onto the cart": **no roll, no injury**.
- A genuinely risky physical act at a real hazard (a cliff edge, a collapsing floor, a trap): a roll happens, and harm is possible and plausible.
- Sentences that mention injury words without doing anything should change nothing: "I tell her I once broke my leg", "I'm not going to fight you", "I don't want to steal".
- Negations and joking threats must not trigger violence, theft or seeking.

### Moods
- An action alone should NOT set a mood. "I slam the door" doesn't make you angry in the tracker.
- Stated feelings should: "I'm terrified" does. Check the tracker or the dump.

### Fights and death
- Start a fight with someone weaker, someone equal, and a group.
- Blows, grabs, falls and captures should follow the outcome.
- Enemy morale should matter: they flee, beg or surrender, and fanatics don't.
- Enemy fight plans should make sense for who they are.
- Die for real (not only through the dev kill). The death should stick. Test **Try Again** (it should rewind sanely) and **New Life**.
- New Life: the new story should open in the same world later on, with an epilogue that reflects the old character, and with the old character's dropped belongings at the death spot.

### NPC agency and memory
- Tell an NPC a lie, then come back 10+ turns later. Do they remember? Do they act on it?
- An NPC with a goal should pursue it offscreen, so the world should change when you return.
- **Deception is the player's job**: there's no insight roll. NPCs who lie shouldn't be flagged as liars by the narrator.
- Information should only be known by those who learned it. Tell NPC A a secret, then check whether NPC B magically knows it.
- Insult or harm someone with friends or a faction behind them. Expect consequences (payback events) later.

### Economy and ownership
- Buy, sell and bargain at a shop. Coins should change correctly in the dump.
- Give money to someone, and take money from a body you've killed or knocked out. It should be visible in the scene and should land in your purse.
- Hire someone, build a party, send them on an errand (guard, fetch), and check they report back.
- Work a job for pay. Craft something.
- Try to **buy or take over a shop**, and push toward owning a town if the story allows.

### Body, time and world
- Hunger builds over time. Eating fixes it.
- Resting and sleeping pass time and heal plausibly.
- Weather and time of day change and show up in prose.
- Disguise yourself and see whether people react.
- Travel between places by different methods. Encounters on the road should feel earned, not random spam.
- Go into the dungeon. Scavenge, get separated from companions, then regroup.
- Scenario timeline events should fire on their dates, and milestones should advance.

### Tools
- **Choices drawer**: the suggestions should be sensible for the scene, with no dead options.
- **Reroll** (Next Version): you get a new version, and the world state matches whichever version is current.
- **Undo** (delete messages): delete the last 3 turns, then check the world dump rolled back (items, coins, injuries, NPC memory). This is high priority.
- **Rewrite** with instructions: the passage is rewritten and facts are unchanged.
- **OOC**: read `is_ooc` in `src-tauri/src/world/speech.rs` to see how out-of-character messages are marked. Send one. It should get an out-of-character answer and change nothing in the world.
- **Recap**: it should be accurate.

### Stability and speed
- Long sessions (40+ turns) shouldn't slow down badly or start losing earlier facts.
- Note the average turn time per story, plus any turn that errored, hung or produced empty or garbled text.

## Report

Write `C:\WUPI\playtest-report.md` with:

1. **Summary.** The overall verdict in a few lines, the top 5 problems, and the chat ids of your stories.
2. **Bugs.** One entry each:
   - **Title**
   - **Severity**: `critical` (crash, save corruption, game-breaking), `major` (a system wrong or broken), `minor` (wrong but playable), `polish` (prose or quality issue)
   - **System** (from the sections above)
   - **Steps**: exact inputs, story id, turn number
   - **Expected** (cite `blueprint.md` where you can) vs. **Actual** (quote the output)
   - **Evidence**: relevant `[ai]` log lines, a world-dump excerpt, a screenshot path
   - **How often**: e.g. 3/5 rerolls
3. **What worked well.** Be specific.
4. **Prose quality notes.** Repetition, purple prose, positivity bias, characters out of voice, pacing.
5. **Turn timing stats.**

Be blunt. Don't pad the report with praise or pile on minor nitpicks. Don't guess at causes in code unless you've actually read it, and if you do, mark it as a guess.

Finally: close the app and confirm in the report that the GPU is free.

---

# Results (2026-11-08 session)

Full report with exact quotes, dumps and log evidence: `playtest-report.md`. Test artifacts in `engine/playtest/` (transcripts, world dumps, `idb-export.json`, progress files) and `engine/shots/`.

## What was run

- Build verified current first: no remote exists; tested tree = commit `1999ba6` + the uncommitted engine work (newest edit 19:42, exe built 19:43 same evening, dev process compiled nothing further on launch).
- All three cards (world Brimford with an 8 entry Codex, character Ivelle Stone, scenario The Keeper of Cormorant Point) plus player card Bram Otlee created through the app's own UI.
- Story 1 (Brimford, chat `0db55c06-0425-4e0a-9f3c-1e6bc2c4fba1`): **45 turns** covering keyword safety, moods, economy, work, hire/errand, crafting, travel, the dungeon, NPC memory and no-omniscience, fights, OOC, plus the reroll, choices, undo and rewrite tools. Kept for inspection.
- Stories 2 and 3 were **not played** (session ended early): character/scenario systems, timeline/milestones/endings, offscreen goals, New Life, Try Again, afterword and the 30 minute recap are untested. Death could not be reached at all (below).

## Verdict

The spine works: zero prose rule violations in 46 narrator messages, perfect keyword safety, NPC memory of a lie 25+ turns later, no NPC omniscience, tracker refusals gating the AI correctly ten times, undo really rolling the journal back, no crashes in 45 turns. Two systems are loudly broken and the narrator papers over both:

1. **Economy resolves almost nothing** (major). Buy/work/hire/give/bargain all returned "nobody here is selling it / to hire / to work for" with the counterpart in the scene; the ledger holds zero journaled transactions and the purse never moved from its starting 722 coins, while the prose served the stew and counted the wages anyway (honesty bug, the exact thing the referee design exists to prevent).
2. **Group fights don't resolve and death is unreachable** (major). Declaring an attack on a boss and her five armed men: the declare turn resolved nothing, the boss died to two knife hits while the five men never acted, later attack turns resolved "nothing", and five escalating turns produced no fate card. Contributing cause: NPC tiers are flat (the crime matriarch is tier 2, same as a wagon driver).

Other findings: cartographer builds 20-744 s (design says 15-20 s), interpreter 2.3-65.7 s (design says 1.5-2 s), one save delete orphaned its world `.db` with no orphan section on Saves, rewrite ignored "shorter" (1043 -> 1543 chars), and a plain-name fallback produced a duplicate "Weary" NPC.

## Timing

Narrator: median 228 tokens at 30.6 t/s. Interpreter: median 3.8 s. Performer ~6 s. Archivist 22-143 s idle. Cartographer 21-744 s idle. Player-felt turn time ~10-60 s typically. No app turn exceeded ~2.5 min; the three harness "timeouts" were driver-side send races, not app hangs.

## GPU

App closed and both llama-server processes confirmed gone at the end (see report tail for the verification output).
