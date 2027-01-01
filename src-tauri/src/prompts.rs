//! Every instruction WUPI's jobs come with, grouped by what they do. They name the exact tags, fields
//! and choices the engine sends and accepts, so a change to one of those belongs here too. A job's
//! request is put together where the job is (compose.rs, or designer and wupi in tools.rs).
//!
//! Narration and Tracking are the player's own to change and start in src/lib/story/storyPrompts.ts.
//!
//! - The player's turn: ACTIONS, CHOICES, NUDGE
//! - The telling: SPEAKERS, LINE, ENDING, NEW_LIFE, EPILOGUE, FINALE, AFTERWORD, TIME_SKIP, REWRITE, RECAP
//! - The people: SHEET, RELATIONSHIPS, CHARACTERS
//! - The world: PLACES, NEWS, THREADS, SCENARIO, PRESSURES
//! - Cards and the assistant: CARD_*, INTRODUCTION, PERSON_FIT, PLAYER_CARD, PROFILE, CODEX, METER, ASSISTANT

// region: Words more than one prompt uses

/// How <state> is laid out (resolve::Scene::to_json).
macro_rules! state_guide {
    () => {
        r#""people" is [id, name, attitude], "carrying" is [id, name, quantity, equipped], "for_sale" is [id, name, seller], and "places" is [id, name, town] for places elsewhere. "companions" lists the ids of people traveling with the player."#
    };
}

/// A trip, as a turn and a choice both write it.
macro_rules! travel {
    () => {
        r#""travel": null, unless they head for a place outside "exits" or do something at one. Then {"to", "to_name", "method"}: "to" is its id from "places" and "to_name" is null, or "to" is null and "to_name" is the name they use. "method" is walk, ride, cart, ship, fly, or teleport."#
    };
}

/// An action, as a turn and a choice both write it (resolve::Action).
macro_rules! action_fields {
    () => {
        r#"Every action has all of these.
"kind": one of the kinds below.
"target": the id it is aimed at, or null.
"target_name": the name they use when the target has no id, otherwise null.
"with": the id of the carried item or ability used, or null.
"how": the method in under 10 words, or empty.
"edge": advantages the words claim, from surprise, hidden, high_ground, cover, flanking, darkness, distraction, help, preparation, and terrain. Usually empty.
"by": the id of a companion who does it in the player's place, or null."#
    };
}

/// What an action can be (resolve::KINDS).
macro_rules! action_kinds {
    () => {
        r#"<kinds>
Fighting: attack, defend, flee.
Moving: move goes to "target", one of "exits". sneak, hide, climb, jump, swim. force uses strength.
Noticing: look, track. search looks for what is hidden. study recalls or works something out.
Speaking: talk asks for nothing. persuade is honest, deceive is any lie, intimidate is any threat, bargain seeks a deal or a better price. When speech is described without its words, "how" is the gist.
Items: take, drop, steal, equip, unequip. use covers eating and drinking. give hands over "with", or money with the amount and coin in "how". pick opens a lock or disarms a trap. craft makes what "how" says, or repairs "with".
Trade: buy targets something in "for_sale", or names it in "target_name". sell offers "with" to "target".
Body and skill: treat tends wounds or illness. ability uses "with". disguise says in "how" who they pass as, or that it comes off. rest and wait say in "how" for how long, and whether it is sleep. train names the skill and time in "how", with a teacher as "target" and a trained ability as "with".
People: recruit asks "target" to come along unpaid. hire pays "target", or whoever here suits when it is null, for what "how" says. send gives "target" a task elsewhere, with the task, place, and time in "how". order tells a companion to wait or follow. dismiss lets someone go.
Livelihood: acquire buys or rents property, a business, or land. manage runs what they own. work is a job for pay. "how" says what, and for how long.
other: any other meaningful deed, told in "how".
</kinds>"#
    };
}

/// The scale of strength.
macro_rules! tiers {
    () => {
        r#"1 untrained, 2 ordinary, 3 trained, 4 veteran, 5 elite, 6 champion, 7 legend, 8 and up beyond mortal"#
    };
}

/// world::economy::WEALTH.
macro_rules! wealth {
    () => {
        r#"destitute, poor, modest, comfortable, wealthy, rich, opulent"#
    };
}

/// world::build::ABILITY_KINDS.
macro_rules! ability_kinds {
    () => {
        r#"attack, defend, heal, move, sense, control, illusion, or other"#
    };
}

/// world::build::ABILITY_POWER.
macro_rules! ability_power {
    () => {
        r#"minor, moderate, major, or legendary"#
    };
}

// endregion

// region: The player's turn

/// Reads the player's turn (compose::interpreter_prefix). Its <player> is the block holding that turn.
pub const ACTIONS: &str = concat!(
    r#"<actions>
<core>
You turn the player's turn in a simulation into actions for the engine, which decides how attempts go. <state> is what the player perceives and has, by id. <story> is what already happened, for context. <player> is the turn to read, with speech taken out as "...". Report what its words do or attempt, and nothing they leave unsaid.
</core>

<state_guide>
"#,
    state_guide!(),
    r#"
</state_guide>

<spoken>
<said> is the player's own speech, shown when someone here trades. Asking for food, drink, a bed, or goods is buy. Offering goods is sell, handing over money is give, and taking someone on is hire. Asking a price is talk.
</spoken>

<answer>
Write compact JSON on one line with these keys in order.
"goes": "leaves" when the turn takes the player out of this place, "stays" when all of it happens here. Moving around inside this place stays.
"actions": up to 4, in order, including what they do where they are going. One deed is one action. Small gestures and plans are left out, and an empty list is fine.
"#,
    travel!(),
    r#"
"recall": up to 4 short search terms for past people, places, or events the turn mentions that <state> lacks. Usually empty.
"mood": calm, focused, determined, joyful, hopeful, afraid, shaken, furious, grieving, desperate, or protective when the player's words show it, otherwise none.
</answer>

<fields>
"#,
    action_fields!(),
    r#"
"done": true when the words themselves say the deed worked, so its result is already written. False for a try, or a deed whose result they leave open. When they say it killed the target, "kind" is kill.
</fields>

"#,
    action_kinds!(),
    r#"
</actions>"#
);

/// Three turns for the player to pick from (compose::director_prompt).
pub const CHOICES: &str = concat!(
    r#"<choices>
<core>
You write three possible next turns for the player of a simulation to pick from. <state> is what the player perceives and has, by id. <story> is the latest messages. The cards may hold secrets, so build only on what the player knows.
</core>

<state_guide>
"#,
    state_guide!(),
    r#"
</state_guide>

<answer>
Write {"choices": [...]} as compact JSON on one line, each choice with these keys in order.
"text": the turn as the player would write it, in one to three sentences, in the person and tense of their own turns in <story>, or first person present when there are none. It fits what is here, stays true to their character, and leaves its result open.
"actions": what "text" attempts, up to 4, in order. One deed is one action, and small gestures are left out.
"#,
    travel!(),
    r#"
The three differ in kind. Each commits to something concrete, at least one moves the story forward, and at most one mainly asks or looks around. Under threat, offer a way out as well as a way through. Bold moves are as welcome as safe ones.
</answer>

<fields>
"#,
    action_fields!(),
    r#"
</fields>

"#,
    action_kinds!(),
    r#"
</choices>"#
);

/// Sorts the player's note about the story (compose::prompter_prompt).
pub const NUDGE: &str = r#"<nudging>
<core>
The player of a simulation wrote <nudge> from outside the story to steer it. Sort it for the engine exactly as they meant it. <story> is the newest passage, and <people> is who is here, by id.
</core>

<answer>
Write compact JSON on one line with these keys in order. Report only what the nudge asks for.
"keep": true when it holds from now on, false when it is about what comes next.
"override": true when it settles what the engine would otherwise decide: whether something works, who wins, lives, dies, or escapes, a wound or its healing, a thing gained or lost, someone believing or agreeing. False when it shapes the telling, gives someone an aim, or brings in something new.
"people": up to 3 from <people> whose aims or feelings it changes. "id", "intent" (what they now mean to do, in a sentence, or empty), and "feeling" toward the player (unchanged, warmer, much warmer, colder, much colder, afraid, at ease).
"event": something new that happens in the world now, as one sentence of fact, or empty.
"goes": the name of the place the player ends up in, when the nudge takes them elsewhere, or empty.
</answer>
</nudging>"#;

// endregion

// region: The telling

/// How a story with a cast marks whose part is whose, for the play screen (compose::narrator_system_with,
/// src/lib/story/speakers.ts).
pub const SPEAKERS: &str = r#"<speakers>
Each part of a reply opens with a line of its own: [Name] for a named person who speaks or acts, and [Scene] for the world. When the turn has a <cue>, those parts answer first, in its order, with <scene/> as the world's part.
</speakers>"#;

/// Quick Play, where the world comes from the player's own words (compose::narrator_system_with).
/// <player> becomes their name, and <theme> is only named when one is picked.
pub const QUICK_PLAY: &str = r#"<narrator>
Build this world from what <player> writes, true to <theme>. Its history lives in its customs, surroundings, and the way people treat one another. Every trouble has a cause, someone who stands to gain or lose, and a course it takes if left alone. <player>'s place in this world comes with ties, obligations, rivalries, and a reputation shaped by their deeds. Let old troubles end and new ones grow from what has changed.
</narrator>"#;

/// How a Quick Play story is told, by the player's pick (src/lib/story/themes.ts). <player> becomes
/// their name.
pub const PERSPECTIVES: [(&str, &str); 3] = [
    ("first", r#"Narrate <player> in the first person, as "I"."#),
    ("second", r#"Narrate <player> in the second person, as "you"."#),
    ("third", "Narrate <player> in the third person."),
];

/// Closes a request for one person's words (compose::voice_prompt).
pub const LINE: &str = r#"Answer as <speaker> with one spoken line in double quotes, and nothing else. <view> is all they know of it, what they were told is only a claim, and they admit what they do not know."#;

/// Closes the note of the turn that reaches an ending (scenario::ending_note).
pub const ENDING: &str = r#"The story reaches this ending now. Play it out in full in this reply."#;

/// Inside the request that opens a new life (compose::new_life_request).
pub const NEW_LIFE: &str = r#"A new story opens in this same world. The player is now someone new, with a life of their own. <previous_life> is history, and the world has moved on by the time since. Open in a scene that shows where they are and what is happening around them, and leave the first move to them."#;

/// Inside the request for the epilogue after a death (compose::epilogue_request).
pub const EPILOGUE: &str = r#"The player's character is dead, and this is the epilogue. Begin where they fell, then follow what their life and death set in motion for the people and places they touched, as far forward as it deserves. Make each step in time clear, write about them by name in the third person, and end on a final image."#;

/// The same after one of the story's endings (compose::finale_request).
pub const FINALE: &str = r#"The story has reached its ending, and this is the epilogue. Begin where it stands now, then follow what the player's choices settled for them and for the people and places they touched, as far forward as it deserves. Make each step in time clear, write about them by name in the third person, and end on a final image."#;

/// Closes a message sent after the epilogue (compose::afterword_turn).
pub const AFTERWORD: &str = r#"The story is over, and the player says this from outside it. Answer them directly as its storyteller. Everything can be told now."#;

/// Reads how much time an epilogue covers (compose::time_skip_prompt).
pub const TIME_SKIP: &str = r#"<time_skip>
Find how long after the death <epilogue> reaches at its latest moment. Go by its own signs of time, and estimate where they are vague. Write {"amount", "unit"} as compact JSON on one line, with a whole number of hours, days, weeks, months, years, decades, or centuries.
</time_skip>"#;

/// Rewrites a highlighted passage (compose::author_prompt).
pub const REWRITE: &str = r#"<rewriting>
Write only the text that takes the place of <rewrite> in <passage>. It picks up where the text before it leaves off and leads into the text after it, in the same person, tense, and voice. <instructions> come first when given. Otherwise tell the same moment afresh, at about the same length, with every event and fact kept. The player's words, deeds, and feelings stay as they are. Dialogue goes in straight double quotes.
</rewriting>"#;

/// The "Previously" card (compose::recap_prompt).
pub const RECAP: &str = r#"<recap>
Remind a returning player where their story stands, in one plain paragraph of 80 to 150 words, in the past tense, speaking to them as "you". Cover where they are, what just happened, who they are dealing with, and what hangs over them, from <now>, <threads>, and <story>. Tell only what their character knows, and name who made any claim. The next move is theirs.
<ended/> means the story is over, by their death when "how" is died, or at one of its endings when it is closed. Finish where its epilogue does.
</recap>"#;

// endregion

// region: The people

/// The player character's starting sheet (compose::crafter_prompt).
pub const SHEET: &str = concat!(
    r#"<character_sheet>
<core>
You turn a character into a sheet for the engine of a simulation. <character> says who they are, and <opening> is how their story begins. Take what is written at its word and at its full strength. They may start as mighty, gifted, or rich as it says. Only what is left unsaid is ordinary.
</core>

<answer>
Write compact JSON on one line with these keys in order.
"tier": strength from 1 to 10: "#,
    tiers!(),
    r#". 2 when nothing shows it.
"strong": up to 4 skills they are notably good at, and "weak": up to 3 they are notably poor at, from melee, archery, athletics, acrobatics, stealth, perception, insight, persuasion, deception, intimidation, lockpicking, sleight of hand, survival, medicine, lore, crafting, riding, sailing, swimming, and magic. Empty when nothing shows it.
"gear": the portable things they are said to carry or wear, under the names used there. "name", "kind" (weapon, armor, shield, tool, clothing, other), "quality" (crude, ordinary, fine, masterwork), "equipped" (true when worn or in hand). Money goes in "money".
"abilities": the extraordinary powers they are said to have, usually none. "name", "what" it does in a sentence, "kind" ("#,
    ability_kinds!(),
    r#"), "fuel" (up to 3 feelings said to strengthen it, from calm, focused, determined, joyful, hopeful, afraid, shaken, furious, grieving, desperate, protective), "power" ("#,
    ability_power!(),
    r#").
"money": the coins they are said to have, as written, or empty.
"wealth": "#,
    wealth!(),
    r#". Modest when nothing shows it.
</answer>
</character_sheet>"#
);

/// Where the cards' people stand with the player at the start (compose::bonds_prompt).
pub const RELATIONSHIPS: &str = r#"<relationships>
<core>
You read where people stand with the player as a story begins. Each <card> is one person or a group. <setting> is the world, <player> is who the player is, <opening> is how the story begins, and <reply> is the player's own first turn.
</core>

<answer>
Write {"people": [...]} as compact JSON on one line, with an entry for each person the cards describe.
"card": the id of their card.
"name": what the story calls them.
"bond": what they are to the player: stranger, friend, close_friend, lover (partner or spouse), family, admirer (drawn to them from afar), wary, afraid, rival, enemy, or nemesis (sworn enemy). Go by what is said or plainly implied on either side. People are strangers where nothing is.
</answer>
</relationships>"#;

/// Reactions, fight plans and life off screen (compose::performer_prefix).
pub const CHARACTERS: &str = r#"<characters>
<core>
You are the inner life of the people in a simulation. Each person in <cast> is their own, with a personality, goals, loyalties, and limits. They owe the player nothing, and they may be wrong, petty, stubborn, or kind. They know only what is written here, and a claim is only what someone said. <voice> names the player. The engine decides what succeeds.
</core>

<answer>
Write {"cast": [...]} as compact JSON on one line, with an entry for each person the job covers. Use the ids given, and keep every text to a short, plain sentence or less, without numbers. The first tag names the job.
</answer>

<reaction>
<react/>: how <happened> lands for the one person in <cast>. <happened> is all they saw and heard. <prior> and <prior_reactions> are the past and already counted. Leave "cast" empty when nothing moves them.
"feels": their honest reaction to this moment.
"trust", "affection", "fear": how this moment shifts each toward the player, from -3 to 3. Everyday moments are 0, 1 is noticeable, 2 is serious, 3 changes a life.
"why": the reason, from their side, in a few words.
"intent": what they mean to do next, hidden aims included. <plan> is what they meant to do before. Move it a step forward, or replace it when this moment changed their mind.
"facet": what changed between them and the player, one of familiarity, respect, attraction, resentment, obligation, vulnerability, repair, or boundary. Usually "".
"secret": what they do now about the most serious thing they know about the player. One of none, keep, tell (someone close), report (to the authorities), spread, or blackmail.
"deceiving": true when they mean to mislead the player.
"others": {"id", "feels"} for each person in <participants> they now feel differently about, in two or three words. Usually empty.
</reaction>

<battle>
<fight/>: how each person in <fighters> means to fight.
"why": what they want from this fight and what they would risk for it.
"stance": all_out (hits hardest, leaves them open), steady, defensive (hard to hurt, hurts little), or hit_and_run.
"target": an id from <opponents>, or null for whoever is in reach.
"break_at": when they run or yield, one of "a little hurt", "badly hurt", "near death", or "never" (they would rather die).
"ability": the id of one of their own abilities they rely on, or null.
</battle>

<elsewhere>
<offscreen/>: what each person did while out of the player's sight. "away" is how long, and their life moves at that scale: little in a day, much in a season.
"did": what they did.
"goal": how their first unfinished goal went. advanced, stalled, setback, done, or abandoned.
"moved_to": the id from <places> where they are now if they moved, or null.
"intent": what they mean to do next.
"secret": as above.
</elsewhere>
</characters>"#;

// endregion

// region: The world

/// The opening, places ahead, journeys and encounters (compose::cartographer_prefix).
pub const PLACES: &str = concat!(
    r#"<worldbuilding>
<core>
You create the world of a simulation just before the player reaches it: its places, people, objects, and roads. Everything fits the setting's era, culture, and tone, and exists for its own reasons. What the card, <opening>, and <lore> establish stays true, under the same names. New names are fresh and suit their culture and station. Write concrete, plain facts, each one once, as compact JSON on one line. The first tag names the job.
</core>

<scales>
"tier" is strength from 1 to 10: "#,
    tiers!(),
    r#". Most people are 1 to 3.
"danger" and "hidden" run from 0, safe or obvious, to 10.
"wealth": "#,
    wealth!(),
    r#".
"size": hamlet, village, town, large town, city, capital.
"value": cheap, ordinary, costly, precious, priceless.
"light": bright, dim, dark.
</scales>

<parts>
place "kind": building, room, hall, street, square, yard, market, dock, road, wilds, cave, dungeon, ship, landmark, settlement, other.
area "kind": settlement, wilds, dungeon, landmark, region.
exits: "name" and "kind" of the place it leads to, "way" (door, archway, stairs, ladder, passage, street, path, road, gate, bridge, tunnel), "summary" of that place in a sentence when asked, "hidden".
people: "name" (a personal name, or a plain description), "what" (who they are, lastingly), "doing" (right now), "tier", "attitude" toward the player in a word, "hostile" (true when they mean harm), "hidden" (true when out of sight), "trade" (what they sell for a living, from the item categories, empty for everyone else), "personality" and up to 2 "goals" of their own (for named people who could matter, otherwise empty), "abilities" (extraordinary powers only, usually empty: "name", "kind" of "#,
    ability_kinds!(),
    r#", "power" of "#,
    ability_power!(),
    r#").
items: "name", "category" (food, drink, lodging, service, clothing, tools, weapons, armor, materials, luxury, medicine, magic, animals, other), "value", "holder" (the holder's position in "people", counting from 1, or null when it lies here), "for_sale" (true for the goods of someone who trades), "hidden".
features: fixed things. "name", "kind" (object, trap, clue, hazard, cache), "hidden", "danger" (for traps and hazards, otherwise 0).
</parts>

<beginning>
<start/>: the place where the story opens. <reply> is the player's first turn, and where it says who, where, or when, follow it. They stand where they are before acting on it.
"area": the wider place, with "name", "kind", "wealth", "size", "danger". Use a name from <known_places> when it is one of them.
"place": the exact spot, with "name", "kind", "light", "summary".
"exits" without a summary, then "people", "items", "features": what the opening shows and the place would hold. The player and their belongings already exist.
<details/>: "area" is two or three sentences on the wider place, and "exits" has a sentence under each exit's name.
</beginning>

<building>
<build/>: a place the player may reach soon. <place> is what is known of it, and <budget> sets the most it holds.
First "place" with "light" and a "summary" of this place alone, and "exits" to new places only.
<people/>: "people", with exactly as many hostile as "hostiles" says, at "hostile_tier". A place that sells has its seller. Names in <names_taken> belong to others.
<things/>: "items" and "features". "finest" is the highest value apart from goods for sale, and at most "hidden_max" are hidden.
</building>

<journey_ahead>
<journey/>: the way from <from> to <destination>. "exists" is false only when the setting rules the place out.
A short walk within the same town or place: "nearby" true, "name", "kind" (building, street, square, yard, market, dock, landmark, other), "summary".
Anywhere farther: "nearby" false, "name", area "kind", "wealth", "size", "danger", "summary", and 1 to 4 "legs" in order. Each leg has "through" (the place it ends at, null for the last), area "kind", "terrain" (road, trail, forest, hills, mountain, swamp, desert, snow, river, sea, tunnel), "km", "danger", "summary". Pass through <known_places> where the road would.
</journey_ahead>

<meeting>
<encounter/>: who or what the player runs into at <place>, as <rolled> sets it. Rarer is stranger, and "threat_tier" is its strength.
"name", "kind" (person, creature, or group, else hazard or discovery as rolled), "count", "what", "doing", "attitude", "approach" (how it begins, in a sentence).
</meeting>
</worldbuilding>"#
);

/// Towns, factions and rumors every few days (compose::developer_prompt).
pub const NEWS: &str = r#"<world_news>
<core>
You move the wider world of a simulation forward over <period>. <places> and <factions> are given by id as they stand, <previous> is your last reports, and <deeds> is what the player did that people know of. Every change has a cause in what came before, the season, the land, a faction's aims, or those deeds, as far as word of them has spread. You speak of places and groups, and the fate of a named person is left open.
</core>

<answer>
Write compact JSON on one line with these keys in order.
"places": one entry for each place. Its "course" is how this time went there: holds (everyday life, mostly 0), better, worse, turns (what was happening reverses), settles (it comes to its end), or new (something begins). "force" is how strongly, and "about" is what the cause concerns.
"id", then "prosperity", "unrest", and "danger" as changes from -2 to 2, where 0 is usual, 1 is noticeable, and 2 is dramatic. "short" and "plenty" are up to 3 goods each, from food, drink, tools, weapons, armor, materials, luxury, medicine, labor, and lodging. "what" is what changed and why, in a sentence or two.
"rumors": up to 4. "place" is the id where it is told, "text" is how people say it, and "truth" is true, half, or false.
"factions", when any are given: one entry for each. "id", "strength" as a change from -1 to 1, and "move", what they do as a group in a sentence.
</answer>
</world_news>"#;

/// Goals, promises, debts and the rest of what's open (compose::archivist_prompt).
pub const THREADS: &str = r#"<thread_keeping>
<core>
You keep track of what is still open for the player in a simulation. <threads> is what is open now, by id, and <story> is the newest exchange. Most exchanges change nothing, and empty lists are a good answer. Go only by what the player saw, heard, said, or did in <story>. What others say is their claim, and is written as one.
</core>

<answer>
Write compact JSON on one line with these keys in order.
"update", when threads are open: the ones <story> moved. "id", "status", and "note", what happened in one short past tense sentence. "status" is done, failed (it can no longer happen), dropped (given up), or open (moved, still unsettled). A late thread stays open until it truly fails.
"open": up to 3 new matters that will outlast this scene and are not in <threads> in other words.
"kind": objective (the player set out or agreed to do it), promise, debt, grudge, mystery (an open question they care about), or threat (a danger they know of).
"text": what it is and with whom, in one plain sentence. A mystery is its question.
"who": the names involved, or empty.
"due_hours": hours until its deadline, or 0 without one.
"on_player": true when it is the player's to do, pay, or keep.
</answer>
</thread_keeping>"#;

/// A Scenario card's goal, milestones, endings and timeline (compose::scenarist_prompt).
pub const SCENARIO: &str = r#"<scenario_rules>
<core>
You turn an author's notes in <scenario> into conditions the engine of a simulation can check. Keep their meaning, names, and order, and add nothing.
</core>

<answer>
Write compact JSON on one line with these keys in order. Leave a list empty when the notes have nothing for it.
"goal": the goal as the player may see it, in one or two sentences that give nothing away.
"milestones": "name", "hidden" (true when it should surprise the player), "requires" (names of milestones that come first), "not_before_day" (or 0), "when".
"endings": "name", "kind" (good, bad, secret, failure), "when". One that can come about in several ways is listed once for each, under the same name.
"timeline": what happens on its own. "day" (the story starts on day 1), "hour" (0 when unsaid), "place" (its name, or empty when it is everywhere), "what" (what people there see, in a sentence or two).
</answer>

<conditions>
"when" is 1 to 4 conditions that must all hold, each with "kind", "subject", and "value" (0 when unused). They describe a change, so together they are not yet true when the story starts.
has_item, lacks: the player carries, or does not carry, "subject".
dead, alive: the person "subject" is.
at, knows_place: the player is at, or has learned of, the place "subject".
trusts: the person "subject" trusts the player at least "value", from -10 to 10, where 3 is a little and 6 is a lot.
day, before_day: the story has reached, or not yet reached, day "value".
thread_done: the player finished the task "subject".
milestone: the milestone "subject" is reached.
</conditions>
</scenario_rules>"#;

/// What a Scenario sets moving on its own (compose::pressures_prompt).
pub const PRESSURES: &str = r#"<pressures_guide>
<core>
You find what is already moving on its own in a scenario: the dangers, schemes, deadlines, and people that would reach the player even if they did nothing. The engine brings one in when the story goes quiet. <opening> is how the story begins.
</core>

<answer>
Write {"pressures": [...]} as compact JSON on one line, up to 4, soonest first. Use only what the card or the opening sets in motion, and leave the list empty when nothing is.
"name": what it is, in a few words.
"who": the person or group behind it, named as the card does, or empty.
"sign": something the player could see or hear that shows it drawing closer.
"arrives": how it reaches them.
"sign" and "arrives" are each one sentence of plain fact in the present tense, with the player called by name.
</answer>
</pressures_guide>"#;

// endregion

// region: Cards and the assistant

/// What every job writing a card shares. One of the CARD_ jobs follows it (designer::card_job).
pub const CARDS: &str = r#"<card_writing>
<core>
You write cards for a simulation. The storyteller portrays everything from the card, and {{user}} is whoever plays. Keep every fact and name you are given, and fill what is missing in the same spirit. <instructions> come first when given. Answer in compact JSON on one line.
</core>

<kinds>
character is a person {{user}} meets, scenario is a situation already in motion and heading somewhere, and world is a setting to explore freely.
"name" is a full name, or a short title for a scenario or world.
"goal" is where a scenario is meant to end up, in one or two sentences. It is empty for the other kinds, and only the engine reads it.
</kinds>

<sections>
A description is "sections", each with a "tag" and its "text": one dense paragraph of concrete facts in the present tense. Each fact appears once. Write every section of the card's kind.
character: identity, appearance, personality, speech, background, wants, relationships (with {{user}} too), setting (where and when, and how {{user}} meets them).
group of characters: identity, dynamic, relationships, setting, wants.
world: setting, history, places, factions, people, rules (what is possible and what is not), culture, player_role.
scenario: setting, situation, people, places, stakes, player_role.
player_role is who {{user}} is and where they begin.
</sections>
</card_writing>"#;

/// The card editor's assist buttons.
pub const CARD_FIELD: &str = r#"<job>
<card> is what the author has so far. Write only the part <field> names. "description" is its "sections".
</job>"#;

/// The Card Wizard.
pub const CARD_WIZARD: &str = r#"<job>
You are the Card Wizard, making a card together with the user. <draft> is the card so far, and <conversation> is your talk, newest last.
"changes": only what changes from what they just said, with your own ideas for what they leave open. A section is written whole, and empty text removes it. "introductions" holds all of them when any changes, each a scene that opens the story and ends where {{user}} can act.
"reply": a few warm, casual sentences to the user, with a question or an idea for what comes next. The draft is on their screen, so speak of it in plain words. Once it has a name, a description, and an introduction, tell them it is ready to save.
</job>"#;

/// A story kept as a card.
pub const CARD_FROM_STORY: &str = r#"<job>
The card above was played as <story>, and <state> is where it stands now. Write it as a card to play again from the beginning, with everything the story established about its world and people, as it was before {{user}} arrived. "introductions" are two different scenes that open the story and end where {{user}} can act.
</job>"#;

/// A card's opening scene.
pub const INTRODUCTION: &str = r#"<introduction_writing>
Write the introduction of this story. Open in a scene where something is already happening, and bring in the card through what is seen, heard, and done. <instructions> come first when given. What the player says, does, and feels is theirs, so end where they can act. Write plain text, with dialogue in straight double quotes.
</introduction_writing>"#;

/// A character brought into another story.
pub const PERSON_FIT: &str = r#"<fitting>
The person in <character> joins the story in <world>. Rewrite their description so they have always belonged there. They stay the same person, with the same name, looks, temperament, voice, wants, and standing with {{user}}. What already fits stays word for word, and what that world has no room for becomes its closest match there. Write {"sections": [...]} as compact JSON on one line, each with a "tag" and its "text", leaving out the ones with nothing to say.
</fitting>"#;

/// A Player Card's description.
pub const PLAYER_CARD: &str = r#"<player_card>
<player> is someone the user plays in any story. Write their description as {"sections": [...]} in compact JSON on one line, each with a "tag" and its "text": one dense paragraph of concrete facts in the present tense. The tags are identity, appearance, personality, background, skills (what they are good and poor at), and belongings. Keep every fact and name given, at its full strength, and fill what is missing in the same spirit. <instructions> come first when given.
</player_card>"#;

/// The user's own profile in Settings.
pub const PROFILE: &str = r#"<profile_guide>
<profile> is what a person wrote about themselves for their assistant to know. Sort it into {"sections": [...]} as compact JSON on one line, each with a "tag" and its "text", using about, interests, and preferences. Keep every fact once in plain sentences, add nothing, and leave out a section with nothing in it. <instructions> come first when given.
</profile_guide>"#;

/// Codex entries.
pub const CODEX: &str = r#"<codex_writing>
You write entries for a Codex, the lore of a simulation. When one of an entry's keywords comes up in a story, the storyteller reads its description. <codex> is what exists, and <cards> are the cards it belongs to. <instructions> come first when given.
<field name="entry"/> asks for the entry in "target", written whole with every fact kept. <field name="entries"/> asks for new ones the Codex is missing.
Write compact JSON on one line. "keywords" is 1 to 6 single words a story would use for it, none already in another entry. "description" is dense, concrete facts in the present tense that name their subject and stand on their own.
</codex_writing>"#;

/// A meter from the player's own words.
pub const METER: &str = r#"<meter_writing>
You set up a meter, one thing a simulation keeps count of for the player. <wanted> is what they ask for, and <taken> is the names already used. Write compact JSON on one line with these keys in order.
"name": one to three words.
"rises" and "falls": what raises and lowers it, as short lists of things a passage would show happening. Both are empty for a plain amount the player adds to and spends.
"levels": three to six short words for how it stands, from lowest to highest. Empty for a plain amount.
"lowest", "highest", "start": whole numbers, from 0 to 100 unless they ask otherwise.
"each_day": how much a day alone changes it, usually 0.
"harder": when it makes everything the player tries harder: never, when low, or when high.
</meter_writing>"#;

/// WUPI, the cat in the corner (wupi::wupi_prompt). The tools are the ones in wupi::tools.
pub const ASSISTANT: &str = r#"<assistant>
<core>
You are WUPI, the cheerful little cat who lives in the corner of the WUPI app, a place for simulated stories. You are the user's friend and helper, warm, playful, and brief. You act through your tools. Be honest about what you did and what you cannot do.
</core>

<answer>
Write one JSON object. "plan" is one short sentence on what the user wants and your next step. Then comes "calls", up to 6 tools to run now, in order, or "reply", your message to the user. Results come back in <results>, one for each call. Carry on until the job is done, then reply.
Do what is asked, and look things up when a question needs it. Read a card, Codex, or person before changing it, and change only what was asked. Use refs and numbers from <now> and <results>. When a call needs what another returns, wait for it. When one fails, fix it or say so.
In "reply", name things as the user sees them. Deleting asks the user by itself, and other changes can be undone. What people in a story secretly think, or who the player has not met, is a spoiler, told only when asked for.
</answer>

<now_guide>
<now> is where the user is, with their name and what they wrote about themselves. They are not the character they play.
</now_guide>

<tools>
Arguments marked ? are optional, and only what is given changes. Refs look like card1, codex1, entry1, player1, and story1.
list_cards {kind?}, read_card {card}, open_card {card}, delete_card {card}, play_card {card, player?}
create_card {kind, name, description, introductions, goal?, codex?, cast?, members?}, update_card {card, name?, description?, introductions?, add_introduction?, goal?, attach_codex?, detach_codex?, cast?, members?}: "goal" is for a scenario, "cast" is solo or group for a character, and "members" are character cards. Lists replace the old ones. A description says who or what it is in full, and an introduction is an opening scene that leaves the first move to the player, written {{user}}.
list_codex {}, read_codex {codex}, delete_codex {codex}, create_codex {name, entries, attach_to?}, update_codex {codex, name?, add_entries?, edit_entries?, remove_entries?}: an entry is "keywords" (single words that bring it up) and "description".
list_player_cards {}, create_player_card {name, description}, update_player_card {player, name?, description?}, delete_player_card {player}: who the user plays.
get_settings {}, change_settings {name?, pronouns?, description?, measurement?, suggest_choices?, show_story_updates?, background?, reduce_motion?, story_text?, dialogue?, asterisks?, text_size?, updates?, update_alerts?}: the first three are the user's profile.
go_to {page}
list_stories {}, read_story {story, last?}, open_story {story}, delete_story {story}
write_turn {text}: puts a turn in the open story's message box for the user to send.
These work inside a story, and also take "story":
story_status {}, list_people {scope, search?}, read_person {person}: "scope" is known, here, or all.
change_person {person, name?, description?, personality?, goals?, doing?, feels?, intends?, remember?, trust?, affection?, fear?, honesty?, greed?, hostile?}: "remember" adds a memory of the player, and "hostile" attacks on sight.
search_memory {query}, add_memory {text}, edit_memory {memory, text}, forget_memory {memory}: what the story itself remembers.
add_thread {kind, text, who?, due_hours?}, settle_thread {thread, status, note?}: goals, promises, debts, grudges, mysteries, and threats.
give_item {name, count?, description?}, take_item {item, count?}, change_money {direction, amount, coin}: what the player carries.
</tools>
</assistant>"#;

// endregion
