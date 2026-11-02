//! Building the world. The Crafter and the Cartographer propose; this module checks and caps every
//! part of the proposal and writes it.
//!
//! - Character sheets (Crafter): tier, skills, gear, abilities and starting money.
//! - Places (Cartographer): the starting scene from the story's opening, then each place one step
//!   ahead of the player, built before they get there. Until then a place is only a name and the
//!   way to it (built = 0). Everything in a place exists before it's seen, and the fog decides
//!   what the player notices.
//! - Journeys: a far destination and the legs of the road to it. Travel walks them hour by hour.
//! - Encounters: who or what stops a journey, at the strength the referee rolled.

use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

use super::clock;
use super::economy::{WEALTH, WORLD_ACCOUNT};
use super::fog::{KNOWN, SENSED};
use super::map::{Encounter, Method, Nature};
use super::referee::{condition, Referee};
use super::{err, Result, World};

pub const SKILLS: [&str; 20] = [
    "melee", "archery", "athletics", "acrobatics", "stealth", "perception", "insight", "persuasion", "deception", "intimidation", "lockpicking",
    "sleight of hand", "survival", "medicine", "lore", "crafting", "riding", "sailing", "swimming", "magic",
];
pub const CATEGORIES: [&str; 14] =
    ["food", "drink", "lodging", "service", "clothing", "tools", "weapons", "armor", "materials", "luxury", "medicine", "magic", "animals", "other"];
pub const VALUES: [&str; 5] = ["cheap", "ordinary", "costly", "precious", "priceless"];
pub const QUALITY: [&str; 4] = ["crude", "ordinary", "fine", "masterwork"];
pub const GEAR_KINDS: [&str; 6] = ["weapon", "armor", "shield", "tool", "clothing", "other"];
pub const AREA_KINDS: [&str; 5] = ["settlement", "wilds", "dungeon", "landmark", "region"];
pub const PLACE_KINDS: [&str; 16] =
    ["building", "room", "hall", "street", "square", "yard", "market", "dock", "road", "wilds", "cave", "dungeon", "ship", "landmark", "settlement", "other"];
pub const SIZES: [&str; 6] = ["hamlet", "village", "town", "large town", "city", "capital"];
pub const WAYS: [&str; 11] = ["door", "archway", "stairs", "ladder", "passage", "street", "path", "road", "gate", "bridge", "tunnel"];
pub const FEATURE_KINDS: [&str; 5] = ["object", "trap", "clue", "hazard", "cache"];
pub const TERRAIN: [&str; 11] = ["road", "trail", "forest", "hills", "mountain", "swamp", "desert", "snow", "river", "sea", "tunnel"];

/* Small helpers */

fn pick<'a>(list: &[&'a str], v: &str, fallback: &'a str) -> &'a str {
    let v = v.trim().to_lowercase();
    list.iter().find(|x| **x == v).copied().unwrap_or(fallback)
}

fn clean(s: &str, max: usize) -> String {
    let t: String = s.trim().chars().filter(|c| !c.is_control()).collect();
    if t.chars().count() > max { t.chars().take(max).collect::<String>().trim_end().to_string() } else { t }
}

/// Lowercase words only, without a leading "the", for matching names loosely.
pub fn simplify(s: &str) -> String {
    let s: String = s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    let words: Vec<&str> = s.split_whitespace().collect();
    let words = if words.first() == Some(&"the") { &words[1..] } else { &words[..] };
    words.join(" ")
}

/// A category's base value in base units at an ordinary town, before quality.
fn category_base(category: &str) -> i64 {
    match category {
        "food" => 8,
        "drink" => 4,
        "lodging" => 50,
        "service" => 30,
        "clothing" => 150,
        "tools" => 120,
        "weapons" => 1500,
        "armor" => 2500,
        "materials" => 60,
        "luxury" => 800,
        "medicine" => 200,
        "magic" => 5000,
        "animals" => 3000,
        _ => 50,
    }
}

pub fn base_value(category: &str, value: &str) -> i64 {
    let m = match value {
        "cheap" => 0.3,
        "costly" => 4.0,
        "precious" => 20.0,
        "priceless" => 100.0,
        _ => 1.0,
    };
    ((category_base(category) as f64) * m).round().max(1.0) as i64
}

fn quality_number(q: &str) -> i32 {
    match q {
        "crude" => 25,
        "fine" => 75,
        "masterwork" => 95,
        _ => 50,
    }
}

/// Everyday things people buy by name, for when the player asks for something nobody listed.
pub fn guess_category(name: &str) -> Option<&'static str> {
    let n = name.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| n.split(|c: char| !c.is_alphanumeric()).any(|word| word == *x));
    if has(&["ale", "beer", "wine", "mead", "cider", "whisky", "whiskey", "rum", "drink", "drinks", "pint", "mug", "cup", "tea", "coffee", "grog", "brandy", "gin", "vodka", "sake"]) {
        Some("drink")
    } else if has(&["bread", "meal", "stew", "food", "soup", "pie", "cheese", "meat", "fish", "apple", "supper", "breakfast", "dinner", "lunch", "loaf", "rations", "porridge"]) {
        Some("food")
    } else if has(&["room", "bed", "lodging", "stay", "night", "nights"]) {
        Some("lodging")
    } else if has(&["bath", "shave", "haircut", "passage", "ride", "fare"]) {
        Some("service")
    } else if has(&["sword", "knife", "dagger", "axe", "bow", "arrows", "spear", "mace", "club", "crossbow", "pistol", "gun", "rifle"]) {
        Some("weapons")
    } else if has(&["armor", "armour", "helmet", "shield", "mail", "breastplate", "gambeson"]) {
        Some("armor")
    } else if has(&["rope", "torch", "lantern", "hammer", "pick", "shovel", "lockpicks", "tools", "flint", "oil"]) {
        Some("tools")
    } else if has(&["cloak", "coat", "boots", "hat", "shirt", "dress", "clothes", "gloves", "trousers"]) {
        Some("clothing")
    } else if has(&["potion", "salve", "bandage", "bandages", "herbs", "medicine", "tonic", "remedy"]) {
        Some("medicine")
    } else if has(&["horse", "mule", "pony", "donkey", "dog", "goat", "ox"]) {
        Some("animals")
    } else {
        None
    }
}

/// What to call something bought without a name, by its category.
pub fn generic_name(category: &str) -> &'static str {
    match category {
        "drink" => "a drink",
        "food" => "a meal",
        "lodging" => "a room for the night",
        "service" => "a service",
        "clothing" => "some clothes",
        "tools" => "some tools",
        "weapons" => "a weapon",
        "armor" => "some armor",
        "medicine" => "some medicine",
        "animals" => "an animal",
        _ => "some goods",
    }
}

/// Things bought to use up on the spot (a drink, a meal, a room) don't become items.
pub fn consumed(category: &str) -> bool {
    matches!(category, "food" | "drink" | "lodging" | "service")
}

fn size_index(s: &str) -> usize {
    SIZES.iter().position(|x| *x == s.trim().to_lowercase()).unwrap_or(2)
}

fn wealth_index(s: &str) -> usize {
    WEALTH.iter().position(|x| *x == s.trim().to_lowercase()).unwrap_or(2)
}

fn way_terrain(way: &str) -> (&'static str, f64) {
    match way {
        "door" | "archway" | "stairs" | "ladder" => ("door", 0.01),
        "passage" | "tunnel" => ("passage", 0.05),
        "street" | "bridge" | "gate" => ("road", 0.2),
        "path" => ("trail", 0.5),
        _ => ("road", 1.0),
    }
}

fn wild_kind(kind: &str) -> bool {
    matches!(kind, "wilds" | "cave" | "dungeon" | "road")
}

/* What the jobs answer */

#[derive(Clone, Debug, Default, Deserialize)]
pub struct GearIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub quality: String,
    #[serde(default)]
    pub equipped: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AbilityIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub what: String,
}

/// A character sheet from the Crafter.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct SheetIn {
    #[serde(default)]
    pub tier: i32,
    #[serde(default)]
    pub strong: Vec<String>,
    #[serde(default)]
    pub weak: Vec<String>,
    #[serde(default)]
    pub gear: Vec<GearIn>,
    #[serde(default)]
    pub abilities: Vec<AbilityIn>,
    #[serde(default)]
    pub wealth: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AreaIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub wealth: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub danger: i32,
    #[serde(default)]
    pub summary: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct PlaceIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub light: String,
    #[serde(default)]
    pub summary: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ExitIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub way: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub hidden: i32,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CastIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub what: String,
    #[serde(default)]
    pub doing: String,
    #[serde(default)]
    pub tier: i32,
    #[serde(default)]
    pub attitude: String,
    #[serde(default)]
    pub hostile: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub trade: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ItemIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub what: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub holder: Option<usize>,
    #[serde(default)]
    pub for_sale: bool,
    #[serde(default)]
    pub hidden: i32,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct FeatureIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub what: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub hidden: i32,
    #[serde(default)]
    pub danger: i32,
}

/// The place the story opens in, from the Cartographer.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct StartIn {
    #[serde(default)]
    pub area: AreaIn,
    #[serde(default)]
    pub place: PlaceIn,
    #[serde(default)]
    pub exits: Vec<ExitIn>,
    #[serde(default)]
    pub people: Vec<CastIn>,
    #[serde(default)]
    pub items: Vec<ItemIn>,
    #[serde(default)]
    pub features: Vec<FeatureIn>,
}

/// A place filled in ahead of the player, from the Cartographer.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct BuildIn {
    #[serde(default)]
    pub place: PlaceIn,
    #[serde(default)]
    pub exits: Vec<ExitIn>,
    #[serde(default)]
    pub people: Vec<CastIn>,
    #[serde(default)]
    pub items: Vec<ItemIn>,
    #[serde(default)]
    pub features: Vec<FeatureIn>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct LegIn {
    #[serde(default)]
    pub through: Option<String>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub terrain: String,
    #[serde(default)]
    pub km: f64,
    #[serde(default)]
    pub danger: i32,
    #[serde(default)]
    pub summary: String,
}

/// A far destination and the road to it, from the Cartographer.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct JourneyIn {
    #[serde(default = "yes")]
    pub exists: bool,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub wealth: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub danger: i32,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub legs: Vec<LegIn>,
}

fn yes() -> bool {
    true
}

/// Who or what a journey runs into, from the Cartographer.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct EncounterIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub count: i32,
    #[serde(default)]
    pub what: String,
    #[serde(default)]
    pub doing: String,
    #[serde(default)]
    pub attitude: String,
    #[serde(default)]
    pub approach: String,
}

/// What a new place may hold, rolled by Rust before the Cartographer fills it.
#[derive(Clone, Debug)]
pub struct Budget {
    pub people_max: usize,
    /// Exactly this many of them want to hurt the player, at this tier.
    pub hostiles: usize,
    pub hostile_tier: i32,
    pub items_max: usize,
    pub features_max: usize,
    pub exits_min: usize,
    pub exits_max: usize,
    /// How many things in the place may be hidden.
    pub hidden: usize,
}

/// Rolls what a place may hold from what kind of place it is and how dangerous.
pub fn roll_budget(referee: &mut Referee, kind: &str, danger: i32) -> Budget {
    let d = danger.clamp(0, 10);
    let busy = matches!(kind, "street" | "square" | "market" | "dock" | "settlement" | "hall");
    let wild = wild_kind(kind);
    let people_max = if busy { 4 } else if wild { 1 } else { 3 };
    let p_hostile = d as f64 * 0.07 + if matches!(kind, "dungeon" | "cave") { 0.2 } else { 0.0 };
    let hostiles = if referee.happens(p_hostile) { 1 + referee.range(0, (d / 3) as i64) as usize } else { 0 };
    let rarity = referee.rarity();
    let hostile_tier = (d / 2 + 1 + rarity.threat_bonus() + referee.range(-1, 1) as i32).clamp(1, 10);
    Budget {
        people_max,
        hostiles: hostiles.min(4),
        hostile_tier,
        items_max: if wild { 2 } else { 5 },
        features_max: 4,
        exits_min: if wild { 1 } else { 0 },
        exits_max: if busy || wild { 4 } else { 3 },
        hidden: if d >= 3 || wild { 2 } else { 1 },
    }
}

/* Schemas: the grammar holds every answer to these shapes */

fn text(n: u32) -> Value {
    json!({ "type": "string", "maxLength": n })
}

fn name() -> Value {
    json!({ "type": "string", "minLength": 1, "maxLength": 60 })
}

fn int(lo: i64, hi: i64) -> Value {
    json!({ "type": "integer", "minimum": lo, "maximum": hi })
}

fn obj(props: Value) -> Value {
    let required: Vec<String> = props.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
    json!({ "type": "object", "properties": props, "required": required })
}

fn arr(items: Value, min: usize, max: usize) -> Value {
    json!({ "type": "array", "items": items, "minItems": min, "maxItems": max })
}

pub fn sheet_schema() -> Value {
    obj(json!({
        "tier": int(1, 10),
        "strong": arr(json!({ "enum": SKILLS }), 0, 4),
        "weak": arr(json!({ "enum": SKILLS }), 0, 3),
        "gear": arr(obj(json!({ "name": name(), "kind": { "enum": GEAR_KINDS }, "quality": { "enum": QUALITY }, "equipped": { "type": "boolean" } })), 0, 10),
        "abilities": arr(obj(json!({ "name": name(), "what": text(240) })), 0, 4),
        "wealth": { "enum": WEALTH }
    }))
}

fn exit_schema() -> Value {
    obj(json!({ "name": name(), "kind": { "enum": PLACE_KINDS }, "way": { "enum": WAYS }, "summary": text(200), "hidden": int(0, 10) }))
}

fn cast_schema(max_tier: i64) -> Value {
    obj(json!({
        "name": name(),
        "what": text(200),
        "doing": text(120),
        "tier": int(1, max_tier),
        "attitude": text(24),
        "hostile": { "type": "boolean" },
        "hidden": { "type": "boolean" },
        "trade": arr(json!({ "enum": CATEGORIES }), 0, 4)
    }))
}

fn item_schema(people: usize) -> Value {
    let holder = if people == 0 { json!({ "type": "null" }) } else { json!({ "anyOf": [{ "type": "null" }, int(0, people as i64 - 1)] }) };
    obj(json!({
        "name": name(),
        "what": text(200),
        "category": { "enum": CATEGORIES },
        "value": { "enum": VALUES },
        "holder": holder,
        "for_sale": { "type": "boolean" },
        "hidden": int(0, 10)
    }))
}

fn feature_schema() -> Value {
    obj(json!({ "name": name(), "what": text(200), "kind": { "enum": FEATURE_KINDS }, "hidden": int(0, 10), "danger": int(0, 10) }))
}

pub fn start_schema() -> Value {
    obj(json!({
        "area": obj(json!({ "name": name(), "kind": { "enum": AREA_KINDS }, "wealth": { "enum": WEALTH }, "size": { "enum": SIZES }, "danger": int(0, 10), "summary": text(400) })),
        "place": obj(json!({ "name": name(), "kind": { "enum": PLACE_KINDS }, "light": { "enum": ["bright", "dim", "dark"] }, "summary": text(400) })),
        "exits": arr(exit_schema(), 1, 5),
        "people": arr(cast_schema(10), 0, 8),
        "items": arr(item_schema(8), 0, 10),
        "features": arr(feature_schema(), 0, 6)
    }))
}

pub fn build_schema(b: &Budget) -> Value {
    let people = b.people_max + b.hostiles;
    obj(json!({
        "place": obj(json!({ "light": { "enum": ["bright", "dim", "dark"] }, "summary": text(400) })),
        "exits": arr(exit_schema(), b.exits_min, b.exits_max),
        "people": arr(cast_schema(10), b.hostiles, people.max(b.hostiles)),
        "items": arr(item_schema(people), 0, b.items_max),
        "features": arr(feature_schema(), 0, b.features_max)
    }))
}

pub fn journey_schema() -> Value {
    obj(json!({
        "exists": { "type": "boolean" },
        "name": name(),
        "kind": { "enum": AREA_KINDS },
        "wealth": { "enum": WEALTH },
        "size": { "enum": SIZES },
        "danger": int(0, 10),
        "summary": text(400),
        "legs": arr(obj(json!({
            "through": { "anyOf": [{ "type": "null" }, name()] },
            "kind": { "enum": AREA_KINDS },
            "terrain": { "enum": TERRAIN },
            "km": { "type": "number", "minimum": 0.5, "maximum": 3000 },
            "danger": int(0, 10),
            "summary": text(200)
        })), 1, 4)
    }))
}

pub fn encounter_schema(e: &Encounter) -> Value {
    let kinds: &[&str] = match e.nature {
        Nature::Hazard => &["hazard"],
        Nature::Discovery => &["discovery"],
        _ => &["person", "creature", "group"],
    };
    let attitudes: &[&str] = match e.nature {
        Nature::Hostile => &["hostile"],
        Nature::Friendly => &["friendly", "desperate"],
        Nature::Neutral => &["wary", "neutral", "desperate"],
        _ => &["neutral"],
    };
    obj(json!({
        "name": name(),
        "kind": { "enum": kinds },
        "count": int(1, 20),
        "what": text(240),
        "doing": text(160),
        "attitude": { "enum": attitudes },
        "approach": text(200)
    }))
}

/// What a journey came to.
#[derive(Clone, Debug, Default)]
pub struct JourneyOut {
    pub lines: Vec<String>,
    pub arrived: bool,
    /// Where the player is now.
    pub at: Option<i64>,
    pub encounter: Option<Encounter>,
}

impl World {
    /* Character sheets */

    /// Whether this character already has a sheet.
    pub fn crafted(&self, entity: i64) -> Result<bool> {
        Ok(self.meta(&format!("crafted:{entity}"))?.is_some())
    }

    /// Writes a character sheet: tier, skills, gear, abilities, and starting money from their
    /// wealth. Story setup: call with no turn set.
    pub fn apply_sheet(&self, referee: &mut Referee, entity: i64, s: &SheetIn) -> Result<()> {
        if self.crafted(entity)? {
            return Ok(());
        }
        let tx = self.db.unchecked_transaction().map_err(err)?;
        let tier = s.tier.clamp(1, 10);
        let level = |skill: &str| -> i32 {
            if s.strong.iter().any(|x| x == skill) {
                1
            } else if s.weak.iter().any(|x| x == skill) {
                -1
            } else {
                0
            }
        };
        for skill in SKILLS {
            let l = level(skill);
            if l != 0 {
                self.db
                    .execute("INSERT OR REPLACE INTO skills (entity_id, skill, level) VALUES (?1, ?2, ?3)", params![entity, skill, l])
                    .map_err(err)?;
            }
        }
        let base = tier * 3;
        self.db
            .execute(
                "UPDATE entities SET tier = ?2, perception = ?3, stealth = ?4, wits = ?5 WHERE id = ?1",
                params![entity, tier, base + 2 * level("perception"), base + 2 * level("stealth"), base + 2 * level("insight")],
            )
            .map_err(err)?;
        let mut weapon_drawn = false;
        for g in s.gear.iter().take(10) {
            let n = clean(&g.name, 60);
            if n.is_empty() {
                continue;
            }
            let kind = pick(&GEAR_KINDS, &g.kind, "other");
            let quality = pick(&QUALITY, &g.quality, "ordinary");
            let category = match kind {
                "weapon" => "weapons",
                "armor" | "shield" => "armor",
                "tool" => "tools",
                "clothing" => "clothing",
                _ => "other",
            };
            let step = match quality {
                "crude" => -1,
                "fine" => 1,
                "masterwork" => 2,
                _ => 0,
            };
            let gear_tier = match kind {
                "weapon" | "armor" => (2 + step).max(1),
                "shield" => (1 + step).max(1),
                _ => 0,
            };
            // One weapon in hand at a time; armor is simply worn.
            let equipped = match kind {
                "weapon" if g.equipped && !weapon_drawn => {
                    weapon_drawn = true;
                    true
                }
                "weapon" => false,
                _ => g.equipped,
            };
            self.db
                .execute(
                    "INSERT INTO items (name, owner_id, quality, equipped, category, value, tier) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![n, entity, quality_number(quality), equipped, category, base_value(category, "ordinary"), gear_tier],
                )
                .map_err(err)?;
        }
        for a in s.abilities.iter().take(4) {
            let n = clean(&a.name, 60);
            if !n.is_empty() {
                self.db
                    .execute("INSERT INTO abilities (entity_id, name, detail) VALUES (?1, ?2, ?3)", params![entity, n, clean(&a.what, 240)])
                    .map_err(err)?;
            }
        }
        let (lo, hi) = match wealth_index(&s.wealth) {
            0 => (5, 30),
            1 => (40, 150),
            2 => (300, 900),
            3 => (1500, 4000),
            4 => (8000, 20000),
            5 => (40000, 100000),
            _ => (150000, 400000),
        };
        let coins = referee.range(lo, hi);
        let purse = self.purse(entity)?;
        self.transfer(WORLD_ACCOUNT, purse, coins, "starting money")?;
        self.set_meta(&format!("crafted:{entity}"), "1")?;
        tx.commit().map_err(err)
    }

    /* Places */

    pub fn find_location(&self, name: &str) -> Result<Option<i64>> {
        let want = simplify(name);
        if want.is_empty() {
            return Ok(None);
        }
        let mut stmt = self.db.prepare("SELECT id, name FROM locations ORDER BY id").map_err(err)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
        for row in rows {
            let (id, n) = row.map_err(err)?;
            if simplify(&n) == want {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    fn set_place(&self, id: i64, summary: &str, light: &str) -> Result<()> {
        self.db
            .execute("UPDATE locations SET summary = ?2, light = ?3 WHERE id = ?1", params![id, clean(summary, 400), light])
            .map(|_| ())
            .map_err(err)
    }

    pub fn is_built(&self, id: i64) -> Result<bool> {
        self.db.query_row("SELECT built FROM locations WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
    }

    pub fn danger_of(&self, id: i64) -> Result<i32> {
        self.db.query_row("SELECT danger FROM locations WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
    }

    /// The nearest place above (or at) this one that's an area: a settlement, the wilds, a dungeon.
    pub fn area_of(&self, id: i64) -> Result<i64> {
        let mut cur = id;
        for _ in 0..12 {
            let (kind, parent): (String, Option<i64>) =
                self.db.query_row("SELECT kind, parent_id FROM locations WHERE id = ?1", params![cur], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
            if AREA_KINDS.contains(&kind.as_str()) || kind == "waypoint" {
                return Ok(cur);
            }
            match parent {
                Some(p) => cur = p,
                None => return Ok(cur),
            }
        }
        Ok(cur)
    }

    /// Places next to this one, with the routes there: (location, name, route, concealment).
    fn neighbors(&self, id: i64) -> Result<Vec<(i64, String)>> {
        let mut stmt = self
            .db
            .prepare("SELECT l.id, l.name FROM routes r JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END WHERE r.a = ?1 OR r.b = ?1")
            .map_err(err)?;
        let rows = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Places the player knows a way to from here that haven't been filled in yet.
    pub fn unbuilt_exits(&self, id: i64) -> Result<Vec<i64>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT DISTINCT l.id FROM routes r
                 JOIN knowledge k ON k.subject = 'route' AND k.subject_id = r.id AND k.state IN ('noticed', 'known')
                 JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END
                 WHERE (r.a = ?1 OR (r.b = ?1 AND r.one_way = 0)) AND l.built = 0",
            )
            .map_err(err)?;
        let rows = stmt.query_map(params![id], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// A place that's only a name so far, with the way to it.
    fn add_stub(&self, from: i64, parent: Option<i64>, e: &ExitIn, danger: i32) -> Result<Option<i64>> {
        let n = clean(&e.name, 60);
        if n.is_empty() {
            return Ok(None);
        }
        let kind = pick(&PLACE_KINDS, &e.kind, "other");
        let danger = (danger + if wild_kind(kind) { 2 } else { 0 }).clamp(0, 10);
        let id = self.add_location(parent, kind, &n, danger, "generated")?;
        self.db.execute("UPDATE locations SET built = 0, summary = ?2 WHERE id = ?1", params![id, clean(&e.summary, 200)]).map_err(err)?;
        let (terrain, km) = way_terrain(pick(&WAYS, &e.way, "path"));
        let r = self.add_route(from, id, terrain, km, 0)?;
        let hidden = e.hidden.clamp(0, 10);
        if hidden > 0 {
            self.db.execute("UPDATE routes SET concealment = ?2 WHERE id = ?1", params![r, hidden]).map_err(err)?;
        }
        Ok(Some(id))
    }

    /// A vendor's till, with money in it to match where they work.
    fn open_shop(&self, entity: i64, trades: &[String], location: i64, referee: &mut Referee) -> Result<()> {
        let trades: Vec<&str> = trades.iter().map(|t| pick(&CATEGORIES, t, "")).filter(|t| !t.is_empty()).collect();
        if trades.is_empty() {
            return Ok(());
        }
        self.db
            .execute("INSERT OR REPLACE INTO vendors (entity_id, trades) VALUES (?1, ?2)", params![entity, serde_json::to_string(&trades).unwrap_or_default()])
            .map_err(err)?;
        let wealth = self.settlement_of(location)?.map(|s| s.wealth).unwrap_or(1);
        let till = [300, 800, 3000, 8000, 25000, 80000, 300000][wealth.min(6)];
        let purse = self.purse(entity)?;
        self.transfer(WORLD_ACCOUNT, purse, (till as f64 * referee.variance(0.4)).round().max(10.0) as i64, "till")?;
        Ok(())
    }

    /// The people, items and features the Cartographer put in a place. Hostiles beyond the
    /// budget come out friendly, and every hostile is as strong as the referee rolled.
    fn furnish(
        &self,
        referee: &mut Referee,
        loc: i64,
        people: &[CastIn],
        items: &[ItemIn],
        features: &[FeatureIn],
        budget: Option<&Budget>,
        seen: bool,
    ) -> Result<()> {
        let mut ids: Vec<Option<i64>> = Vec::new();
        let mut hostiles = 0;
        let cap = budget.map(|b| b.people_max + b.hostiles).unwrap_or(8);
        for p in people.iter().take(cap) {
            let n = clean(&p.name, 60);
            if n.is_empty() {
                ids.push(None);
                continue;
            }
            let mut hostile = p.hostile;
            let mut tier = p.tier.clamp(1, 10);
            if let Some(b) = budget {
                if hostile && hostiles >= b.hostiles {
                    hostile = false;
                }
                if hostile {
                    tier = b.hostile_tier;
                } else {
                    tier = tier.min(6);
                }
            }
            if hostile {
                hostiles += 1;
            }
            let id = self.add_entity("npc", &n, Some(loc), tier)?;
            let stealth = if p.hidden { tier * 3 + 4 } else { 0 };
            self.db
                .execute(
                    "UPDATE entities SET hostile = ?2, perception = ?3, wits = ?3, stealth = ?4, detail = ?5 WHERE id = ?1",
                    params![id, hostile, tier * 3, stealth, clean(&p.what, 200)],
                )
                .map_err(err)?;
            let attitude = clean(&p.attitude, 24);
            let attitude = if hostile { "hostile".to_string() } else if attitude.is_empty() { "neutral".to_string() } else { attitude };
            self.db
                .execute(
                    "INSERT OR REPLACE INTO npc_minds (entity_id, attitude, activity, honesty, greed) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, attitude, clean(&p.doing, 120), referee.range(25, 90), referee.range(20, 80)],
                )
                .map_err(err)?;
            if !hostile {
                self.open_shop(id, &p.trade, loc, referee)?;
            }
            if seen && !p.hidden {
                self.learn("entity", id, KNOWN)?;
            }
            ids.push(Some(id));
        }
        for it in items.iter().take(budget.map(|b| b.items_max).unwrap_or(10)) {
            let n = clean(&it.name, 60);
            if n.is_empty() {
                continue;
            }
            let category = pick(&CATEGORIES, &it.category, "other");
            // Everyday goods top out at costly; only fine things can be precious or priceless.
            let worth = match pick(&VALUES, &it.value, "ordinary") {
                "precious" | "priceless" if !matches!(category, "luxury" | "magic" | "weapons" | "armor" | "animals") => "costly",
                w => w,
            };
            let value = base_value(category, worth);
            let holder = it.holder.and_then(|h| ids.get(h).copied().flatten());
            let vendor = match holder {
                Some(h) => self.db.query_row("SELECT COUNT(*) FROM vendors WHERE entity_id = ?1", params![h], |r| r.get::<_, i64>(0)).map_err(err)? > 0,
                None => false,
            };
            let hidden = if holder.is_some() { 0 } else { it.hidden.clamp(0, 10) };
            self.db
                .execute(
                    "INSERT INTO items (name, owner_id, location_id, concealment, category, value, for_sale, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![n, holder, if holder.is_some() { None } else { Some(loc) }, hidden, category, value, it.for_sale && vendor, clean(&it.what, 200)],
                )
                .map_err(err)?;
            let id = self.db.last_insert_rowid();
            if seen && holder.is_none() && hidden == 0 {
                self.learn("item", id, KNOWN)?;
            }
        }
        for f in features.iter().take(budget.map(|b| b.features_max).unwrap_or(6)) {
            let n = clean(&f.name, 60);
            if n.is_empty() {
                continue;
            }
            let kind = pick(&FEATURE_KINDS, &f.kind, "object");
            let danger = if kind == "trap" || kind == "hazard" { f.danger.clamp(1, 10) } else { 0 };
            let id = self.add_feature(loc, kind, &n, &clean(&f.what, 200), f.hidden.clamp(0, 10), danger)?;
            if seen && f.hidden <= 0 {
                self.learn("feature", id, KNOWN)?;
            }
        }
        Ok(())
    }

    /// The scene the story opens in: the wider area (a town, the wilds), the place the player
    /// stands, its ways out (names only for now), and who and what is there. What the opening
    /// shows is known; anything hidden waits for the player's eyes. Story setup: no turn set.
    pub fn apply_start(&self, referee: &mut Referee, player: i64, s: &StartIn) -> Result<i64> {
        let tx = self.db.unchecked_transaction().map_err(err)?;
        let area_name = clean(&s.area.name, 60);
        let area_kind = pick(&AREA_KINDS, &s.area.kind, "region");
        let danger = s.area.danger.clamp(0, 10);
        let area = match self.find_location(&area_name)? {
            Some(id) => id,
            None => {
                let id = self.add_location(None, area_kind, if area_name.is_empty() { "The Region" } else { &area_name }, danger, "generated")?;
                self.set_place(id, &s.area.summary, "")?;
                if area_kind == "settlement" {
                    self.add_settlement(id, wealth_index(&s.area.wealth), size_index(&s.area.size))?;
                }
                id
            }
        };
        let place_name = clean(&s.place.name, 60);
        let place = if place_name.is_empty() || simplify(&place_name) == simplify(&self.location_name(area)?) {
            area
        } else {
            let id = self.add_location(Some(area), pick(&PLACE_KINDS, &s.place.kind, "other"), &place_name, danger, "generated")?;
            id
        };
        self.set_place(place, &s.place.summary, pick(&["bright", "dim", "dark"], &s.place.light, "dim"))?;
        let mut names: Vec<String> = self.neighbors(place)?.iter().map(|(_, n)| simplify(n)).collect();
        names.push(simplify(&self.location_name(place)?));
        for e in s.exits.iter().take(5) {
            let key = simplify(&e.name);
            if key.is_empty() || names.contains(&key) {
                continue;
            }
            names.push(key);
            self.add_stub(place, Some(area), e, danger)?;
        }
        self.furnish(referee, place, &s.people, &s.items, &s.features, None, true)?;
        self.db.execute("UPDATE locations SET built = 1 WHERE id = ?1", params![place]).map_err(err)?;
        self.move_entity(player, place)?;
        let eye: i64 = self.db.query_row("SELECT MAX(perception, tier * 3) FROM entities WHERE id = ?1", params![player], |r| r.get(0)).map_err(err)?;
        self.enter(referee, place, eye as f64, false)?;
        tx.commit().map_err(err)?;
        Ok(place)
    }

    /// A place filled in ahead of the player. Returns false (and changes nothing) if it was
    /// already built, so two builds of the same place can't both land.
    pub fn apply_build(&self, referee: &mut Referee, loc: i64, b: &BuildIn, budget: &Budget) -> Result<bool> {
        if self.is_built(loc)? {
            return Ok(false);
        }
        let tx = self.db.unchecked_transaction().map_err(err)?;
        let summary: String = self.db.query_row("SELECT summary FROM locations WHERE id = ?1", params![loc], |r| r.get(0)).map_err(err)?;
        let summary = if b.place.summary.trim().is_empty() { summary } else { b.place.summary.clone() };
        self.set_place(loc, &summary, pick(&["bright", "dim", "dark"], &b.place.light, "dim"))?;
        let parent: Option<i64> = self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![loc], |r| r.get(0)).map_err(err)?;
        let danger = self.danger_of(loc)?;
        let mut names: Vec<String> = self.neighbors(loc)?.iter().map(|(_, n)| simplify(n)).collect();
        names.push(simplify(&self.location_name(loc)?));
        let mut added = 0;
        for e in &b.exits {
            if added >= budget.exits_max {
                break;
            }
            let key = simplify(&e.name);
            if key.is_empty() || names.contains(&key) {
                continue;
            }
            // A place with this name elsewhere in the world is the same place: link to it.
            if let Some(existing) = self.find_location(&e.name)? {
                let (terrain, km) = way_terrain(pick(&WAYS, &e.way, "path"));
                self.add_route(loc, existing, terrain, km, 0)?;
            } else {
                self.add_stub(loc, parent.or(Some(loc)), e, danger)?;
            }
            names.push(key);
            added += 1;
        }
        self.furnish(referee, loc, &b.people, &b.items, &b.features, Some(budget), false)?;
        self.db.execute("UPDATE locations SET built = 1 WHERE id = ?1", params![loc]).map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(true)
    }

    /// What the Cartographer needs to know about a place before building it.
    pub fn place_brief(&self, loc: i64) -> Result<String> {
        let (name, kind, summary, danger, parent): (String, String, String, i32, Option<i64>) = self
            .db
            .query_row("SELECT name, kind, summary, danger, parent_id FROM locations WHERE id = ?1", params![loc], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(err)?;
        let wealth = self.settlement_of(loc)?.map(|s| WEALTH[s.wealth.min(6)]).unwrap_or("poor");
        let mut out = format!("<place name=\"{}\" kind=\"{kind}\" danger=\"{danger}\" wealth=\"{wealth}\">\n{}\n", attr(&name), summary.trim());
        if let Some(p) = parent {
            let (pn, pk, ps): (String, String, String) =
                self.db.query_row("SELECT name, kind, summary FROM locations WHERE id = ?1", params![p], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
            out += &format!("Part of {} ({pk}): {}\n", pn, ps.trim());
        }
        let near: Vec<String> = self.neighbors(loc)?.into_iter().map(|(_, n)| n).collect();
        if !near.is_empty() {
            out += &format!("Already connected to: {}\n", near.join(", "));
        }
        out += "</place>";
        Ok(out)
    }

    /// The places that already exist around an area, so new ones don't repeat them.
    pub fn known_place_names(&self, limit: usize) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT name FROM locations WHERE kind != 'waypoint' ORDER BY id DESC LIMIT ?1").map_err(err)?;
        let rows = stmt.query_map(params![limit as i64], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// What the narrator gets when the player arrives somewhere: the place and everything in it
    /// the player knows about, nothing hidden.
    pub fn scene_note(&self, loc: i64) -> Result<String> {
        let v = self.view(loc)?;
        let (summary, light): (String, String) =
            self.db.query_row("SELECT summary, light FROM locations WHERE id = ?1", params![loc], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        let mut lines = Vec::new();
        if !summary.trim().is_empty() {
            lines.push(summary.trim().to_string());
        }
        if light == "dark" {
            lines.push("It's dark here.".into());
        }
        let mut people = Vec::new();
        for e in v.entities.iter().filter(|e| e.state != SENSED && e.condition != "dead") {
            let (detail, activity): (String, String) = self
                .db
                .query_row("SELECT e.detail, COALESCE(m.activity, '') FROM entities e LEFT JOIN npc_minds m ON m.entity_id = e.id WHERE e.id = ?1", params![e.id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(err)?;
            let mut s = e.name.clone();
            if e.kind == "group" && e.count > 1 {
                s += &format!(" ({} of them)", e.count);
            }
            let mut bits = Vec::new();
            if !detail.trim().is_empty() {
                bits.push(detail.trim().trim_end_matches('.').to_string());
            }
            if !activity.trim().is_empty() {
                bits.push(activity.trim().trim_end_matches('.').to_string());
            }
            if e.condition != "unhurt" {
                bits.push(e.condition.clone());
            }
            if e.hostile {
                bits.push("hostile".into());
            }
            let wares = self.wares_of(e.id)?;
            if !wares.is_empty() {
                let list: Vec<String> = wares.iter().map(|(_, n, price)| format!("{n} for about {}", self.money(*price).unwrap_or_default())).collect();
                bits.push(format!("selling {}", list.join(", ")));
            }
            if !bits.is_empty() {
                s += &format!(": {}", bits.join("; "));
            }
            people.push(s);
        }
        if !people.is_empty() {
            lines.push(format!("People here: {}.", people.join(" | ")));
        }
        let items: Vec<String> = v.items.iter().filter(|i| i.state != SENSED).map(|i| i.name.clone()).collect();
        if !items.is_empty() {
            lines.push(format!("Things in view: {}.", items.join(", ")));
        }
        let features: Vec<String> = v.features.iter().filter(|f| f.state != SENSED).map(|f| f.name.clone()).collect();
        if !features.is_empty() {
            lines.push(format!("Notable: {}.", features.join(", ")));
        }
        let mut exits: Vec<String> = Vec::new();
        for e in v.exits.iter().filter(|e| e.state != SENSED) {
            if !exits.contains(&e.to_name) {
                exits.push(e.to_name.clone());
            }
        }
        if !exits.is_empty() {
            lines.push(format!("Ways on: {}.", exits.join(", ")));
        }
        let sensed = v.entities.iter().any(|e| e.state == SENSED) || v.items.iter().any(|i| i.state == SENSED) || v.features.iter().any(|f| f.state == SENSED);
        if sensed {
            lines.push("Something here feels off, though the player can't say what.".into());
        }
        Ok(format!("<scene place=\"{}\">\n{}\n</scene>", attr(&v.name), lines.join("\n")))
    }

    /* Shops */

    /// What a vendor sells and roughly what they ask: (item, name, price).
    pub fn wares_of(&self, vendor: i64) -> Result<Vec<(i64, String, i64)>> {
        let rows: Vec<(i64, String, String, i64, i32, Option<String>, Option<i64>)> = {
            let mut stmt = self
                .db
                .prepare(
                    "SELECT i.id, i.name, i.category, i.value, i.quality, t.category, t.base_value FROM items i
                     LEFT JOIN item_types t ON t.id = i.type_id WHERE i.owner_id = ?1 AND i.for_sale = 1 ORDER BY i.id",
                )
                .map_err(err)?;
            let rows = stmt.query_map(params![vendor], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let Some(loc) = self.entity_location(vendor)? else { return Ok(Vec::new()) };
        let greed: f64 = self
            .db
            .query_row("SELECT greed FROM npc_minds WHERE entity_id = ?1", params![vendor], |r| r.get::<_, i64>(0))
            .optional()
            .map_err(err)?
            .unwrap_or(50) as f64;
        let mut out = Vec::new();
        for (id, name, cat, value, quality, tcat, tval) in rows {
            let category = tcat.unwrap_or(cat);
            let base = tval.unwrap_or(value).max(1);
            let fair = self.fair_price(loc, &category, base, quality)?;
            out.push((id, name, (fair as f64 * (1.0 + greed / 400.0)).round() as i64));
        }
        Ok(out)
    }

    /// What a vendor deals in, or None if they aren't one.
    pub fn trades(&self, entity: i64) -> Result<Option<Vec<String>>> {
        let t: Option<String> = self.db.query_row("SELECT trades FROM vendors WHERE entity_id = ?1", params![entity], |r| r.get(0)).optional().map_err(err)?;
        Ok(t.map(|t| serde_json::from_str(&t).unwrap_or_default()))
    }

    /// An item's category, base value and quality, for pricing.
    pub fn item_price_basis(&self, item: i64) -> Result<(String, i64, i32)> {
        let (cat, value, quality, tcat, tval): (String, i64, i32, Option<String>, Option<i64>) = self
            .db
            .query_row(
                "SELECT i.category, i.value, i.quality, t.category, t.base_value FROM items i LEFT JOIN item_types t ON t.id = i.type_id WHERE i.id = ?1",
                params![item],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(err)?;
        let category = tcat.unwrap_or(cat);
        let category = if category.is_empty() { "other".to_string() } else { category };
        let base = tval.unwrap_or(value);
        let base = if base > 0 { base } else { base_value(&category, "ordinary") };
        Ok((category, base, quality))
    }

    /* Journeys */

    /// Writes the road to a far destination: the places along the way and the destination
    /// itself (a name for now; it's built when the player gets there). Returns the destination.
    /// None means the Cartographer found no such place in this world.
    pub fn apply_journey(&self, from_area: i64, j: &JourneyIn, method: &str) -> Result<Option<i64>> {
        if !j.exists || clean(&j.name, 60).is_empty() {
            return Ok(None);
        }
        let tx = self.db.unchecked_transaction().map_err(err)?;
        let dest = match self.find_location(&j.name)? {
            Some(id) => id,
            None => {
                let kind = pick(&AREA_KINDS, &j.kind, "settlement");
                let id = self.add_location(None, kind, &clean(&j.name, 60), j.danger.clamp(0, 10), "generated")?;
                self.db.execute("UPDATE locations SET built = 0, summary = ?2 WHERE id = ?1", params![id, clean(&j.summary, 400)]).map_err(err)?;
                if kind == "settlement" {
                    self.add_settlement(id, wealth_index(&j.wealth), size_index(&j.size))?;
                }
                id
            }
        };
        self.learn("location", dest, KNOWN)?;
        let legs: Vec<&LegIn> = j.legs.iter().take(4).collect();
        let mut at = from_area;
        for (i, leg) in legs.iter().enumerate() {
            let last = i + 1 == legs.len();
            let next = if last {
                dest
            } else {
                match leg.through.as_deref().map(|t| clean(t, 60)).filter(|t| !t.is_empty()) {
                    None => continue,
                    Some(t) => match self.find_location(&t)? {
                        Some(id) => id,
                        None => {
                            let id = self.add_location(None, pick(&AREA_KINDS, &leg.kind, "wilds"), &t, leg.danger.clamp(0, 10), "generated")?;
                            self.db.execute("UPDATE locations SET built = 0, summary = ?2 WHERE id = ?1", params![id, clean(&leg.summary, 200)]).map_err(err)?;
                            id
                        }
                    },
                }
            };
            if next == at {
                continue;
            }
            let terrain = pick(&TERRAIN, &leg.terrain, "road");
            // Someone going on foot, by horse or by cart takes the shore path, not the open water.
            let terrain = if matches!(terrain, "sea" | "river") && !matches!(method, "ship" | "fly") { "trail" } else { terrain };
            let r = self.add_route(at, next, terrain, leg.km.clamp(0.5, 3000.0), leg.danger.clamp(0, 10))?;
            self.learn("route", r, KNOWN)?;
            self.learn("location", next, KNOWN)?;
            at = next;
        }
        tx.commit().map_err(err)?;
        Ok(Some(dest))
    }

    /// Sets out for a far place: out to the open area first, then leg by leg along known roads,
    /// hour by hour, until they arrive or something stops them. Call with the turn set.
    pub fn journey(&self, referee: &mut Referee, player: i64, dest: i64, method: &str) -> Result<JourneyOut> {
        let mut out = JourneyOut::default();
        let pname: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![player], |r| r.get(0)).map_err(err)?;
        let dest_name = self.location_name(dest)?;
        let Some(here) = self.entity_location(player)? else { return Ok(out) };
        let start = self.area_of(here)?;
        if start == dest {
            out.lines.push(format!("{pname} is already in {dest_name}."));
            return Ok(out);
        }
        let method = match method {
            "ride" => Method::Ride,
            "cart" => Method::Cart,
            "ship" => Method::Ship,
            "fly" => Method::Fly,
            "teleport" => Method::Teleport,
            _ => Method::Walk,
        };
        // The way they asked for, or else whatever gets them there.
        let mut plan = None;
        for m in [method, Method::Walk, Method::Ride, Method::Ship] {
            if m == Method::Teleport {
                continue;
            }
            if let Some(p) = self.plan_travel(start, dest, m)? {
                plan = Some(p);
                break;
            }
        }
        let Some(plan) = plan else {
            out.lines.push(format!("{pname} wants to go to {dest_name}, but knows no way there."));
            return Ok(out);
        };
        self.move_entity(player, start)?;
        let before = self.now()?;
        let trip = self.travel(referee, player, &plan)?;
        let took = describe_span(self.now()? - before, trip.nights);
        let how = match plan.method {
            Method::Ride => "riding",
            Method::Cart => "by cart",
            Method::Ship => "by ship",
            Method::Fly => "flying",
            _ => "on foot",
        };
        if trip.arrived {
            out.lines.push(format!("{pname} travels to {dest_name} {how}, {took} on the road."));
            out.arrived = true;
            out.at = Some(trip.location);
        } else {
            let at = self.location_name(trip.location)?;
            out.lines.push(format!("{pname} sets out for {dest_name} {how}. After {took}, at {at}, the journey is interrupted."));
            out.at = Some(trip.location);
            out.encounter = trip.encounter;
        }
        Ok(out)
    }

    /// Puts whoever or whatever the journey ran into where the player stopped. Journaled with the
    /// turn: delete the message and it never happened.
    pub fn apply_encounter(&self, referee: &mut Referee, at: i64, e: &Encounter, x: &EncounterIn) -> Result<String> {
        let n = clean(&x.name, 60);
        let n = if n.is_empty() { "a stranger".to_string() } else { n };
        let what = clean(&x.what, 240);
        let approach = clean(&x.approach, 200);
        let kind = x.kind.as_str();
        if matches!(kind, "hazard" | "discovery") || matches!(e.nature, Nature::Hazard | Nature::Discovery) {
            let fkind = if e.nature == Nature::Hazard { "hazard" } else { "cache" };
            let id = self.add_feature(at, fkind, &n, &what, 0, if fkind == "hazard" { e.danger.clamp(1, 10) } else { 0 })?;
            self.learn("feature", id, KNOWN)?;
        } else {
            let group = x.count > 1 || kind == "group";
            let id = self.add_entity(if group { "group" } else { "npc" }, &n, Some(at), e.threat_tier)?;
            let hostile = e.nature == Nature::Hostile || x.attitude == "hostile";
            self.db
                .execute(
                    "UPDATE entities SET hostile = ?2, aware = ?2, count = ?3, perception = ?4, wits = ?4, detail = ?5 WHERE id = ?1",
                    params![id, hostile, if group { x.count.clamp(2, 20) } else { 1 }, e.threat_tier * 3, what],
                )
                .map_err(err)?;
            self.db
                .execute(
                    "INSERT OR REPLACE INTO npc_minds (entity_id, attitude, activity, honesty, greed) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, if hostile { "hostile".to_string() } else { clean(&x.attitude, 24) }, clean(&x.doing, 160), referee.range(20, 90), referee.range(20, 80)],
                )
                .map_err(err)?;
            self.learn("entity", id, KNOWN)?;
        }
        let mut line = format!("They run into {n}");
        if !what.is_empty() {
            line += &format!(": {}", what.trim_end_matches('.'));
        }
        line.push('.');
        if !approach.is_empty() {
            line += &format!(" {}", approach);
        }
        Ok(line)
    }

    /// Who the player can see at a place, as words, for prompts that need it.
    pub fn present_names(&self, loc: i64) -> Result<Vec<String>> {
        let v = self.view(loc)?;
        Ok(v.entities.iter().filter(|e| e.state != SENSED && e.condition != "dead").map(|e| e.name.clone()).collect())
    }

    /// How someone is, as a word.
    pub fn condition_of(&self, id: i64) -> Result<String> {
        let (h, alive): (i32, bool) = self.db.query_row("SELECT health, alive FROM entities WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        Ok(condition(h, alive).to_string())
    }

    pub fn body_name(&self, id: i64) -> Result<String> {
        self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)
    }

    /// How sharp someone's eyes are, for perception rolls.
    pub fn eye(&self, id: i64) -> Result<f64> {
        let v: i64 = self.db.query_row("SELECT MAX(perception, tier * 3) FROM entities WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
        Ok(v as f64)
    }

    pub fn time_words(&self) -> Result<String> {
        Ok(clock::describe(self.now()?))
    }
}

fn attr(s: &str) -> String {
    s.replace('"', "'").replace('<', "").replace('>', "")
}

/// "two days", "five hours", "about an hour".
fn describe_span(minutes: i64, nights: u32) -> String {
    let hours = (minutes as f64 / 60.0).round() as i64;
    if nights > 0 || hours >= 24 {
        let days = (minutes as f64 / 1440.0).ceil().max(1.0) as i64;
        if days == 1 { "a day".into() } else { format!("{days} days") }
    } else if hours <= 1 {
        "about an hour".into()
    } else {
        format!("{hours} hours")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> StartIn {
        serde_json::from_value(json!({
            "area": { "name": "Harrowmere", "kind": "settlement", "wealth": "poor", "size": "town", "danger": 2, "summary": "A rain soaked harbor town." },
            "place": { "name": "The Drowned Lantern", "kind": "building", "light": "dim", "summary": "A dockside tavern with low beams." },
            "exits": [
                { "name": "Harbor Street", "kind": "street", "way": "door", "summary": "The wet street outside.", "hidden": 0 },
                { "name": "Cellar", "kind": "room", "way": "ladder", "summary": "Under a trapdoor.", "hidden": 6 }
            ],
            "people": [
                { "name": "Oda", "what": "the barkeep", "doing": "polishing a mug", "tier": 2, "attitude": "wary", "hostile": false, "hidden": false, "trade": ["drink", "food"] },
                { "name": "Pell", "what": "a watchman", "doing": "nursing an ale", "tier": 3, "attitude": "neutral", "hostile": false, "hidden": false, "trade": [] }
            ],
            "items": [
                { "name": "ledger", "what": "a thick ledger", "category": "luxury", "value": "ordinary", "holder": 0, "for_sale": false, "hidden": 0 },
                { "name": "bottle of rum", "what": "dark rum", "category": "drink", "value": "costly", "holder": 0, "for_sale": true, "hidden": 0 },
                { "name": "tallow candle", "what": "a stub of candle", "category": "tools", "value": "cheap", "holder": null, "for_sale": false, "hidden": 0 }
            ],
            "features": [ { "name": "smoky hearth", "what": "a fire that smokes", "kind": "object", "hidden": 0, "danger": 0 } ]
        }))
        .unwrap()
    }

    #[test]
    fn the_opening_scene_becomes_the_world() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let place = w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        assert_eq!(w.entity_location(p).unwrap(), Some(place));
        assert_eq!(w.location_name(place).unwrap(), "The Drowned Lantern");
        let town = w.area_of(place).unwrap();
        assert_eq!(w.location_name(town).unwrap(), "Harrowmere");
        assert!(w.settlement_of(place).unwrap().is_some(), "prices know which town this is");
        let note = w.scene_note(place).unwrap();
        assert!(note.contains("Oda") && note.contains("Pell") && note.contains("tallow candle") && note.contains("Harbor Street"), "{note}");
        assert!(note.contains("bottle of rum for about"), "the vendor's stock shows with a price: {note}");
        assert!(!note.contains("ledger"), "the ledger is Oda's, not for sale: {note}");
        // The street is a name so far, waiting to be built.
        let street = w.find_location("harbor street").unwrap().unwrap();
        assert!(w.unbuilt_exits(place).unwrap().contains(&street));
        assert!(!w.is_built(street).unwrap());
    }

    #[test]
    fn places_are_built_once_within_their_budget() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        let street = w.find_location("Harbor Street").unwrap().unwrap();
        let budget = Budget { people_max: 1, hostiles: 1, hostile_tier: 4, items_max: 1, features_max: 1, exits_min: 0, exits_max: 1, hidden: 1 };
        let b: BuildIn = serde_json::from_value(json!({
            "place": { "light": "dim", "summary": "Cobbles slick with rain." },
            "exits": [ { "name": "The Drowned Lantern", "kind": "building", "way": "door", "summary": "", "hidden": 0 },
                       { "name": "Fish Market", "kind": "market", "way": "street", "summary": "", "hidden": 0 },
                       { "name": "Customs House", "kind": "building", "way": "street", "summary": "", "hidden": 0 } ],
            "people": [ { "name": "Cutpurse", "what": "a thief", "doing": "lurking", "tier": 9, "attitude": "", "hostile": true, "hidden": true, "trade": [] },
                        { "name": "Second Thug", "what": "", "doing": "", "tier": 9, "attitude": "", "hostile": true, "hidden": false, "trade": [] },
                        { "name": "Too Many", "what": "", "doing": "", "tier": 1, "attitude": "", "hostile": false, "hidden": false, "trade": [] } ],
            "items": [], "features": []
        }))
        .unwrap();
        assert!(w.apply_build(&mut Referee::seeded(1), street, &b, &budget).unwrap());
        assert!(!w.apply_build(&mut Referee::seeded(1), street, &b, &budget).unwrap(), "a second build of the same place is dropped");
        let tiers: Vec<(String, i32, bool)> = {
            let mut s = w.db.prepare("SELECT name, tier, hostile FROM entities WHERE location_id = ?1 ORDER BY id").unwrap();
            s.query_map(params![street], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(|r| r.unwrap()).collect()
        };
        assert_eq!(tiers, vec![("Cutpurse".into(), 4, true), ("Second Thug".into(), 9.min(6), false)], "one hostile at the rolled tier, the rest capped");
        // The tavern is already connected, so only one new way out was added.
        let names: Vec<String> = w.neighbors(street).unwrap().into_iter().map(|(_, n)| n).collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[test]
    fn a_sheet_gives_gear_skills_and_money() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let s: SheetIn = serde_json::from_value(json!({
            "tier": 3, "strong": ["stealth", "lockpicking"], "weak": ["melee"],
            "gear": [ { "name": "short knife", "kind": "weapon", "quality": "ordinary", "equipped": true },
                      { "name": "spare knife", "kind": "weapon", "quality": "crude", "equipped": true },
                      { "name": "oilskin coat", "kind": "clothing", "quality": "ordinary", "equipped": true } ],
            "abilities": [ { "name": "Shadowstep", "what": "slips between shadows" } ],
            "wealth": "poor"
        }))
        .unwrap();
        w.apply_sheet(&mut Referee::seeded(2), p, &s).unwrap();
        let (tier, stealth): (i32, i32) = w.db.query_row("SELECT tier, stealth FROM entities WHERE id = ?1", params![p], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((tier, stealth), (3, 11));
        let drawn: i64 = w.db.query_row("SELECT COUNT(*) FROM items WHERE owner_id = ?1 AND category = 'weapons' AND equipped = 1", params![p], |r| r.get(0)).unwrap();
        assert_eq!(drawn, 1, "one weapon in hand");
        let money = w.balance(w.purse(p).unwrap()).unwrap();
        assert!((40..=150).contains(&money));
        w.apply_sheet(&mut Referee::seeded(2), p, &s).unwrap();
        assert_eq!(w.balance(w.purse(p).unwrap()).unwrap(), money, "only once");
    }

    #[test]
    fn journeys_lay_real_roads() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let place = w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        let town = w.area_of(place).unwrap();
        let j: JourneyIn = serde_json::from_value(json!({
            "exists": true, "name": "Saltmarsh", "kind": "settlement", "wealth": "modest", "size": "village", "danger": 1, "summary": "A wool village.",
            "legs": [ { "through": "The Grey Moors", "kind": "wilds", "terrain": "hills", "km": 18, "danger": 3, "summary": "" },
                      { "through": null, "kind": "settlement", "terrain": "road", "km": 6, "danger": 1, "summary": "" } ]
        }))
        .unwrap();
        let dest = w.apply_journey(town, &j, "walk").unwrap().unwrap();
        let plan = w.plan_travel(town, dest, Method::Walk).unwrap().unwrap();
        assert_eq!(plan.legs.len(), 2, "through the moors, then the road");
        let mut arrived = 0;
        for seed in 0..30 {
            let w2 = World::in_memory().unwrap();
            let p2 = w2.add_entity("player", "Wren", None, 2).unwrap();
            let place2 = w2.apply_start(&mut Referee::seeded(3), p2, &start()).unwrap();
            let town2 = w2.area_of(place2).unwrap();
            let d2 = w2.apply_journey(town2, &j, "walk").unwrap().unwrap();
            let out = w2.journey(&mut Referee::seeded(seed), p2, d2, "walk").unwrap();
            if out.arrived {
                arrived += 1;
                assert_eq!(w2.entity_location(p2).unwrap(), Some(d2));
            } else {
                assert!(out.encounter.is_some());
            }
        }
        assert!(arrived > 5, "most quiet roads get you there ({arrived} of 30)");
        // On foot, open water on the way becomes the shore path.
        let wet: JourneyIn = serde_json::from_value(json!({
            "exists": true, "name": "Gull Rock", "kind": "landmark", "danger": 1,
            "legs": [ { "through": null, "kind": "landmark", "terrain": "sea", "km": 8, "danger": 1, "summary": "" } ]
        }))
        .unwrap();
        let rock = w.apply_journey(town, &wet, "walk").unwrap().unwrap();
        assert!(w.plan_travel(town, rock, Method::Walk).unwrap().is_some());
        let none: JourneyIn = serde_json::from_value(json!({ "exists": false, "name": "Atlantis", "legs": [] })).unwrap();
        assert!(w.apply_journey(town, &none, "walk").unwrap().is_none());
    }

    #[test]
    fn everyday_purchases_have_a_category() {
        assert_eq!(guess_category("a pint of ale"), Some("drink"));
        assert_eq!(guess_category("a room for the night"), Some("lodging"));
        assert_eq!(guess_category("strange idol"), None);
    }
}
