-- WUPI world state, one file per story. Everything true in the story lives here.
-- Times are world minutes since the story began. Money is in base units (the smallest coin).

CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

/* Map: nested places (region > settlement > district > building > room, plus wilds, dungeons,
   waypoints) joined by routes. Doors and passages inside a building are routes too. */

CREATE TABLE IF NOT EXISTS factions (
    id        INTEGER PRIMARY KEY,
    name      TEXT NOT NULL,
    kind      TEXT NOT NULL,                   -- bandits, monsters, beasts, guild, kingdom, cult, ...
    strength  INTEGER NOT NULL DEFAULT 1,      -- 1..10
    hostile   INTEGER NOT NULL DEFAULT 0,
    region_id INTEGER
);

CREATE TABLE IF NOT EXISTS locations (
    id          INTEGER PRIMARY KEY,
    parent_id   INTEGER REFERENCES locations(id),
    kind        TEXT NOT NULL,                 -- region, settlement, district, building, room, wilds, dungeon, landmark, waypoint
    name        TEXT NOT NULL,
    summary     TEXT NOT NULL DEFAULT '',
    danger      INTEGER NOT NULL DEFAULT 0,    -- 0 safe .. 10 deadly
    origin      TEXT NOT NULL DEFAULT 'generated', -- authored | generated
    visited     INTEGER NOT NULL DEFAULT 0,
    occupant    INTEGER REFERENCES factions(id),   -- who holds it now (bandits moved into the old dungeon)
    updated_at  INTEGER NOT NULL DEFAULT 0,    -- last world minute this place was simulated
    built       INTEGER NOT NULL DEFAULT 1,    -- 0: only a name so far; the Cartographer fills it before the player arrives
    light       TEXT NOT NULL DEFAULT ''       -- bright, dim, dark
);
CREATE INDEX IF NOT EXISTS locations_parent ON locations(parent_id);

CREATE TABLE IF NOT EXISTS routes (
    id           INTEGER PRIMARY KEY,
    a            INTEGER NOT NULL REFERENCES locations(id),
    b            INTEGER NOT NULL REFERENCES locations(id),
    terrain      TEXT NOT NULL,                -- road, trail, forest, hills, mountain, swamp, desert, snow, river, sea, tunnel, door, passage, air
    distance_km  REAL NOT NULL,
    danger       INTEGER NOT NULL DEFAULT 0,
    concealment  INTEGER NOT NULL DEFAULT 0,   -- 0 obvious, higher = secret passage that must be found
    requires     TEXT,                         -- e.g. climbing, swimming, or an item type name
    one_way      INTEGER NOT NULL DEFAULT 0,   -- only a -> b
    blocked      INTEGER NOT NULL DEFAULT 0,
    waypoint_id  INTEGER REFERENCES locations(id) -- where you stand if something happens partway
);
CREATE INDEX IF NOT EXISTS routes_a ON routes(a);
CREATE INDEX IF NOT EXISTS routes_b ON routes(b);

/* People and creatures. Numbers here are never shown to the player, only their states. */

CREATE TABLE IF NOT EXISTS entities (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL,                -- player, npc, creature, group
    name         TEXT NOT NULL,
    location_id  INTEGER REFERENCES locations(id),
    tier         INTEGER NOT NULL DEFAULT 1,   -- power 1 (village kid) .. 10 (ancient dragon)
    health       INTEGER NOT NULL DEFAULT 100,
    stamina      INTEGER NOT NULL DEFAULT 100,
    alive        INTEGER NOT NULL DEFAULT 1,
    hostile      INTEGER NOT NULL DEFAULT 0,
    aware        INTEGER NOT NULL DEFAULT 0,   -- has noticed the player
    stealth      INTEGER NOT NULL DEFAULT 0,
    perception   INTEGER NOT NULL DEFAULT 0,
    wits         INTEGER NOT NULL DEFAULT 0,   -- how hard to fool or outthink
    important    INTEGER NOT NULL DEFAULT 0,   -- gets a mind and offscreen life
    faction_id   INTEGER REFERENCES factions(id),
    count        INTEGER NOT NULL DEFAULT 1,   -- groups: how many
    created_at   INTEGER NOT NULL DEFAULT 0,
    detail       TEXT NOT NULL DEFAULT '',     -- who or what they are, in a sentence
    tended       INTEGER NOT NULL DEFAULT 0,   -- wounds cleaned and bound since last hurt (body.rs)
    heal_carry   REAL NOT NULL DEFAULT 0,      -- healing and rest not yet a whole point
    rest_carry   REAL NOT NULL DEFAULT 0,
    hardship     REAL NOT NULL DEFAULT 0       -- real danger survived, toward the next tier (growth.rs)
);
CREATE INDEX IF NOT EXISTS entities_location ON entities(location_id);

CREATE TABLE IF NOT EXISTS npc_minds (
    entity_id    INTEGER PRIMARY KEY REFERENCES entities(id) ON DELETE CASCADE,
    personality  TEXT NOT NULL DEFAULT '',
    goals        TEXT NOT NULL DEFAULT '[]',   -- JSON list, short and long term
    activity     TEXT NOT NULL DEFAULT '',     -- what they are doing right now
    thoughts     TEXT NOT NULL DEFAULT '',
    attitude     TEXT NOT NULL DEFAULT 'neutral', -- toward the player, as a word
    honesty      INTEGER NOT NULL DEFAULT 50,  -- 0 liar .. 100 saint
    greed        INTEGER NOT NULL DEFAULT 50,  -- 0 generous .. 100 grasping
    home_id      INTEGER REFERENCES locations(id),
    updated_at   INTEGER NOT NULL DEFAULT 0,
    -- Hidden feelings toward the player, -10..10 (fear 0..10). Only ever shown as words.
    trust        INTEGER NOT NULL DEFAULT 0,
    affection    INTEGER NOT NULL DEFAULT 0,
    fear         INTEGER NOT NULL DEFAULT 0,
    intent       TEXT NOT NULL DEFAULT '',     -- what they mean to do next, hidden aims included
    deceiving    INTEGER NOT NULL DEFAULT 0,   -- means to lie to or mislead the player right now
    fight        TEXT NOT NULL DEFAULT '',     -- JSON: the Performer's plan for the current fight
    bond         TEXT NOT NULL DEFAULT ''      -- what the cards made them to the player (minds::BONDS), once given
);
/* What each person remembers about the player, one line per moment worth remembering. */
CREATE TABLE IF NOT EXISTS npc_memories (
    id           INTEGER PRIMARY KEY,
    entity_id    INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    at           INTEGER NOT NULL,
    source_turn  TEXT,
    text         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS npc_memories_entity ON npc_memories(entity_id);
CREATE INDEX IF NOT EXISTS npc_memory_turn ON npc_memories(source_turn, entity_id) WHERE source_turn IS NOT NULL;

/* Facts and beliefs (knowledge.rs): what happened, and who knows it. */
CREATE TABLE IF NOT EXISTS facts (
    id           INTEGER PRIMARY KEY,
    at           INTEGER NOT NULL,
    kind         TEXT NOT NULL,                -- theft, assault, killing, brawl, deceit, threat, claim, deed
    summary      TEXT NOT NULL,                -- one line, as it really happened (or as claimed)
    actor_id     INTEGER REFERENCES entities(id) ON DELETE SET NULL,
    victim_id    INTEGER REFERENCES entities(id) ON DELETE SET NULL,
    location_id  INTEGER REFERENCES locations(id) ON DELETE SET NULL,
    publicity    TEXT NOT NULL DEFAULT 'private', -- private, public
    juice        INTEGER NOT NULL DEFAULT 1,   -- 1 dull .. 5 the talk of the town
    crime        INTEGER NOT NULL DEFAULT 0
);
-- What the player did (payback, the Developer's deeds) is looked up every turn.
CREATE INDEX IF NOT EXISTS facts_actor ON facts(actor_id);
CREATE TABLE IF NOT EXISTS beliefs (
    entity_id    INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    fact_id      INTEGER NOT NULL REFERENCES facts(id) ON DELETE CASCADE,
    how          TEXT NOT NULL,                -- saw, told
    confidence   INTEGER NOT NULL DEFAULT 100, -- 0..100
    at           INTEGER NOT NULL,
    from_id      INTEGER,
    source_turn  TEXT,
    acted        TEXT NOT NULL DEFAULT '',     -- kept, told, reported, spread, blackmail
    PRIMARY KEY (entity_id, fact_id)
);
-- Who knows a given fact (payback looks for the victim's own people among them).
CREATE INDEX IF NOT EXISTS beliefs_fact ON beliefs(fact_id);
CREATE INDEX IF NOT EXISTS beliefs_turn ON beliefs(source_turn, entity_id) WHERE source_turn IS NOT NULL;
/* Maintain search from the journaled base tables, including undo and variant restores. */
CREATE VIRTUAL TABLE IF NOT EXISTS npc_memory_fts USING fts5(text, content='npc_memories', content_rowid='id', tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS personal_i AFTER INSERT ON npc_memories BEGIN
    INSERT INTO npc_memory_fts(rowid,text) VALUES(new.id,new.text);
END;
CREATE TRIGGER IF NOT EXISTS personal_d AFTER DELETE ON npc_memories BEGIN
    INSERT INTO npc_memory_fts(npc_memory_fts,rowid,text) VALUES('delete',old.id,old.text);
END;
CREATE TRIGGER IF NOT EXISTS personal_u AFTER UPDATE OF text ON npc_memories WHEN new.text IS NOT old.text BEGIN
    INSERT INTO npc_memory_fts(npc_memory_fts,rowid,text) VALUES('delete',old.id,old.text);
    INSERT INTO npc_memory_fts(rowid,text) VALUES(new.id,new.text);
END;
CREATE VIRTUAL TABLE IF NOT EXISTS fact_fts USING fts5(summary, content='facts', content_rowid='id', tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS fact_i AFTER INSERT ON facts BEGIN
    INSERT INTO fact_fts(rowid,summary) VALUES(new.id,new.summary);
END;
CREATE TRIGGER IF NOT EXISTS fact_d AFTER DELETE ON facts BEGIN
    INSERT INTO fact_fts(fact_fts,rowid,summary) VALUES('delete',old.id,old.summary);
END;
CREATE TRIGGER IF NOT EXISTS fact_u AFTER UPDATE OF summary ON facts WHEN new.summary IS NOT old.summary BEGIN
    INSERT INTO fact_fts(fact_fts,rowid,summary) VALUES('delete',old.id,old.summary);
    INSERT INTO fact_fts(rowid,summary) VALUES(new.id,new.summary);
END;
/* What a whole town has heard, as a share of it. */
CREATE TABLE IF NOT EXISTS hearsay (
    location_id  INTEGER NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
    fact_id      INTEGER NOT NULL REFERENCES facts(id) ON DELETE CASCADE,
    reach        REAL NOT NULL,
    at           INTEGER NOT NULL,
    PRIMARY KEY (location_id, fact_id)
);
/* Who the law of a settlement is looking for, and why. */
CREATE TABLE IF NOT EXISTS wanted (
    location_id  INTEGER NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
    entity_id    INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    fact_id      INTEGER NOT NULL REFERENCES facts(id) ON DELETE CASCADE,
    at           INTEGER NOT NULL,
    PRIMARY KEY (location_id, entity_id, fact_id)
);

CREATE TABLE IF NOT EXISTS relationships (
    a      INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    b      INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    state  TEXT NOT NULL,                      -- friend, rival, owes a favor, ...
    PRIMARY KEY (a, b)
);

/* Items */

CREATE TABLE IF NOT EXISTS item_types (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE,
    category    TEXT NOT NULL,                 -- lodging, food, drink, service, labor, clothing, tools, weapons, armor, materials, luxury, magic, animals, property
    base_value  INTEGER NOT NULL,              -- in base units, at an ordinary (modest) town
    tier        INTEGER NOT NULL DEFAULT 0,    -- gear power for weapons and armor
    weight      REAL NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS items (
    id           INTEGER PRIMARY KEY,
    type_id      INTEGER REFERENCES item_types(id),
    name         TEXT NOT NULL,
    owner_id     INTEGER REFERENCES entities(id),
    location_id  INTEGER REFERENCES locations(id),   -- when lying somewhere instead of carried
    quantity     INTEGER NOT NULL DEFAULT 1,
    quality      INTEGER NOT NULL DEFAULT 50,  -- 0 junk .. 100 masterwork
    equipped     INTEGER NOT NULL DEFAULT 0,
    concealment  INTEGER NOT NULL DEFAULT 0,
    category     TEXT NOT NULL DEFAULT '',     -- for items without a type: what kind of goods
    value        INTEGER NOT NULL DEFAULT 0,   -- for items without a type: base value, like item_types.base_value
    tier         INTEGER NOT NULL DEFAULT 0,   -- for items without a type: gear power
    for_sale     INTEGER NOT NULL DEFAULT 0,   -- part of a vendor's stock
    detail       TEXT NOT NULL DEFAULT '',
    dropped_at   INTEGER                       -- left on a body or the ground: when (scavengers come for it, sim.rs)
);
CREATE INDEX IF NOT EXISTS items_owner ON items(owner_id);
CREATE INDEX IF NOT EXISTS items_location ON items(location_id);

/* What people can do. Skills have a hidden rank that grows with use and training (growth.rs);
   an ability's own rank is kept here too, as "ability:<id>". Abilities are special things a
   character can do, like magic. They cost nothing: how they turn out depends on the state the
   character is in, body and mood (resolve.rs). */
CREATE TABLE IF NOT EXISTS skills (
    entity_id     INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    skill         TEXT NOT NULL,
    level         INTEGER NOT NULL,            -- legacy: -1 weak, 0, 1 strong (rank replaces it)
    rank          INTEGER NOT NULL DEFAULT 1,  -- 0 untrained .. 5 master, shown only as a word
    practice      REAL NOT NULL DEFAULT 0,     -- toward the next rank
    practice_day  INTEGER NOT NULL DEFAULT 0,  -- story day of the last practice
    field_today   REAL NOT NULL DEFAULT 0,
    trained_today REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (entity_id, skill)
);

CREATE TABLE IF NOT EXISTS abilities (
    id         INTEGER PRIMARY KEY,
    entity_id  INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    detail     TEXT NOT NULL DEFAULT '',
    kind       TEXT NOT NULL DEFAULT 'other',   -- attack, defend, heal, move, sense, control, illusion, other
    fuel       TEXT NOT NULL DEFAULT '',        -- moods that strengthen it, comma separated
    power      TEXT NOT NULL DEFAULT 'moderate' -- minor, moderate, major, legendary
);
CREATE INDEX IF NOT EXISTS abilities_entity ON abilities(entity_id);

/* People who buy and sell. Their stock is the items they own marked for_sale. */
CREATE TABLE IF NOT EXISTS vendors (
    entity_id  INTEGER PRIMARY KEY REFERENCES entities(id) ON DELETE CASCADE,
    trades     TEXT NOT NULL DEFAULT '[]'      -- JSON list of categories they deal in
);

/* Fog of war: things in a place, and what the player knows. */

CREATE TABLE IF NOT EXISTS features (
    id           INTEGER PRIMARY KEY,
    location_id  INTEGER NOT NULL REFERENCES locations(id),
    kind         TEXT NOT NULL,                -- trap, secret_door, cache, clue, hazard, object, ...
    name         TEXT NOT NULL,
    detail       TEXT NOT NULL DEFAULT '',
    concealment  INTEGER NOT NULL DEFAULT 0,   -- 0 obvious
    danger       INTEGER NOT NULL DEFAULT 0,
    active       INTEGER NOT NULL DEFAULT 1    -- armed trap, unlooted cache
);
CREATE INDEX IF NOT EXISTS features_location ON features(location_id);

CREATE TABLE IF NOT EXISTS knowledge (
    subject     TEXT NOT NULL,                 -- location, route, feature, entity, item
    subject_id  INTEGER NOT NULL,
    state       TEXT NOT NULL,                 -- sensed (something is off), noticed, known
    since       INTEGER NOT NULL,
    PRIMARY KEY (subject, subject_id)
);

/* Economy */

CREATE TABLE IF NOT EXISTS settlements (
    location_id  INTEGER PRIMARY KEY REFERENCES locations(id),
    wealth       INTEGER NOT NULL DEFAULT 2,   -- 0 destitute .. 6 opulent
    size         INTEGER NOT NULL DEFAULT 2,   -- 0 hamlet .. 5 capital
    prosperity   REAL NOT NULL DEFAULT 1.0,    -- drifts with events
    unrest       INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS market (
    location_id  INTEGER NOT NULL REFERENCES locations(id),
    category     TEXT NOT NULL,
    supply       REAL NOT NULL DEFAULT 1.0,
    demand       REAL NOT NULL DEFAULT 1.0,
    PRIMARY KEY (location_id, category)
);

CREATE TABLE IF NOT EXISTS accounts (
    id          INTEGER PRIMARY KEY,           -- 0 is the world: money entering or leaving the economy
    owner_kind  TEXT NOT NULL,                 -- entity, holding, faction, world
    owner_id    INTEGER,
    name        TEXT NOT NULL
);
INSERT OR IGNORE INTO accounts (id, owner_kind, owner_id, name) VALUES (0, 'world', NULL, 'World');

CREATE TABLE IF NOT EXISTS ledger (
    id            INTEGER PRIMARY KEY,
    at            INTEGER NOT NULL,
    turn          TEXT NOT NULL DEFAULT '',
    from_account  INTEGER NOT NULL REFERENCES accounts(id),
    to_account    INTEGER NOT NULL REFERENCES accounts(id),
    amount        INTEGER NOT NULL CHECK (amount > 0),
    memo          TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS ledger_from ON ledger(from_account);
CREATE INDEX IF NOT EXISTS ledger_to ON ledger(to_account);

CREATE TABLE IF NOT EXISTS holdings (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL,                -- property, business, land, ship, settlement
    name         TEXT NOT NULL,
    location_id  INTEGER REFERENCES locations(id),
    owner_id     INTEGER REFERENCES entities(id),
    account_id   INTEGER REFERENCES accounts(id),
    value        INTEGER NOT NULL DEFAULT 0,
    income       INTEGER NOT NULL DEFAULT 0,   -- per day at normal prosperity
    upkeep       INTEGER NOT NULL DEFAULT 0,   -- per day
    condition    TEXT NOT NULL DEFAULT 'sound',
    -- Running it (holdings.rs): size, how it prices or taxes, its name among customers, when
    -- it was last run, who rents it, and the last stretch's takings and costs.
    level        INTEGER NOT NULL DEFAULT 1,   -- 1..5
    policy       TEXT NOT NULL DEFAULT 'fair', -- businesses: cheap, fair, dear; settlements: low, fair, high, crushing
    reputation   REAL NOT NULL DEFAULT 5,      -- 0..10
    updated_at   INTEGER NOT NULL DEFAULT 0,
    tenant_id    INTEGER REFERENCES entities(id),
    rent         INTEGER NOT NULL DEFAULT 0,   -- per day, paid by the tenant to the owner
    recent       TEXT NOT NULL DEFAULT '{}'    -- JSON: takings, costs, days, trouble
);

/* People traveling with the player (party.rs): companions out of loyalty, hirelings for pay. */
CREATE TABLE IF NOT EXISTS party (
    entity_id    INTEGER PRIMARY KEY REFERENCES entities(id) ON DELETE CASCADE,
    role         TEXT NOT NULL DEFAULT 'companion', -- companion, hireling
    wage         INTEGER NOT NULL DEFAULT 0,   -- per day, hirelings
    paid_until   INTEGER NOT NULL DEFAULT 0,   -- world minute their wages cover
    status       TEXT NOT NULL DEFAULT 'with', -- with (follows the player), waiting (stays put), away (on an errand)
    joined_at    INTEGER NOT NULL,
    task         TEXT NOT NULL DEFAULT ''      -- what a hireling was taken on for
);

/* Tasks anyone is sent or hired to do (errands.rs). Rust sets when they're due and rolls how
   it went when they are, by how suited the one sent is. */
CREATE TABLE IF NOT EXISTS errands (
    id             INTEGER PRIMARY KEY,
    agent_id       INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    kind           TEXT NOT NULL,              -- deliver, fetch, scout, spy, find, persuade, fight, guard, steal, other
    task           TEXT NOT NULL,
    target_loc     INTEGER REFERENCES locations(id),
    target_entity  INTEGER REFERENCES entities(id),
    item_id        INTEGER REFERENCES items(id),
    return_to      INTEGER REFERENCES locations(id),
    sent_at        INTEGER NOT NULL,
    due_at         INTEGER NOT NULL,
    fee            INTEGER NOT NULL DEFAULT 0,
    status         TEXT NOT NULL DEFAULT 'out', -- out, back, held (captives.rs), lost, absconded
    degree         TEXT NOT NULL DEFAULT '',
    report         TEXT NOT NULL DEFAULT '',
    told           INTEGER NOT NULL DEFAULT 0,
    overdue_told   INTEGER NOT NULL DEFAULT 0
);

/* Who works for whom (work.rs): the player's jobs, and staff at holdings. */
CREATE TABLE IF NOT EXISTS jobs (
    id           INTEGER PRIMARY KEY,
    worker_id    INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    employer_id  INTEGER REFERENCES entities(id) ON DELETE SET NULL,
    holding_id   INTEGER REFERENCES holdings(id) ON DELETE CASCADE,
    role         TEXT NOT NULL,                -- worker, manager, guard, laborer, ...
    skill        TEXT NOT NULL DEFAULT '',
    wage         INTEGER NOT NULL DEFAULT 0,   -- per day
    since        INTEGER NOT NULL,
    status       TEXT NOT NULL DEFAULT 'active', -- active, quit, fired
    unpaid       INTEGER NOT NULL DEFAULT 0    -- days owed
);
CREATE INDEX IF NOT EXISTS jobs_holding ON jobs(holding_id);

/* Offscreen world */

CREATE TABLE IF NOT EXISTS projects (
    id           INTEGER PRIMARY KEY,
    kind         TEXT NOT NULL,                -- build, repair, research, craft, journey, scheme
    name         TEXT NOT NULL,
    location_id  INTEGER REFERENCES locations(id),
    owner_id     INTEGER REFERENCES entities(id),
    progress     REAL NOT NULL DEFAULT 0,      -- worker days done
    work_needed  REAL NOT NULL,                -- worker days total
    workers      INTEGER NOT NULL DEFAULT 1,
    status       TEXT NOT NULL DEFAULT 'active', -- active, done, stalled, abandoned
    result       TEXT NOT NULL DEFAULT '{}',   -- JSON: what exists once it's done
    updated_at   INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS events (
    id           INTEGER PRIMARY KEY,
    at           INTEGER NOT NULL,
    turn         TEXT NOT NULL DEFAULT '',
    kind         TEXT NOT NULL,
    location_id  INTEGER REFERENCES locations(id),
    data         TEXT NOT NULL DEFAULT '{}',
    seen         INTEGER NOT NULL DEFAULT 0    -- surfaced to the player yet
);
CREATE INDEX IF NOT EXISTS events_location ON events(location_id, seen);

/* Referee: every roll, so a reroll of the prose never rerolls the dice. */

CREATE TABLE IF NOT EXISTS rolls (
    id       INTEGER PRIMARY KEY,
    turn     TEXT NOT NULL,
    key      TEXT NOT NULL,
    at       INTEGER NOT NULL,
    chance   REAL NOT NULL,
    roll     REAL NOT NULL,
    degree   TEXT NOT NULL,
    UNIQUE (turn, key)
);

/* Undo: triggers on every story table write the SQL that reverses each change, tagged with the
   turn (message id) that made it. See undo.rs. */

CREATE TABLE IF NOT EXISTS undo_state (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    turn     TEXT,                              -- NULL = not journaling
    variant  TEXT NOT NULL DEFAULT ''           -- which version of a rerolled message
);
INSERT OR IGNORE INTO undo_state (id, turn) VALUES (1, NULL);

CREATE TABLE IF NOT EXISTS undo_log (
    seq      INTEGER PRIMARY KEY,
    turn     TEXT NOT NULL,
    variant  TEXT NOT NULL DEFAULT '',
    sql      TEXT NOT NULL,                     -- reverses the change
    redo     TEXT NOT NULL DEFAULT ''           -- makes the change again
);
CREATE INDEX IF NOT EXISTS undo_log_turn ON undo_log(turn);

/* Changes of reroll versions that aren't on screen, kept so cycling back restores them
   instantly instead of redoing the work. */
CREATE TABLE IF NOT EXISTS undo_stash (
    id       INTEGER PRIMARY KEY,
    turn     TEXT NOT NULL,
    variant  TEXT NOT NULL,
    ord      INTEGER NOT NULL,
    sql      TEXT NOT NULL,
    redo     TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS undo_stash_turn ON undo_stash(turn, variant);

/* Major moments (entering a boss chamber, a fight starting). Try Again rewinds to just before
   the latest one. Journaled like everything else, so deleting the turn removes it. */
CREATE TABLE IF NOT EXISTS checkpoints (
    id      INTEGER PRIMARY KEY,
    turn    TEXT NOT NULL,
    reason  TEXT NOT NULL,
    at      INTEGER NOT NULL
);

/* Memory: keyword search (FTS5) + meaning search (sqlite-vec), merged with RRF. */

CREATE TABLE IF NOT EXISTS memories (
    id           INTEGER PRIMARY KEY,
    at           INTEGER NOT NULL,
    turn         TEXT NOT NULL DEFAULT '',
    kind         TEXT NOT NULL,                -- turn, scene, fact
    text         TEXT NOT NULL,
    importance   INTEGER NOT NULL DEFAULT 1,
    location_id  INTEGER REFERENCES locations(id),
    UNIQUE (turn, kind)
);
CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(text, content='memories', content_rowid='id', tokenize='porter unicode61');
CREATE VIRTUAL TABLE IF NOT EXISTS memories_vec USING vec0(embedding float[768] distance_metric=cosine);

/* Derived passages can be rebuilt. Their provenance and the player's corrections cannot.
   A negative time means no original timestamp was available in the imported transcript. */
CREATE TABLE IF NOT EXISTS memory_sources (
    turn TEXT PRIMARY KEY,
    revision TEXT NOT NULL,
    at INTEGER NOT NULL,
    place TEXT,
    ready INTEGER NOT NULL DEFAULT 1
);
INSERT OR IGNORE INTO memory_sources(turn, revision, at, place)
    SELECT m.turn, '', MIN(m.at), l.name FROM memories m LEFT JOIN locations l ON l.id=m.location_id
    WHERE m.kind='turn' OR m.kind LIKE 'turn.%' GROUP BY m.turn;
CREATE TABLE IF NOT EXISTS memory_edits (
    turn TEXT NOT NULL,
    revision TEXT NOT NULL,
    kind TEXT NOT NULL,
    replacement TEXT, /* NULL means forgotten */
    PRIMARY KEY(turn, revision, kind)
);
/* References handed to the assistant must never start pointing to another passage. */
CREATE TABLE IF NOT EXISTS memory_sequence (singleton INTEGER PRIMARY KEY CHECK(singleton=1), last_id INTEGER NOT NULL);
INSERT OR IGNORE INTO memory_sequence SELECT 1, COALESCE(MAX(id),0) FROM memories;
CREATE TABLE IF NOT EXISTS memory_pending (id INTEGER PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE);
INSERT OR IGNORE INTO memory_pending SELECT id FROM memories WHERE id NOT IN (SELECT rowid FROM memories_vec);
CREATE TABLE IF NOT EXISTS memory_encoder (singleton INTEGER PRIMARY KEY CHECK(singleton=1), model TEXT NOT NULL);

/* Codex search: the story's Codex entries, indexed the same way as memory. A copy of the card's
   Codex kept in step every turn; `embedded` marks rows whose vector is in codex_vec. */
CREATE TABLE IF NOT EXISTS codex (
    id           INTEGER PRIMARY KEY,
    entry        TEXT NOT NULL UNIQUE,         -- the entry's id on the card
    keywords     TEXT NOT NULL,                -- joined with ", "
    description  TEXT NOT NULL,
    embedded     INTEGER NOT NULL DEFAULT 0
);
CREATE VIRTUAL TABLE IF NOT EXISTS codex_fts USING fts5(keywords, description, content='codex', content_rowid='id', tokenize='porter unicode61');
CREATE VIRTUAL TABLE IF NOT EXISTS codex_vec USING vec0(embedding float[768] distance_metric=cosine);

-- What the story is carrying: objectives, promises, debts, grudges, mysteries, threats (threads.rs).
CREATE TABLE IF NOT EXISTS threads (
    id          INTEGER PRIMARY KEY,
    kind        TEXT NOT NULL,
    text        TEXT NOT NULL,
    who         TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL DEFAULT 'open',
    note        TEXT NOT NULL DEFAULT '',
    due_at      INTEGER,
    overdue     INTEGER NOT NULL DEFAULT 0,
    opened_at   INTEGER NOT NULL,
    closed_at   INTEGER,
    rev         INTEGER NOT NULL DEFAULT 0,
    opened_rev  INTEGER NOT NULL DEFAULT 0,
    on_player   INTEGER NOT NULL DEFAULT 1,  -- it's the player character who has to do or pay it
    penalized   INTEGER NOT NULL DEFAULT 0   -- trust already lost over a missed deadline
);
CREATE INDEX IF NOT EXISTS threads_status ON threads(status);

/* What's affecting a body beyond its wounds (effects.rs): poison, sickness, drink, curses,
   blessings, wards, infection, lasting injuries. Times are absolute; NULL until lasts until cured. */
CREATE TABLE IF NOT EXISTS effects (
    id         INTEGER PRIMARY KEY,
    entity_id  INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    kind       TEXT NOT NULL,
    strength   REAL NOT NULL DEFAULT 0,     -- added to every check and fight
    harm       REAL NOT NULL DEFAULT 0,     -- health lost per hour
    since      INTEGER NOT NULL,
    until      INTEGER,
    carry      REAL NOT NULL DEFAULT 0,
    lasting    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS effects_entity ON effects(entity_id);

-- Story events are append-only inside a turn. Undo removes them and restores the previous view.
CREATE TABLE IF NOT EXISTS episodes (
 id INTEGER PRIMARY KEY, turn TEXT NOT NULL, variant TEXT NOT NULL,
 at INTEGER NOT NULL, place INTEGER, actor INTEGER NOT NULL, kind TEXT NOT NULL,
 subject TEXT NOT NULL, detail TEXT NOT NULL, visible INTEGER NOT NULL, until_at INTEGER
);
CREATE INDEX IF NOT EXISTS episode_actor ON episodes(actor,kind,subject,id);
CREATE INDEX IF NOT EXISTS episode_active ON episodes(kind,until_at,actor) WHERE until_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS episode_latest ON episodes(actor,kind,id);
CREATE INDEX IF NOT EXISTS episode_visible ON episodes(id) WHERE visible=1;
CREATE INDEX IF NOT EXISTS episode_place ON episodes(place,visible,id);
CREATE INDEX IF NOT EXISTS episode_turn ON episodes(turn,kind);
CREATE INDEX IF NOT EXISTS episode_kind ON episodes(kind,id);
CREATE TABLE IF NOT EXISTS personal_vectors (
 memory_id INTEGER PRIMARY KEY, embedding BLOB NOT NULL
);
-- The idle worker reads only backlog, including on a long established save.
CREATE TABLE IF NOT EXISTS personal_pending (memory_id INTEGER PRIMARY KEY);
INSERT OR IGNORE INTO personal_pending SELECT id FROM npc_memories WHERE
 (text LIKE 'Heard % say (%claim):%' OR text LIKE 'Witnessed:%')
 AND NOT EXISTS(SELECT 1 FROM personal_vectors WHERE memory_id=npc_memories.id);
CREATE TRIGGER IF NOT EXISTS queue_personal AFTER INSERT ON npc_memories
 WHEN NEW.text LIKE 'Heard % say (%claim):%' OR NEW.text LIKE 'Witnessed:%' BEGIN
 INSERT OR IGNORE INTO personal_pending VALUES(NEW.id);
END;
CREATE TRIGGER IF NOT EXISTS indexed_personal AFTER INSERT ON personal_vectors BEGIN
 DELETE FROM personal_pending WHERE memory_id=NEW.memory_id;
END;
CREATE TRIGGER IF NOT EXISTS reindex_personal AFTER DELETE ON personal_vectors BEGIN
 INSERT OR IGNORE INTO personal_pending SELECT id FROM npc_memories WHERE id=OLD.memory_id
 AND (text LIKE 'Heard % say (%claim):%' OR text LIKE 'Witnessed:%');
END;
-- Derived rows never survive a deletion, revision, or a reused row id.
CREATE TRIGGER IF NOT EXISTS drop_personal_vector AFTER DELETE ON npc_memories BEGIN
 DELETE FROM personal_vectors WHERE memory_id=OLD.id;
 DELETE FROM personal_pending WHERE memory_id=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS change_personal_vector AFTER UPDATE OF text,entity_id ON npc_memories BEGIN
 DELETE FROM personal_vectors WHERE memory_id=OLD.id;
 DELETE FROM personal_pending WHERE memory_id=OLD.id;
 INSERT OR IGNORE INTO personal_pending SELECT NEW.id WHERE NEW.text LIKE 'Heard % say (%claim):%' OR NEW.text LIKE 'Witnessed:%';
END;
CREATE TABLE IF NOT EXISTS story_settings (id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL, options TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS evidence_notes (
 id INTEGER PRIMARY KEY, owner INTEGER NOT NULL, source TEXT NOT NULL, original TEXT NOT NULL,
 correction TEXT NOT NULL, UNIQUE(owner,source,original)
);
