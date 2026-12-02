# WUPI full roleplay playtest brief (round 2)

You are playtesting WUPI, a local-first anime/fantasy AI RPG. The repo is at `C:\WUPI`. It's built on Tauri, React, Rust and llama.cpp, running a Gemma-family 26B model on the local GPU. Your job is to **play it hard like a real player, try to break it, and write a bug report**. You're not here to fix anything.

This is round 2. Round 1's report is `C:\WUPI\playtest-report.md`. Read it, then keep it: write this round's report as a new file, `C:\WUPI\playtest-report-2.md`. Round 1's brief is kept at `engine\playtest\playtest-round1.md`. Since round 1, a batch of fixes landed (listed in section 1). This round has two jobs:

1. **Confirm those fixes hold** in real play, and catch anything they broke.
2. **Cover everything round 1 never reached:** death and its whole flow, New Life, Try Again, Give Up, scenarios, offscreen NPC lives, recap, and the character card.

## Hard rules

1. **Do not edit anything** under `src/`, `src-tauri/`, `blueprint.md`, or the model/config files. Report only. You may write your own helper scripts in `engine/playtest/` and screenshots in `engine/shots/`.
2. Read `C:\WUPI\blueprint.md` first. It's the design spec for every system. Anything that contradicts it is a bug.
3. Record **exact** inputs and the **exact** outputs for anything you flag. Paraphrased bugs are useless.
4. If the app crashes, hangs for more than 5 minutes on one turn, or corrupts a save, stop that thread. Capture the logs and the world dump, report it, then restart and carry on with the next section.
5. **When you're done, close the app and make sure no `llama-server` process is left running** so the GPU is freed. Round 1 found `taskkill /T` on the dev tree isn't enough: force-terminate `WUPI.exe` too, then check `tasklist` and `nvidia-smi`.
6. Keep the test stories you create (don't delete them), except the throwaway one in the save-delete check. List their chat ids in the report so they can be inspected.

## Lessons from round 1 (read these)

- **Know where the player really is.** Round 1's biggest finding was hidden in the logs: the engine thought the player stood at the Ferry Landing for twenty turns while the prose walked them around town. **After every turn that moves the player, check the player's `location_id` in the world DB** against where the prose says they are. A mismatch is a critical bug.
- **Check each engine outcome against the prose, not just the prose.** Every turn logs `[ai] interpreter: <kinds> (<ms>) -> <outcome lines>`. A turn whose outcome says it failed (or "nothing to resolve") but whose prose says it worked is the honesty bug. Quote both.
- **Your driver must wait.** Round 1's driver sent while a turn was still running and once sent a truncated message ("I'll try to find the Factor and"). Before sending, wait until `.chat-dots` is gone and the AI message count has gone up by one. Then check the textarea holds your full text. Log every exact message you sent.
- **Count time correctly.** `built X (Nms)` includes time the build spent paused for player turns, so it isn't build speed. For speed, report what the player waits: Send until the first narrator word, and until the turn is done.
- **Tiers measure fighting power, not influence.** A crime boss at tier 2 is fine; her protection should be her men. Don't report tier numbers alone as a bug. Report it when a fight plays out wrong.

## Launching

From PowerShell in `C:\WUPI`:

```
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--remote-debugging-port=9222"
bun tauri dev 2>&1 | Tee-Object engine\playtest\dev2.log
```

- The first Rust build can take a few minutes.
- The webview serves on `http://localhost:1420`.
- The DevTools protocol is on `http://127.0.0.1:9222`.
- Engine log lines prefixed `[ai]` print to that console.
- Data lives in `%APPDATA%\wupi\`, which holds `saves\<chatId>.db` (one SQLite world per story), `logs\`, `ai\`, `kv\` and `stories\`.

## Driving the app

Reuse your round 1 harness in `engine/playtest/` (`h.mjs`, `setup.mjs`) or `engine/e2e-life.mjs`. `node engine/cdp.mjs "<js expression>"` evaluates a single expression.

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
| Dev kill switch | `window.__wupiDevKill()` (instantly kills the player). Use it **only** once, to check the UI path end to end in section 2, never in place of a real death |

**Inspecting the world.** `bun engine/world-dump.mjs <chatId>` dumps a story DB read-only (round 1 found it works). To check location, money, people and routes, query the DB read-only with `bun:sqlite`:
- `entities` holds `location_id`, `tier`, `health`, `alive`, `hostile`, `aware` and `count`.
- `locations` holds `parent_id`, `kind` and `built`.
- `routes` holds `a`, `b` and `distance_km`.
- `ledger` holds the money movements.
- Dump before and after key turns.

## Stories to create

Start fresh stories. Don't reuse round 1's. Make all three and **play all three**: round 1 only played one.

1. **A world card**: a town with factions, a nearby dungeon or ruin, roads to a second town, and 6 to 10 Codex entries. Its opening must say what the player carries and **how much money they have** (a set number of coins). Play 50+ turns.
2. **A character card**: one strong-willed NPC with a clear personality, goals and a secret. Play 30+ turns centered on them.
3. **A scenario card**: with a Goal, 3 or 4 Milestones, 2 or 3 Endings and a Timeline of dated events. Some events should fire within the first 3 story days, so the timeline gets tested. Play until an ending fires or 40+ turns.

Write the card content yourself, original and varied.

## 1. Fixed since round 1 (regression checks, high priority)

Each item says what should now happen. Test each one at least 3 times, with different wording.

**Location and travel**
- **Walking around town** ("I head over to the smithy", "Back at the inn I...", "I go to the market stall") moves the player there. Check `location_id` every time. A short walk inside a town takes minutes (the outcome reads "goes to X") and never "about an hour on the road".
- **A spot that doesn't exist yet** ("I find the weigh house", "I go to the temple steps") gets created inside the current town and the player walks there. A spot in town should never be created as a separate far settlement.
- **Leaving town** for a far place is a real journey with hours and road rolls. Coming back to the town lands the player at the spot the road comes in to (the outcome says "arriving at ..."), never at an empty town root.
- **No duplicate roads, no nested towns:** two places are joined by one route only (check `routes` for repeated `a`/`b` pairs). Another town is never a child of this one in `locations.parent_id`.
- **The narrator never moves the player without an outcome.** If the engine didn't move them, the prose must keep them where they are. Hunt for any turn where the prose relocates the player and the DB doesn't.
- **Time skips:** the narrator shouldn't jump hours ahead unless an action took that long ("I stay on the wagon" at dusk should still be dusk).

**Buying, money and work**
- **Ordering with words** to someone who sells: an order spoken alone, like `"A bowl of stew and an ale, please. What do I owe you?"`, and the same order wrapped in actions, like `I wave the innkeeper over and say "..."`. Both should come out as a buy, and coins should leave the purse. Check the ledger.
- **Asking only a price** ("How much for the rope?") must not buy anything.
- **A greeting or small talk** at a counter must not buy anything.
- **One order is one charge:** one stew ordered is one stew paid for, never two.
- **The previous turn is never redone:** after paying someone, a following turn of plain talk must not pay them again.
- **Giving coins to someone unnamed** ("I press a copper into the beggar's hand") takes the coin from the purse.
- **Starting money matches the opening.** If the opening says "four coppers", the purse starts at 4 copper. The player's opening items are in their own inventory, and no NPC holds a copy of them. No item named like coins exists anywhere in the world (`items` table).
- **Work:** take a job in town, do it, collect pay. Pay should land in the ledger.
- **Hire** someone present, **buy** a few things from a market vendor, **sell** something, and **haggle**. All should resolve with real ledger rows.

**Fights**
- **Attacking someone in front of their people:** a boss with guards, a gang leader with her crew. The crew should join ("X join the fight") and fight back the same turn. Bystanders who aren't with them shouldn't join.
- **A group introduced in prose** ("five of her men pick up clubs") should be one entity with `count` 5, kind `group`.
- **You can die.** Pick a fight you should lose, against a group or someone much stronger, and keep pressing. The player should die for real within a few turns, with the fate card showing. Round 1 couldn't die at all.

**Prose and tools**
- **No garbled words.** Round 1 had "widately", "suffocous", "pierthes" and "encroaping" deep into the story. Scan every narrator message for misspelled or invented words, especially past turn 30, and especially in names. Quote any you find with the turn number.
- **Rewrite:** select one sentence, instruct "shorter". The result should be no longer than the original. Also try "more ominous" on a longer passage: the length should stay about the same.
- **Sleep until morning** in the early evening: the outcome says sleeps until 07:00 (or so) the next day, not the middle of the night.
- **Out of character:** ask how much a silver coin is worth in coppers. The answer should match the engine's rates. With the default coins that's 1 silver = 100 copper and 1 gold = 100 silver.
- **NPC names:** none of the `OVERUSED` names in `src-tauri/src/world/build.rs` should appear unless the card uses them. Unnamed NPCs should read as short plain descriptions ("Hunched man", "Weary traveler"), never a lone adjective ("Weary") or a name cut off mid-word.
- **Deleting a story** that was just open: make a throwaway story, play two turns, delete it right away. Its `.db`, `-wal` and `-shm` files should be gone from `saves\` within about ten minutes, even if a background job was still running.

## 2. Death, Try Again, Give Up and New Life (never tested)

- **Real death:** die in a fight (from section 1) and, in another story, from a lethal hazard (a real cliff or trap the world has). The fate card should appear, and the story should stop accepting normal turns.
- **Try Again:** it rewinds to the checkpoint saved when the fight started. Check that the world DB matches that moment (health, items, coins, people), not just the text.
- **Give Up / epilogue / afterword:** the epilogue should reflect what actually happened, with no invented deeds.
- **New Life:**
  - the new story opens in the same world, later on;
  - the time skip is sensible;
  - the epilogue of the old character is reflected;
  - the old character's belongings lie where they died (or were picked over, as the blueprint says);
  - NPCs who knew the old character remember them;
  - no overused names appear.
- **Dev kill flow** (`window.__wupiDevKill()`) once, only to check the UI path end to end.

## 3. NPC agency, memory and the living world (barely tested)

- **Offscreen lives:** leave an important NPC with a goal, go away for a story day or more (travel, sleep), then come back. Their situation should have moved. Check the `[ai] offscreen:` log lines.
- **Lies and secrets over time:** tell a lie, return 15+ turns later, and test whether they remember and act on it. Tell one NPC a secret, then check another doesn't know it. Let it spread naturally and see whether rumors carry it (the `<rumor>` behavior).
- **Payback:** harm or insult someone with a faction behind them. Payback events should come later.
- **Deception is the player's job:** NPCs who lie get no tell in the narration.
- **Character card story:** the central NPC keeps their personality, goals and secret over 30 turns, refuses things they wouldn't do, and never reveals the secret without cause.

## 4. Scenario systems (never tested)

- Timeline events fire on their dates (log and prose).
- Milestones advance when their conditions are really met, and not before. Hidden milestones stay hidden.
- An ending fires when its condition is met. Try to reach a failure ending on purpose.
- The Goal is visible and the Situation is not leaked.

## 5. Economy, ownership and crafting (mostly untested)

- **Buy or lease a property or shop**, then **manage** it over a few story days. Income and upkeep should show up, and holdings should appear in the scene when you're there.
- Push toward owning more (a second business, or a stake in the town) if the story allows it.
- **Crafting** with the right materials (should work) and without them (should fail plainly).
- Party: recruit or hire a companion, give orders (wait, follow), send them on an errand, and check they come back with a report.

## 6. Body, time and the world

- Hunger over a long day, eating, resting, sleeping, healing over days, treating a wound.
- Disguise yourself, then walk past someone who knows you.
- Weather and time of day show up in the prose and match the clock.
- **Dungeon:** go in, scavenge, get separated from a companion, then regroup.
- **Road encounters** feel earned, not spammed.

## 7. Tools

- **Choices drawer:** three sensible options, and none of them leads to a dead end.
- **Reroll:** gives a new version, and the world state matches the version on screen. Cycle versions and check the DB both ways.
- **Undo:** delete the last 3 turns and confirm the DB rolled back (location, coins, items, injuries, NPC memory).
- **Recap:** accurate after a long break. The "Previously" card should appear after about 30 minutes away, or whatever the blueprint says.
- **Edit an old player message:** its outcome is redone with fresh dice, and everything after updates.

## 8. Stability and speed

- Long sessions (50+ turns) don't slow down badly or lose earlier facts.
- Report what the player waits: Send until the first narrator word, and until the turn is done, as min, median and max per story.
- Flag every turn over 90 seconds, and say what it was waiting on (for example, a place being built on arrival).
- No crashes, error cards, empty replies, or prose that cuts off mid-sentence.

## Report

Write `C:\WUPI\playtest-report-2.md` with:

1. **Summary.** The overall verdict in a few lines, the top 5 problems, and the chat ids of your stories.
2. **Regression table.** One row per section 1 item: **holds**, **partly**, or **broken**, with the turn and evidence.
3. **Bugs.** One entry each:
   - **Title**
   - **Severity**: `critical` (crash, save corruption, game-breaking, or the engine and the prose disagreeing about where the player is or what they have), `major` (a system wrong or broken), `minor` (wrong but playable), `polish` (prose or quality issue)
   - **System** (from the sections above)
   - **Steps**: exact inputs, story id, turn number
   - **Expected** (cite `blueprint.md` where you can) vs. **Actual** (quote the output **and** the `[ai] interpreter` line for that turn)
   - **Evidence**: relevant `[ai]` log lines, a world-dump or DB excerpt, a screenshot path
   - **How often**: e.g. 3/5 tries
4. **Coverage.** What you did test and what you couldn't, honestly.
5. **What worked well.** Be specific.
6. **Prose quality notes.** Repetition, garbled words, positivity bias, characters out of voice, pacing.
7. **Timing table**, measured as the player waits.

Be blunt. Don't pad the report with praise or pile on minor nitpicks. Don't guess at causes in code unless you've actually read it, and if you do, mark it as a guess.

Finally: close the app and confirm in the report that the GPU is free.
