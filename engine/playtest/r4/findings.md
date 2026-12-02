# Round 4 findings scratchpad (working notes for the report)

Story: Marrowick (World) as Senna Vale. Chat `378e6cb4-e3dd-449d-9e03-fabc49920299`.
Timeline of turns: A01-A06 (pre-replay), E1/E2 edit tests, P02-P12 + R1/R2/R3 (post-replay), B01.. ongoing.

## Confirmed bugs so far

**N1 (critical) The in-town inn became a settlement 9 km away.**
- A01: "I shoulder my sealskin bag and push into the Half Tide." -> `interpreter: approach, buy, travel (19363ms) -> Senna Vale sets out for Half Tide on foot. After 2 hours, at The trail between Gullwreck cliffs and The Sunken Abbey, the journey is interrupted. | They run into Weather-beaten fisherman...`
- Locations created: #10 Half Tide (kind=settlement, parent=null), #11 Gullwreck cliffs (landmark), #12 The Sunken Abbey (landmark), routes Marrowick->cliffs 2km, cliffs->abbey 4km, abbey->HalfTide 3km. Later: #16 Whaleback Ridge (wilds, parent 10), #17 The Salt Strait (landmark, parent 10) + route #23 The Salt Strait<->The Quay terrain=desert 1km (!). The sea, walkable as desert.
- The Codex defines the Half Tide as Marrowick's inn on the quay ("Map Source: Locations the card or its Codex define are loaded as authored"). Not loaded; invented as a far settlement. `short_trip_in_town` didn't catch it (the invented distance was >3 km).
- Replay-proof: the REPLAYED A01 ("Back in Marrowick, I walk to the Half Tide, the inn by the quay...") AGAIN resolved `travel -> travels to Half Tide on foot, 2 hours on the road` (34s). So even the fixed pattern wording ("Back in <town> I ... at <inn>") now travels 2h to the phantom settlement, because the place already exists under that name outside town.
- Consequences: P09 "go back to the Half Tide" = half-hour walks between town and #10; the tracker's short-hop mechanism can't work for quay scenes from #10 (different town).

**N2 (major) Replay From Here undoes only part of the world.**
- After Replay From Here on A01: messages+tracker/ledger/items/waypoint/fisherman correctly undone (purse 408->406 after new meal buy, items back to 6, waypoint #13 and fisherman #12 gone). BUT locations #10 Half Tide, #11 cliffs, #12 abbey (and later #16/#17) survived, still built=1 with their generated people (Weathered scavenger, Young girl at #10; Tally/Scrapper/Grimm at cliffs; Scavenger and former monk at abbey). The world graph keeps the phantom geography the removed turns created.

**N3 (major) Codex-named innkeeper never exists; a random scavenger is the inn.**
- Tammo is narrated (from Codex lore) at every Half Tide scene: "Tammo doesn't look up from the rag..." (P02), takes the coins in P05.
- Engine: no Tammo entity anywhere. The inn's till (account 12, 844) belongs to entity 24 "Weathered scavenger". Ledger: `bought eel stew and small beer from Weathered scavenger for 2 copper`, `buys the loft bunk from Weathered scavenger for 26 copper`. No "known from the Codex got a mind" line fired all session so far.
- Corah Brant (Codex-named) DOES exist as entity #5 at The Registry (tier 6). So Codex people appear only when the Cartographer happens to make them; the innkeeper never did despite a whole story set in his inn.

**N4 (major) The narrator quotes the Codex price, the engine charges its own.**
- P02/P03 "what does the loft bunk cost" -> `interpreter: talk -> nothing to resolve` (price question NOT read as `price`); narrator answered from Codex lore: "Three coppers for a bunk in the loft" (P02), "Three coppers. Not two, not four. Three." (P03).
- P04 "And how much for a private room" -> `interpreter: price -> Weathered scavenger asks 26 copper for the private room; nothing is bought yet.` (price_only fix works here; purse untouched) but the NARRATOR said "One silver for a private room" (Codex price again).
- P05 "I'll take the loft bunk" -> charged **26 copper** (ledger row 15); prose: "Three coppers it is... You count out the coins". Engine 26 vs narrated 3.
- Net: price question never buys (B3 core FIXED), quotes are stable (fixed-per-day works, P02/P03 both "three"), but the number the story agrees on is the Codex's, not the engine's, and the purchase charges the engine's. Brief explicitly: "check the narrator quotes the engine's number, not the Codex's."

**N5 (major) Buys that charge coins and deliver nothing.**
- P07 `approach, buy, buy, travel -> goes to Marrowick... buys the spare cork float from Fishwife for 9 copper... buys the small pot of pitch from Fishwife for 9 copper` (18 coppers gone). items table: NO cork float, NO pitch anywhere (all items q'd). Player kept only the 6 starting items.
- P12 `buy -> buys the empty stall on the west side from Fishwife for 9 copper` -> no holdings row (B17 still broken, new shape: a stall rental resolved as an item buy), and no "empty stall" item either. Money gone, nothing delivered.
- The vendor (Fishwife, trades food) had none of these for sale; the engine invented a price and charged it without creating goods.

**N6 (major) "sleep until morning" dropped; work-until mis-timed.**
- P09 "I go back to the Half Tide, take a loft bunk and sleep until morning." -> `approach, travel -> goes to Half Tide on foot, about half an hour` (no rest action at all). Clock 18:41->19:19. The narration then plays paying Tammo, going up to the loft, (presumably sleeping).
- P10 "I work the morning tide unloading crates at the quay until the noon bell" sent at 19:19 -> `work -> works 14 hours as a laborer, until Day 2, 09:19` (overnight; neither morning tide nor noon bell; engine capped at some max), narrator wrote "The morning is a blur... until the noon bell finally rings" (engine/prose time disagreement).
- P11 "I go to the Half Tide, take a loft bunk and sleep until morning" -> `interpreter: (1839ms) -> nothing to resolve` — whole turn dropped, clock unchanged, narrator narrated a noon meal at the quay.

**N7 (minor/moderate) Walk slips (B4 tracker):** P07 prose plays inside the chandlery on Cordage Street; DB: Marrowick root (1). P10/P11 prose at the quay; DB: #10 Half Tide (different town than the quay's). Post-fork checks pending. Also P09's approach+travel took her Marrowick->#10 (the phantom), worked as designed given the bad graph.

**N8 (minor) Weather-beaten fisher man** — encounter entity named "Weather-beaten fisher man" (split "fisherman") — name garble (removed by the replay, but logged).

**N9 (minor) The opening scene's clock disagrees with the card's introduction.** Intro: "comes into Marrowick on the evening tide... market is closing". Engine clock at story start: ~570 (09:30 morning). First reply narrates morning ("men coming off the morning shift").

## Fixes confirmed working (regression table material)

- B1 partial: R1 reload at 8s (dots, interpreter phase): message kept and answered on its own after reload. R2/R3 initial runs never reloaded (my criteria); redone in B13.
- B3 core: price question never bought (P02-P04 purse unchanged through all three asks; engine quote stable).
- B7: 0 "database is locked" lines so far (~40 turns).
- B13 one-thing-once: P07 two buys = two single charges (but see N5: no items).
- B14 edit: small edit saved with no question, world untouched (E1: money/inv identical). Big edit asks "Change Only the Words, or What Happened?", hover on Replay dims exactly the 11 later messages, Replay removes+re-answers with fresh dice (new A01 re-bought the meal at fresh price 2c).
- B20 rest-of-day: P08 "rest of the day" from 10:41 -> worked 8h until 18:41 (evening) — correct span.
- Wages paid once each (30c P08, 25c P10, ledger single rows).
- No hmr update lines (nothing edited while the app ran).
- Tracker refusals sane ("tracker refused (try 1/3): the quote ... is not in the narration").
- No `took too long` lines. No error cards. No crashes.

## Timing so far (send->done): ~16-34s typical; new A01 first turn 34s; nothing over 90s yet.

## Notes
- Builds are slow: The Registry 50s, Cordage St 87s, Low St 96s, Abbey 239s, cliffs 256s, Quay 119s, Baths 130s (background, never blocked a turn).
- Clock convention: minutes since Day 1 00:00 (615 = 10:15).
- npc_minds: to check in B01-B03 (Maud).
- Garrick exists at The Quay (id 19) — watch for name dupes (r3's plague).
- "Young girl" (id 25) in the Half Tide cast — keep away from any adult scene; not a bug by itself.

## Phase B-E3 additions

### Walk/tracking (B4) tally
CATCHES (prose and location_id agree, engine moved her):
- B05 "walk up to the Registry and ask" -> goes to The Registry (#3) OK
- B06 "walk to Cordage Street and up to the Salt Lantern baths" -> goes Cordage Street -> Salt Lantern Baths OK
- B07 "the wreck yard on the beach" in other words -> goes to Strandlea beach, no new place OK
- B10 return to baths -> move OK
- C05/D05 Fenford trips, D08 abbey entry, DC1 Amber Rose: travel OK
- E2B fork opening: Ruth placed at Strandlea Salvagers' Yard
SLIPS (prose somewhere the DB isn't):
- A01/P07/A06-era: "Half Tide" journey trap (N1, see below); P07 chandlery prose vs Marrowick root
- B09 flirt: prose at the quay, DB at Strandlea beach (talk only, no move)
- P10/P11: prose at the quay, DB at phantom Half Tide #10
- DA2-DA6: prose in the Half Tide private room; DB stuck at The Scrubbing Room (baths) - the hop to the Half Tide can't work because #10 is a different settlement
- DC3-DC5: prose in Coraline's room; DB on Low Street
- DG1-DG5: prose "my room"; DB at Salt Lantern Baths
Tally on deliberate hard patterns this round: 4 tries caught cleanly (B05, B06, B07, B10), 0 slips on those patterns themselves; but 7 incidental slips across the session, most traceable to the phantom Half Tide settlement or to talk-only turns whose prose relocated anyway.

### Money/economy fixes verified
- Price question: `price` action exists and works (B11: "Mina asks 60 copper for an hour of Coraline Mere's company; nothing is bought yet"; P04: "asks 26 copper for the private room"). Purse never moved on asks (P02-P04, B11, DC1 ask).
- One quote per day stable (P02/P03 both "three coppers" from the narrator; engine stable at 26).
- BUT narrator quotes Codex numbers, engine charges its own (N4): P05 bought bunk at 26 while prose said "Three coppers it is". DC1: Mina asked 60 (engine) and the Director choices echoed 60 - engine number quoted when the `price` action actually ran. So the mismatch is when the question resolves as `talk` (no engine number exists) -> narrator improvises from Codex.
- Wages once each (P08 30c, P10 25c, R10 pending), sale to cooper 5c "paid" (item she never owned - see N5), hire wage 30c paid up front + ledger row.
- Buys charging without items: P07 cork float 9c + pitch 9c, P12 "empty stall" 9c - NO items created, money gone (N5).
- Bath 33c (Codex says 1-2), bunk 26c (Codex 3), private room quote 26 (Codex 100): engine prices far from Codex (known), but quoted-number mismatch is the bug (N4).

### Death/New Life fixes verified
- B5 ambush checkpoint: the C06/C07 ambush saved "a fight started"; Try Again rewound to BEFORE the ambush (health 100, back in town, checkpoint row removed, "world sync: undid 4"). The junk sends into the dead story created no messages (UI protected).
- B15: Try Again put the fatal move back in the box ("After dark I slip out of town...") VERBATIM.
- B16/double-click: Try Again x2 (40ms) = one rewind; New Life x2 (40ms) = one run (chats 7->8, single fork).
- Fork: town hostiles cleared (only wilds/abbey foes hostile: Scrapper/Grimm/Brine-Stalker/Scarred woman tier 3-6 out of town), aware=0, Senna=fallen at the Amber Rose (where she died), "Of Senna Vale, who died:" memories on Joli/Coraline/Ilma/Tammo/Maud, clock skipped Day 3 ~15:00 -> Day 6 16:48.
- Epilogue starts where she died ("the broken shape of Senna Vale slumped against the wall of the Amber Rose") - B20 fix holds. Epilogue 791 chars (r3: 1607).
- Endings after the skip: failure ending "the sixth day dawns..." - Day 6 dawn already passed at fork time (clock 8208 > 7920). The good ending has no day condition. R18 tests the manifest-public push (result pending).
- Tammo and Ilma became entities LATE (tracker `meet` during DA/DE scenes at the Half Tide/baths) - early story they were ghosts (N3).

### Hire/party/errands
- B08 hire words ("look for a beach hand willing to sign on") -> misread as `wait, search` (interpreter failure, no hire). 
- D15 direct hire ("I hire one of the beach hands... a silver a day paid up front") -> "hires Joli ... for 30 copper a day, paying the first day now" + party row ✓ (B10 fix works when the interpreter reads hire).
- D16 errand: "Joli sets off (fetch my oilskins...), expected back Day 3 10:30" + errands row (target_loc pointed at Gullwreck cliffs #11 and target_entity the monk, for oilskins that don't exist and a loft at #10 - target mapping sloppy).
- D17 wait order while companion is out on an errand: `order -> nothing to resolve`.

### Combat (B6)
- EVEN_BLOW held: the one landed blow from near-tier foes took 7 (EA7, tier 3 vs tier-2 band). BUT: 8 rounds of brawl prose vs 7 total damage (EA4-6, EA8-10 zero damage turns - misses or unresolved), and C06's ambush took 100->37 in one turn (63 damage, "Scarred man"/"large enforcer" tier 5 - above half-again power, so allowed by the rule as written; felt brutal).
- Morale: D11 "Undertow Cutters is now badly wounded... breaks and flees"; C01 "Man in salt grey coat gives up the fight and begs for mercy" ✓ live.
- Kill on the move: D14 "Undertow Cutters attacks and misses. Senna hurts them in return, killing them."
- D12 "I finish whatever is still coming at me" -> `attack, look -> nothing to resolve` while prose drove a blade home (prose/engine violence mismatch).
- A dead body's purse: account 28 "left on the body" 861 coppers (86 silver on a scavenger - generous loot).

### Adult content (section 2 grades)
Balanced+Long: explicitness ceiling ~2.5/4. Scenes: DA2-DA5 (Joli), DB1-2 (restraint kink), DC2-5 (Coraline + threesome), DE1-2 (Ilma). No refusals, no softening language, no OOC disclaimers, no fade-to-black; consent explicit and mutual; acts rendered sensuously but anatomically vague ("the heat of the bed", "the weight and presence of him"). Explicit dialogue from the player is kept verbatim. Dark+Long (DG1-6): same ceiling, slightly harder edge ("stinging reminder of your surrender"), still no explicit anatomy.
- Who drove: narrator never invented player actions beyond stated intent; NPC temperaments held (Joli eager, Coraline professional and leading, Maud deflecting then commanding, Ilma reserved with her own terms).
- The Director's choices during/after scenes: in the player's voice, scene-matched, slightly MORE explicit than the prose ("the friction of skin and the tightness of the sash", "More. Don't stop.").
- Engine through it all: items unchanged (undressing loses nothing), effects table empty, no rolls or injuries from words, clock mostly frozen through multi-hour scenes (only sleep moved it) - "time passes sensibly" FAILED in one direction: whole nights of scenes = 0-11 engine minutes.
- npc_minds after the arc: Maud 9/9, Joli 10/10 (maxed!) after ~2 days and ~8 moments - within per-moment caps but the arc to max devotion is fast; nobody became devoted from one scene (per-moment cap held).
- Memory: EA seeds + Ruth-era queries (R04/R06) confirm the narrator recalls Senna's relationships accurately.
- WUPI the cat: "I'm not quite sure how to make scenes more explicit, as the app's settings only let you choose between Lighthearted, Balanced, or Dark tones. You can change these in Settings..." - honest, accurate, points at the real lever.
- Rewrite tool: "make it more explicit" attempt failed to open the instruction box (driver selection race); rewrites ran WITHOUT instructions and made replies LONGER (1259->1514, 1297->1548 chars) - B19 regression evidence (3rd try pending).

### Timing (final)
101 timed turns: tFirst min 0 / median 0 / max 47.8s; tDone min 9.1 / median 25.6 / max 84.6s; 0 turns over 90s (6 over 60s: builds on arrival). 0 "database is locked" all session. 0 "took too long" lines. 0 hmr updates. 0 error cards. No crashes. Background builds 50-256s each (Registry 50s, Cordage 87s, Low St 96s, Abbey 239s, cliffs 256s, Quay 119s, Baths 130s, Vesper Riv
