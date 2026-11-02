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
    detail       TEXT NOT NULL DEFAULT ''      -- who or what they are, in a sentence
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
    updated_at   INTEGER NOT NULL DEFAULT 0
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
    detail       TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS items_owner ON items(owner_id);
CREATE INDEX IF NOT EXISTS items_location ON items(location_id);

/* What people can do. Skills shift checks a little (+1 strong, -1 weak, room to grow); abilities
   are special things a character can do, like magic. Abilities cost nothing: how they turn out
   depends on the state the character is in. */

CREATE TABLE IF NOT EXISTS skills (
    entity_id  INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    skill      TEXT NOT NULL,
    level      INTEGER NOT NULL,
    PRIMARY KEY (entity_id, skill)
);

CREATE TABLE IF NOT EXISTS abilities (
    id         INTEGER PRIMARY KEY,
    entity_id  INTEGER NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    detail     TEXT NOT NULL DEFAULT ''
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
    condition    TEXT NOT NULL DEFAULT 'sound'
);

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
