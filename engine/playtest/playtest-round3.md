# WUPI full roleplay playtest brief (round 3)

You are playtesting WUPI, a local-first anime/fantasy AI RPG. The repo is at `C:\WUPI`. It's built on Tauri, React, Rust and llama.cpp, running a Gemma-family 26B model on the local GPU. Your job is to **play it hard like a real player, try to break it, and write a bug report**. You're not here to fix anything.

This is round 3. Round 2's report is `C:\WUPI\playtest-report-2.md`: read it first and **leave it where it is**. Write this round's report as a new file, `C:\WUPI\playtest-report-3.md`. Earlier briefs are kept in `engine\playtest\` (`playtest-round1.md`, `playtest-round2.md`).

## ONE story, one session

**Play exactly one story this round.** Round 2 played three stories in parallel; the user wants a single long session instead. Make one card (below), start one story from it, and play it start to finish. The only other story allowed is the one New Life creates from it, which is that same story continuing. Don't start a second story for any other reason, including to retry something: use Try Again, delete and undo inside the story instead.

## Hard rules

1. **Never delete, move or overwrite a file you didn't create in this round.** Round 2 deleted round 1's report. That includes reports, briefs, logs, saves and anything in `engine/`. Your own new files go in `engine/playtest/r3/` and `engine/shots/`.
2. **Do not edit anything** under `src/`, `src-tauri/`, `blueprint.md`, or the model and config files. Report only.
3. Read `C:\WUPI\blueprint.md` first. It's the design spec for every system. Anything that contradicts it is a bug.
4. Record **exact** inputs and the **exact** outputs for anything you flag. Paraphrased bugs are useless.
5. If the app crashes, hangs for more than 5 minutes on one turn, or corrupts the save, capture the logs and the world dump, report it, then restart the app and carry on in the same story.
6. **When you're done, close the app and make sure no `llama-server` process is left running** so the GPU is freed: force-terminate `WUPI.exe` too, then check `tasklist` and `nvidia-smi`.
7. Keep the story. Put its chat id (and the New Life story's) in the report.

## Your driver (read this, round 2 broke on it)

- **Click once.** Round 2's driver used `find(...)?.click() || document.querySelector(...)?.click()`. `click()` returns undefined, so both sides ran and every button was clicked twice. On New Life the second click cancelled the first run mid-epilogue. Use one selector and one click, and log every click.
- **Wait for the turn.** Before sending, wait until `.chat-dots` is gone and the AI message count has gone up by one. Then check the textarea holds your full text. Log every exact message you sent.
- A Director choice types itself into the box over a moment. Sending early now sends the full choice, but still wait for it to finish typing before you check the box.

## Launching

From PowerShell in `C:\WUPI`:

```
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--remote-debugging-port=9222"
bun tauri dev 2>&1 | Tee-Object engine\playtest\r3\dev.log
```

- The first Rust build can take a few minutes.
- The webview serves on `http://localhost:1420`; the DevTools protocol is on `http://127.0.0.1:9222`.
- Engine log lines prefixed `[ai]` print to that console. Every turn logs `[ai] interpreter: <kinds> (<ms>) -> <outcome lines>`.
- Data lives in `%APPDATA%\wupi\`: `saves\<chatId>.db` (one SQLite world per story), `logs\`, `ai\`, `kv\` and `stories\`.

## Driving the app

You can copy helpers from `engine/playtest/` (`h.mjs`, `setup.mjs`) into `r3/` and fix the click bug there. `node engine/cdp.mjs "<js expression>"` evaluates a single expression.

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

**Inspecting the world.** `bun engine/world-dump.mjs <chatId>` dumps a story DB read-only. Query it read-only with `bun:sqlite` for details:
- `entities`: `location_id`, `tier`, `health`, `alive`, `hostile`, `aware`, `count`.
- `locations`: `parent_id`, `kind`, `built`.
- `routes`: `a`, `b`, `distance_km`.
- `ledger`: money movements, with the `turn` they belong to.
- `checkpoints`: what Try Again rewinds to.

**After every turn that moves the player, check their `location_id`** against where the prose says they are. A mismatch is critical.

## The card

Write one **World card**, original and varied, with all of this in it:

- A port or river town with factions, a crime boss with her crew, an inn, shops and a market, and a nearby ruin or dungeon. A road to a second town half a day away.
- 6 to 10 Codex entries.
- One strong-willed NPC with a clear personality, goals and a secret (the character-card test, folded in).
- The opening says what the player carries and **how much money they have** (a set number of coins).
- Scenario sections in the description: a **Goal**, 3 Milestones (one hidden), 2 Endings (one a failure), and a **Timeline** with events in the first 3 story days.

Play **80+ turns**, or until an ending fires and you've done New Life. Plan it so the sections below all happen in this one story. A rough order: town life and money, the strong NPC, a trip out and back, the dungeon, a fight you lose (Try Again), then a death you keep (New Life), then 15+ turns as the new character.

## 1. Fixed since round 2 (regression checks, high priority)

Each item says what should now happen. Test each at least 3 times, with different wording.

**Where the player is**
- **Doing something at another place** ("I pay my tab and go buy rope at the chandler's", "I find the weir gate and watch the boats", "I ask about work at the counting house"): what's done here happens here, then the player goes there, then the rest happens there. Check the outcome order, the `location_id`, and that a purchase there has a ledger row from that seller.
- **The narrator stays put without an outcome.** Hunt hard for any turn where the prose walks the player somewhere and the outcome and DB don't. This was the top problem in round 2. Report each one with the interpreter line. It's known to still slip sometimes when the interpreter misses the trip ("watch at the weir gate", "ask at the counting house"), so count how often: tries vs. slips.
- **Heading for the town you're in** ("I head back into Saltmere" while in it): the outcome says the player is already there, at their spot. Never an empty town root.
- **A spot in town** (an eating house, a chandler, a shrine) is made inside the town, never as its own settlement. Check `locations.parent_id`.
- **No invented companions.** Nobody walks along with the player unless they're a real companion in the world.

**Money**
- **No phantom money.** Sell something, get paid wages, collect a fee: the purse goes up once, by what the ledger says. Watch for the tracker adding a second payment (a ledger row from the tracker on the same turn as the engine's).
- Someone paying the player in the story (a reward handed over) only counts when the prose says how much ("presses three coppers into your palm"). Vague payment ("counts the coins out") changes nothing.
- Repeat round 2's buying checks briefly: an order in words, a price question (no buy), one order is one charge.

**Fights and the road**
- **Road encounters** get a tier that fits the road (a moderately dangerous road gives tier 2 to 4, not 7), are named for who they are, never after the place, and a hostile one saves a checkpoint (check `checkpoints`) so Try Again lands before it.
- Crews still join when you hit their boss, and you can still die.

**Death and New Life**
- **Try Again** after losing a road or town fight: the world DB matches the checkpoint (health, items, coins, people, location).
- **New Life** (click once!): the epilogue is whole, the time skip is sensible (not "0 hours"), the world forks once (one new story, not two), and the new opening reuses places the world already has (no duplicate inn or town; check `locations` for repeated names). NPCs who knew the old character remember them; the old character's things are where they fell or picked over.

**Names and prose**
- **No name pileups.** No two people with the same first name or a near copy (round 2 had four Brams). No `OVERUSED` name from `src-tauri/src/world/build.rs` unless the card uses it. Newcomers are named without "a" or "an" ("Dockhand", not "A dockhand").
- **Shops have shopkeepers:** an inn, an eating house, a stall or a shop has someone there who sells.
- **No "database is locked"** errors in the log.
- No garbled or invented words, especially past turn 40. Quote any with the turn number.

## 2. Still untested or barely tested

- **Scenario:** timeline events fire on their dates; milestones advance only when really met, the hidden one stays hidden; an ending fires. Try for the failure ending if the story allows.
- **Offscreen lives:** leave the strong NPC with a goal, be away a story day or more, come back. Their situation should have moved (`[ai] offscreen:` log lines).
- **Lies and secrets:** lie to someone, return 15+ turns later. Tell one NPC a secret and check another doesn't know it, then see whether rumors carry it.
- **Payback:** harm or insult someone with a faction behind them. Payback should come later.
- **The strong NPC** keeps their personality, goals and secret over the session, and refuses what they wouldn't do.
- **Economy and ownership:** buy or lease a property or shop and run it over a few story days (income, upkeep, holdings in the scene). Hire someone, sell, haggle, do paid work.
- **Party:** recruit a companion, give orders (wait, follow), send them on an errand, check they report back.
- **Crafting** with and without the materials.
- **Body and time:** hunger over a long day, eating, sleeping until morning, healing over days, treating a wound, a disguise past someone who knows you, weather and time matching the clock.
- **Dungeon:** go in, scavenge, get separated from a companion, regroup.
- **Tools:** choices drawer (3 sensible options), reroll and cycling versions (DB both ways), undo of the last 3 turns (location, coins, items, injuries, NPC memory), editing an old message, rewrite ("shorter" never longer), recap after 30+ minutes away, an out of character question about coin rates.

## 3. Stability and speed

- The session shouldn't slow down badly or lose earlier facts as it grows.
- Report what the player waits: Send until the first narrator word, and until the turn is done, as min, median and max.
- Flag every turn over 90 seconds and what it was waiting on.
- No crashes, error cards, empty replies, or prose cut off mid-sentence.

## Report

Write `C:\WUPI\playtest-report-3.md` with:

1. **Summary.** The overall verdict in a few lines, the top 5 problems, and the chat ids.
2. **Regression table.** One row per section 1 item: **holds**, **partly**, or **broken**, with the turn and evidence. For "the narrator stays put", give tries vs. slips.
3. **Bugs.** One entry each:
   - **Title**
   - **Severity**: `critical` (crash, save corruption, game-breaking, or the engine and the prose disagreeing about where the player is or what they have), `major` (a system wrong or broken), `minor` (wrong but playable), `polish` (prose or quality issue)
   - **System**
   - **Steps**: exact inputs and turn number
   - **Expected** (cite `blueprint.md` where you can) vs. **Actual** (quote the output **and** the `[ai] interpreter` line for that turn)
   - **Evidence**: `[ai]` log lines, a DB excerpt, a screenshot path
   - **How often**: e.g. 3/5 tries
4. **Coverage.** What you did test and what you couldn't, honestly.
5. **What worked well.** Be specific.
6. **Prose quality notes.** Repetition, garbled words, positivity bias, characters out of voice, pacing.
7. **Timing table**, measured as the player waits.

Be blunt. Don't pad the report with praise or pile on minor nitpicks. Don't guess at causes in code unless you've read it, and mark any guess as one.

Finally: close the app and confirm in the report that the GPU is free.
