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

/// Names models reach for over and over. Never shown to the model up front (that would only
/// plant them); a Cartographer answer that uses one is asked again with just the names it used.
pub const OVERUSED: [&str; 28] = [
    "elara", "lyra", "kael", "kaelen", "caelan", "seraphina", "thorne", "elias", "silas", "aria", "lysandra", "zephyr", "eldrin", "aldric", "vex", "elowen",
    "lirael", "liora", "nyx", "theron", "cassian", "isolde", "valerius", "aurelia", "evander", "sylas",
    // This model's own habit: nine of one world's 28 named people were Bram or Bramley.
    "bram", "bramley",
];

/// People in a new cast whose first name someone in the world already has (or nearly: Bram and
/// Bramley), returned as that first name, once each. Only named people who matter are checked;
/// a "Weary traveler" sharing a word with a "Weary peat barge captain" is no clash.
#[cfg(test)]
fn taken_names(cast: &[CastIn], existing: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in clashes(cast, existing) {
        let w = first_word(&cast[i].name).to_string();
        if !out.iter().any(|x| x.eq_ignore_ascii_case(&w)) {
            out.push(w);
        }
    }
    out
}

/// A built place's summary as the Cartographer wrote it, without what it copied of its <place>
/// brief beyond the place itself: the wider place's line ("Part of Moscow (settlement): ...")
/// and the list of where it connects. Copied, they filled most of the 400 characters a summary
/// may have and cut it off mid sentence (friend's logs, Dec 2026).
fn own_summary(written: &str, parent: Option<&str>) -> String {
    let mut cut = written.len();
    let mut marks = vec!["Already connected to:".to_string()];
    if let Some(p) = parent.map(str::trim).filter(|p| !p.is_empty()) {
        marks.push(format!("Part of {p} ("));
    }
    for m in &marks {
        if let Some(i) = written.find(m.as_str()) {
            cut = cut.min(i);
        }
    }
    written[..cut].trim().to_string()
}

/// The names people in the world already go by, newest first and at most `limit`, for the
/// Cartographer's <names_taken>: told none, it named the people of three streets built side by
/// side after the same two people already standing in the square (friend's logs, Dec 2026).
pub fn names_taken(existing: &[String], limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in existing.iter().rev().map(|n| n.trim()).filter(|n| super::delta::personal_name(n)) {
        if out.len() == limit {
            break;
        }
        if !out.iter().any(|o| o.eq_ignore_ascii_case(n)) {
            out.push(n.to_string());
        }
    }
    out
}

/// After the retry, anyone whose first name still clashes is known by what they are.
pub fn unname_taken(people: &mut [CastIn], existing: &[String]) {
    for i in clashes(people, existing) {
        people[i].name = plain_name(&people[i].what);
    }
}

fn first_word(n: &str) -> &str {
    n.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()).unwrap_or("")
}

/// Which of a cast clash with a first name already in the world, or with someone earlier in the
/// same cast.
pub(crate) fn clashes(cast: &[CastIn], existing: &[String]) -> Vec<usize> {
    // Everyone already in the world with a name of their own, then each new person in turn, so
    // two in one cast clash too. Names, not descriptions: two "Fish Sellers" don't clash.
    let mut theirs: Vec<String> = existing.iter().filter(|n| super::delta::personal_name(n)).map(|n| first_word(n).to_lowercase()).filter(|w| w.len() >= 3).collect();
    let mut out = Vec::new();
    // Anyone with a name of their own, mind or not: playtest 3 had four Garricks, most of them
    // without a mind, so the check never saw them.
    let named = |p: &CastIn| {
        let first = first_word(&p.name).to_lowercase();
        !p.personality.trim().is_empty() || (super::delta::personal_name(&p.name) && !super::words::mentions(&p.what, &first))
    };
    for (i, p) in cast.iter().enumerate().filter(|(_, p)| named(p)) {
        let mine = first_word(&p.name).to_lowercase();
        // The very same full name is that person (someone the card or Codex already has), not a
        // clash. A lone first name isn't enough to say so: four different Garricks once came in
        // that way.
        let same = p.name.split_whitespace().count() >= 2 && existing.iter().any(|e| e.trim().eq_ignore_ascii_case(p.name.trim()));
        let clash = !same && mine.len() >= 3 && theirs.iter().any(|t| *t == mine || (t.len().min(mine.len()) >= 4 && (t.starts_with(&mine) || mine.starts_with(t.as_str()))));
        if clash {
            out.push(i);
        } else if mine.len() >= 3 {
            theirs.push(mine);
        }
    }
    out
}

/// The overused names in these names, once each, as they were written.
pub fn overused<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        for w in n.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            if OVERUSED.contains(&w.to_lowercase().as_str()) && !out.iter().any(|x| x.eq_ignore_ascii_case(w)) {
                out.push(w.to_string());
            }
        }
    }
    out
}

/// Anyone who still has an overused name after the retry is known by what they are instead,
/// so the name never enters the world.
#[cfg(test)]
pub fn unname_overused(people: &mut [CastIn]) {
    for p in people {
        if !overused([p.name.as_str()]).is_empty() {
            p.name = plain_name(&p.what);
        }
    }
}

/// "a nervous clerk, ink on his cuffs" as a name: "Nervous clerk".
/// The head of the description: past a lone word before a comma ("Weary, sun-beaten traveler"),
/// stopped where it starts describing ("in a grease-stained apron", "with a pack mule"), at
/// most four whole words.
pub fn plain_name(what: &str) -> String {
    let t = what.trim();
    let t = t.split([';', '.']).next().unwrap_or("").trim();
    let parts: Vec<&str> = t.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    let head = match parts.as_slice() {
        [one, two, ..] if one.split_whitespace().count() < 2 => format!("{one} {two}"),
        [one, ..] => one.to_string(),
        [] => String::new(),
    };
    // "for the", "of the": a name that ran on into what they do ("Junior clerk for the toll
    // house" was cut to "Junior clerk for the" in playtest 3).
    const STOPS: [&str; 17] = ["who", "that", "with", "in", "from", "carrying", "wearing", "holding", "whose", "at", "for", "of", "to", "on", "by", "near", "behind"];
    let mut words: Vec<&str> = Vec::new();
    for (i, w) in head.split_whitespace().enumerate() {
        if i == 0 && ["a", "an", "the"].contains(&w.to_lowercase().as_str()) {
            continue;
        }
        let lw = w.to_lowercase();
        // "with a pack mule", or what they're doing ("looking for scrap", "traveling alone").
        if words.len() >= 2 && STOPS.contains(&lw.as_str()) || !words.is_empty() && lw.len() > 5 && lw.ends_with("ing") || words.len() >= 4 {
            break;
        }
        words.push(w);
    }
    while words.last().is_some_and(|w| ["a", "an", "the", "and", "or", "of", "for", "to", "at", "by", "on", "in"].contains(&w.to_lowercase().as_str())) {
        words.pop();
    }
    let t = words.join(" ");
    let mut c = t.chars();
    let name: String = match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    };
    if name.is_empty() { "Stranger".into() } else { name }
}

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

/// The words that tell a place apart, without articles, "old", or what kind of place it is:
/// "The Old Saltery" and "the Saltery" are both {saltery}, "Sarn River" and "The River Sarn"
/// are {sarn}. Possessives keep their name ("Mother Ock's" is {mother, ock}).
pub(crate) fn place_words(name: &str) -> (std::collections::BTreeSet<String>, std::collections::BTreeSet<String>) {
    const FILLER: [&str; 8] = ["the", "a", "an", "of", "and", "old", "ye", "olde"];
    const PLAIN: &[&str] = &[
        "river", "street", "row", "lane", "road", "square", "market", "inn", "tavern", "house", "hall",
        "shop", "cookshop", "yard", "quay", "dock", "docks", "wharf", "pier", "bridge", "gate", "tower", "keep", "chapel", "temple", "church", "mill", "store",
        "warehouse", "stall", "stalls", "office", "stair", "stairs", "steps", "walk", "way", "alley", "place", "corner", "end", "side", "lodge",
        "beach", "shore", "strand", "sands", "cove", "bay", "harbor", "harbour", "bath", "baths", "bathhouse", "spa",
    ];
    let words: Vec<String> = simplify(name).split(' ').filter(|w| !w.is_empty() && *w != "s" && !FILLER.contains(w)).map(|w| w.trim_end_matches('s').to_string()).collect();
    let plain: Vec<String> = PLAIN.iter().map(|p| p.trim_end_matches('s').to_string()).collect();
    let (kinds, rest): (Vec<String>, Vec<String>) = words.into_iter().partition(|w| plain.contains(w));
    (rest.into_iter().collect(), kinds.into_iter().collect())
}

/// A name every building can have a place by ("the Cellar", "Back Room", "the Kitchen"): it
/// names a part of somewhere, so it's only the same place as one close by.
pub(crate) fn room_like(name: &str) -> bool {
    const ROOMS: &[&str] = &[
        "cellar", "kitchen", "loft", "hayloft", "attic", "back", "front", "room", "common", "storeroom", "store", "pantry", "larder", "scullery", "courtyard", "yard",
        "garden", "upstair", "downstair", "basement", "vault", "chamber", "study", "bedroom", "parlor", "parlour", "taproom", "tap", "privy", "landing", "corridor",
        "hallway", "hall", "stairwell", "stair", "balcony", "roof", "rooftop", "washroom", "bunkroom", "dormitory", "gallery", "cloister", "undercroft", "crypt",
        "cell", "office", "upper", "lower", "main", "private", "guest", "servant", "quarter", "floor", "ground", "first", "second", "top",
    ];
    let words: Vec<String> = simplify(name).split(' ').filter(|w| !w.is_empty() && !["the", "a", "an", "of", "s"].contains(w)).map(|w| w.trim_end_matches('s').to_string()).collect();
    !words.is_empty() && words.iter().all(|w| ROOMS.contains(&w.as_str()))
}

/// Whether a name that find_location reads as `place` is a part of it rather than the place in
/// other words: "The Saltery Yard" of The Saltery is (it adds a kind of place), "the old
/// Saltery" isn't.
fn names_a_part(name: &str, place: &str) -> bool {
    place_words(name).1 != place_words(place).1
}

/// A shop is a holding. Its key, ledger and deed can still be carried.
fn names_premises(name: &str) -> bool {
    let words = super::words::normalize(name);
    let head = words.split_whitespace().next_back().unwrap_or("");
    matches!(head, "shop" | "store" | "tavern" | "inn" | "bakery" | "brewery" | "workshop" | "warehouse" | "farm" | "ranch" | "estate" | "restaurant" | "business" | "clinic" | "bookshop")
        && !["portable", "miniature", "toy", "model", "deed", "map", "key", "keys", "title", "license", "permit", "picture", "photo", "painting"].iter().any(|w| words.split_whitespace().any(|t| t == *w))
}

/// Everyday tools and sticks people fight with when they have to.
fn improvised(name: &str) -> bool {
    const TOOLS: [&str; 24] = [
        "hook", "boathook", "gaff", "knife", "club", "cudgel", "staff", "pole", "pitchfork", "sickle", "hammer", "crowbar", "hatchet", "cleaver", "shovel", "spade",
        "oar", "quarterstaff", "stick", "rod", "scythe", "billhook", "mallet", "wrench",
    ];
    let n = name.to_lowercase();
    n.split(|c: char| !c.is_alphanumeric()).any(|w| TOOLS.contains(&w) || w.ends_with("hook"))
}

/// Letters to change to turn one word into the other.
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut prev = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let cur = row[j];
            row[j] = (row[j] + 1).min(row[j - 1] + 1).min(prev + usize::from(a[i - 1] != b[j - 1]));
            prev = cur;
        }
    }
    row[b.len()]
}

/// The Crafter now and then misspells a thing from the description it was given ("boohook" for
/// the boathook). A long word that isn't in the description but is a letter or two off one
/// that is, starting the same, is that word.
pub fn mend_names(sheet: &mut SheetIn, source: &str) {
    let known: Vec<String> = source.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 5).map(String::from).collect();
    let mend = |name: &str| -> String {
        name.split(' ')
            .map(|w| {
                let lw = w.to_lowercase();
                if lw.len() < 5 || !lw.chars().all(char::is_alphabetic) || known.contains(&lw) {
                    return w.to_string();
                }
                match known.iter().filter(|k| k.chars().next() == lw.chars().next() && k.len().abs_diff(lw.len()) <= 2 && edits(k, &lw) <= 2).min_by_key(|k| edits(k, &lw)) {
                    Some(k) if w.chars().next().is_some_and(char::is_uppercase) => {
                        let mut c = k.chars();
                        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
                    }
                    Some(k) => k.clone(),
                    None => w.to_string(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    for g in &mut sheet.gear {
        g.name = mend(&g.name);
    }
    for a in &mut sheet.abilities {
        a.name = mend(&a.name);
    }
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
    } else if has(&["room", "bed", "bunk", "cot", "hammock", "loft", "lodging", "stay", "night", "nights"]) {
        Some("lodging")
    } else if has(&["bath", "shave", "haircut", "passage", "ride", "fare"]) {
        Some("service")
    } else if has(&["sword", "knife", "dagger", "axe", "bow", "arrows", "spear", "mace", "club", "crossbow", "pistol", "gun", "rifle"]) {
        Some("weapons")
    } else if has(&["armor", "armour", "helmet", "shield", "mail", "breastplate", "gambeson"]) {
        Some("armor")
    } else if has(&[
        "rope", "torch", "lantern", "hammer", "pick", "shovel", "lockpicks", "tools", "flint", "oil", "float", "net", "nets", "hook", "hooks", "line", "bucket",
        "sack", "bag", "pot", "needle", "saw", "chisel", "chain", "lock", "candle", "candles", "tinderbox", "pole", "oar", "oars", "ladder", "crowbar",
    ]) {
        Some("tools")
    } else if has(&[
        "pitch", "tar", "cork", "timber", "wood", "plank", "planks", "canvas", "sailcloth", "cloth", "leather", "nails", "twine", "cord", "thread", "wax", "glue", "iron",
        "copper", "tin", "resin", "hide", "hides",
    ]) {
        Some("materials")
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
    #[serde(default)]
    pub kind: String,
    /// Moods that strengthen it.
    #[serde(default)]
    pub fuel: Vec<String>,
    #[serde(default)]
    pub power: String,
}

pub const ABILITY_KINDS: [&str; 8] = ["attack", "defend", "heal", "move", "sense", "control", "illusion", "other"];
pub const ABILITY_POWER: [&str; 4] = ["minor", "moderate", "major", "legendary"];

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
    /// The coins the description or the opening says they have, as written; empty when unsaid.
    #[serde(default)]
    pub money: String,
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

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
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
    /// Only for people who could matter; they get a mind (see minds.rs).
    #[serde(default)]
    pub personality: String,
    #[serde(default)]
    pub goals: Vec<String>,
    /// The rare person or creature who can do something extraordinary.
    #[serde(default)]
    pub abilities: Vec<NpcAbilityIn>,
}

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
pub struct NpcAbilityIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub power: String,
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

impl StartIn {
    /// The player already has a sheet. A duplicate here is neither a new
    /// person nor a reason to redraw the whole location. Holder numbers
    /// are one-based indices in the original people array.
    pub(crate) fn exclude_player(&mut self, player: &str) {
        let key = simplify(player);
        if key.is_empty() { return; }
        let mut holders = Vec::with_capacity(self.people.len());
        let mut next = 0;
        self.people.retain(|p| {
            if simplify(&p.name) == key {
                holders.push(None);
                return false;
            }
            next += 1;
            holders.push(Some(next));
            true
        });
        if self.people.len() == holders.len() { return; }
        self.items.retain_mut(|item| {
            let Some(index) = item.holder.and_then(|h| h.checked_sub(1)) else { return true };
            match holders.get(index) {
                Some(None) => false, // the player's own gear comes from their sheet
                Some(&Some(id)) => { item.holder = Some(id); true }
                None => true,
            }
        });
    }
}

impl StartIn {
    /// The opening as its first request answers it, for the second to carry on from when the
    /// answer itself no longer matches (a name put right, the player's own entry dropped).
    pub(crate) fn outline(&self) -> String {
        let (a, p) = (&self.area, &self.place);
        json!({
            "area": { "name": a.name, "kind": a.kind, "wealth": a.wealth, "size": a.size, "danger": a.danger },
            "place": { "name": p.name, "kind": p.kind, "light": p.light, "summary": p.summary },
            "exits": self.exits.iter().map(|e| json!({ "name": e.name, "kind": e.kind, "way": e.way, "hidden": e.hidden })).collect::<Vec<_>>(),
            "people": self.people,
            "items": self.items.iter().map(|i| json!({ "name": i.name, "category": i.category, "value": i.value, "holder": i.holder, "for_sale": i.for_sale, "hidden": i.hidden })).collect::<Vec<_>>(),
            "features": self.features.iter().map(|f| json!({ "name": f.name, "kind": f.kind, "hidden": f.hidden, "danger": f.danger })).collect::<Vec<_>>()
        })
        .to_string()
    }

    /// The ways on, by name, for `details_schema`.
    pub(crate) fn exit_names(&self) -> Vec<String> {
        self.exits.iter().map(|e| clean(&e.name, 60)).filter(|n| !n.is_empty()).collect()
    }

    /// Puts the second request's answer where it belongs.
    pub(crate) fn fill(&mut self, d: &DetailsIn) {
        self.area.summary = d.area.clone();
        for e in &mut self.exits {
            e.summary = d.exit(&e.name).unwrap_or_default().to_string();
        }
    }
}

/// What an opening leaves out until its first reply is written, because nothing in that reply
/// reads it: what the wider place is like, and each place a way on leads to. Only the places
/// built next are made from it (place_brief).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct DetailsIn {
    #[serde(default)]
    pub area: String,
    /// By the exit's name.
    #[serde(default)]
    pub exits: std::collections::HashMap<String, String>,
}

impl DetailsIn {
    fn exit(&self, name: &str) -> Option<&str> {
        let key = simplify(name);
        self.exits.get(name).or_else(|| self.exits.iter().find(|(n, _)| simplify(n) == key).map(|(_, s)| s)).map(String::as_str)
    }
}

/// The places around an opening that still have no words of their own (World::blanks).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, serde::Serialize)]
pub struct Blanks {
    pub area: Option<i64>,
    pub exits: Vec<(i64, String)>,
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
    /// A spot a short walk away inside the place the player is in: no road to lay.
    #[serde(default)]
    pub nearby: bool,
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
    /// The most any one thing here is worth, goods for sale aside (one of VALUES).
    pub finest: &'static str,
}

/// How fine the finest thing in a place is. Mostly what its people could own; now and then luck,
/// or the danger that kept others away, left something better.
fn roll_finest(referee: &mut Referee, wealth: usize, danger: i32) -> &'static str {
    let luck = referee.rarity().threat_bonus();
    let kept = if danger >= 7 { 2 } else if danger >= 4 { 1 } else { 0 };
    match luck + kept + if wealth >= 5 { 2 } else if wealth >= 3 { 1 } else { 0 } {
        0 => "ordinary",
        1 | 2 => "costly",
        3 | 4 => "precious",
        _ => "priceless",
    }
}

/// Holds a place's things to its finest. What's for sale is a trader's business, and what the
/// story already told of (`told`: the request, with the card and the Codex) is as fine as it says.
pub fn temper(items: &mut [ItemIn], finest: &str, told: &str) {
    let rank = |v: &str| VALUES.iter().position(|x| *x == v).unwrap_or(1);
    let told = format!(" {} ", simplify(told));
    for it in items.iter_mut().filter(|i| !i.for_sale && rank(&i.value) > rank(finest)) {
        let name = simplify(&it.name);
        if name.is_empty() || !told.contains(&format!(" {name} ")) {
            it.value = finest.into();
        }
    }
}

/// Rolls what a place may hold from what kind of place it is and how dangerous.
pub fn roll_budget(referee: &mut Referee, kind: &str, danger: i32, wealth: usize) -> Budget {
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
        finest: roll_finest(referee, wealth, d),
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
        "abilities": arr(
            obj(json!({
                "name": name(),
                "what": text(240),
                "kind": { "enum": ABILITY_KINDS },
                "fuel": arr(json!({ "enum": &super::growth::MOODS[1..] }), 0, 3),
                "power": { "enum": ABILITY_POWER }
            })),
            0,
            4
        ),
        "money": text(40),
        "wealth": { "enum": WEALTH }
    }))
}

fn exit_schema() -> Value {
    obj(json!({ "name": name(), "kind": { "enum": PLACE_KINDS }, "way": { "enum": WAYS }, "summary": text(200), "hidden": int(0, 10) }))
}

/// A way on in the opening: what's there comes with the opening's details.
fn start_exit_schema() -> Value {
    obj(json!({ "name": name(), "kind": { "enum": PLACE_KINDS }, "way": { "enum": WAYS }, "hidden": int(0, 10) }))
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
        "trade": arr(json!({ "enum": CATEGORIES }), 0, 4),
        "personality": text(200),
        "goals": arr(text(100), 0, 2),
        "abilities": arr(obj(json!({ "name": text(40), "kind": { "enum": ABILITY_KINDS }, "power": { "enum": ABILITY_POWER } })), 0, 2)
    }))
}

/// An item is its name and what the engine needs to know of it. It was once asked for a sentence
/// about itself too, and so was every feature: nothing ever read them, and they were half of what
/// a place's furnishings took to write.
fn item_schema(people: usize) -> Value {
    // Counted from 1: the model counts people the way people do (it was off by one from 0).
    let holder = if people == 0 { json!({ "type": "null" }) } else { json!({ "anyOf": [{ "type": "null" }, int(1, people as i64)] }) };
    obj(json!({
        "name": name(),
        "category": { "enum": CATEGORIES },
        "value": { "enum": VALUES },
        "holder": holder,
        "for_sale": { "type": "boolean" },
        "hidden": int(0, 10)
    }))
}

fn feature_schema() -> Value {
    obj(json!({ "name": name(), "kind": { "enum": FEATURE_KINDS }, "hidden": int(0, 10), "danger": int(0, 10) }))
}

/// The opening's first request: everything its first reply can show or act on. What's left is
/// `details_schema`.
pub fn start_schema() -> Value {
    obj(json!({
        "area": obj(json!({ "name": name(), "kind": { "enum": AREA_KINDS }, "wealth": { "enum": WEALTH }, "size": { "enum": SIZES }, "danger": int(0, 10) })),
        "place": obj(json!({ "name": name(), "kind": { "enum": PLACE_KINDS }, "light": { "enum": ["bright", "dim", "dark"] }, "summary": text(400) })),
        "exits": arr(start_exit_schema(), 1, 5),
        "people": arr(cast_schema(10), 0, 8),
        "items": arr(item_schema(8), 0, 10),
        "features": arr(feature_schema(), 0, 6)
    }))
}

/// The opening's second request, with a line for each of these exits under its own name.
pub fn details_schema(exits: &[String]) -> Value {
    let mut props = serde_json::Map::new();
    props.insert("area".into(), text(400));
    let ways: serde_json::Map<String, Value> = exits.iter().map(|n| (n.clone(), text(200))).collect();
    // An object with nothing in it would let the model write anything there.
    if !ways.is_empty() {
        props.insert("exits".into(), obj(Value::Object(ways)));
    }
    obj(Value::Object(props))
}

/// Token room for `details_schema`'s answer at its longest.
pub fn details_tokens(exits: usize) -> u32 {
    140 + 80 * exits as u32
}

#[cfg(test)]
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

/* A place is built in three calls (Ai::build_place), so idle work interrupted for the player's
   turn loses one stage at most: the place and its ways on, then its people, then what's in it.
   Each later stage reads the earlier answers as its own conversation. */

pub fn build_place_schema(b: &Budget) -> Value {
    obj(json!({
        "place": obj(json!({ "light": { "enum": ["bright", "dim", "dark"] }, "summary": text(400) })),
        "exits": arr(exit_schema(), b.exits_min, b.exits_max)
    }))
}

pub fn build_people_schema(b: &Budget) -> Value {
    let people = b.people_max + b.hostiles;
    obj(json!({ "people": arr(cast_schema(10), b.hostiles, people.max(b.hostiles)) }))
}

/// `people` is how many the people stage really made, so a "holder" can't point past them.
pub fn build_things_schema(b: &Budget, people: usize) -> Value {
    obj(json!({ "items": arr(item_schema(people), 0, b.items_max), "features": arr(feature_schema(), 0, b.features_max) }))
}

impl Budget {
    /// The same roll, trimmed for a place the player is walking into right now and waiting on:
    /// fewer bystanders and furnishings to write, so the story carries on sooner. The danger is
    /// never trimmed (hostiles stay as rolled), nor the ways on a place must have.
    pub fn hurried(mut self) -> Budget {
        self.people_max = self.people_max.min(2);
        self.items_max = self.items_max.min(3);
        self.features_max = self.features_max.min(2);
        self.exits_max = self.exits_max.min(3).max(self.exits_min);
        self
    }

    /// Token room for each stage's answer: enough for every part at its longest.
    pub fn place_tokens(&self) -> u32 {
        180 + 90 * self.exits_max as u32
    }
    pub fn people_tokens(&self) -> u32 {
        80 + 260 * (self.people_max + self.hostiles) as u32
    }
    pub fn things_tokens(&self) -> u32 {
        60 + 60 * self.items_max as u32 + 50 * self.features_max as u32
    }
}

/// The kinds of spot a short walk inside a town can reach.
pub const SPOT_KINDS: [&str; 8] = ["building", "street", "square", "yard", "market", "dock", "landmark", "other"];

/// A "far" answer whose whole road is a short walk, asked from inside a town, is a spot in that
/// town ("the eel house behind the quay" once came back as its own settlement half an hour
/// away). Anything with a real road stays a journey.
pub fn short_trip_in_town(mut j: JourneyIn, in_town: bool) -> JourneyIn {
    let km: f64 = j.legs.iter().map(|l| l.km).sum();
    if in_town && j.exists && !j.nearby && !j.legs.is_empty() && km < 3.0 {
        j.nearby = true;
        j.kind = if j.kind == "landmark" { "landmark".into() } else { "building".into() };
        j.legs.clear();
    }
    j
}

/// The kind of spot in a town a name says it is ("the Half Tide inn", "Cordage Street", "the
/// fish market", "Salt Lantern Baths"), or None when the name doesn't say.
pub fn spot_kind_of(name: &str) -> Option<&'static str> {
    let words: Vec<String> = name.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    if has(&[
        "inn", "tavern", "alehouse", "taproom", "pub", "house", "hall", "shop", "chandlery", "chandler", "cookshop", "bakery", "smithy", "forge", "temple", "shrine",
        "chapel", "church", "registry", "office", "bank", "guildhall", "warehouse", "baths", "bathhouse", "brothel", "stable", "stables", "apothecary", "workshop",
        "store", "emporium", "lodge", "hostel", "counting", "customs", "tannery", "brewery", "mill", "jail", "gaol", "barracks",
    ]) {
        Some("building")
    } else if has(&["street", "row", "lane", "alley", "steps", "stair", "stairs"]) {
        Some("street")
    } else if has(&["square", "plaza", "green"]) {
        Some("square")
    } else if has(&["market", "bazaar", "fair", "stalls"]) {
        Some("market")
    } else if has(&["quay", "dock", "docks", "wharf", "pier", "jetty", "landing", "waterfront"]) {
        Some("dock")
    } else if has(&["yard", "courtyard"]) {
        Some("yard")
    } else {
        None
    }
}

/// In a town, somewhere named as a spot in a town is in this one, a short walk away, whatever
/// the Cartographer says, unless the words name another town ("the inn at Fenford"). Playtest 4's
/// first turn, "push into the Half Tide" (the card's inn on the quay), became a settlement two
/// hours away past the cliffs, and every later visit to the inn went there.
pub fn in_town_spot(mut j: JourneyIn, in_town: bool, asked: &str) -> JourneyIn {
    // A known but unrelated place selected by the cartographer must not
    // replace the room the player named or supply its description.
    let name = simplify(asked);
    if in_town && j.exists && (matches!(name.as_str(), "elevator" | "lift") ||
        [" room", " lab", " laboratory", " chamber", " office"].iter().any(|suffix|name.ends_with(suffix))) {
        if !super::scene_change::may_mean(asked, &j.name) {
            j.name = clean(asked, 60);
            j.summary.clear();
            j.kind = spot_kind_of(asked).unwrap_or("other").into();
        } else if !j.nearby {
            j.kind = spot_kind_of(asked).unwrap_or("other").into();
        }
        j.nearby = true;
        j.legs.clear();
        return j;
    }
    if !in_town || j.nearby || !j.exists {
        return j;
    }
    let Some(kind) = spot_kind_of(asked).or_else(|| spot_kind_of(&j.name)) else { return j };
    j.nearby = true;
    j.kind = kind.into();
    j.legs.clear();
    j
}

/// Two shapes: a spot a short walk away inside the place the player is in ("nearby" true, no
/// road to lay), or a far destination with the legs of the road there.
pub fn journey_schema() -> Value {
    let far = obj(json!({
        "exists": { "type": "boolean" },
        "nearby": { "const": false },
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
    }));
    let near = obj(json!({
        "exists": { "type": "boolean" },
        "nearby": { "const": true },
        "name": name(),
        "kind": { "enum": SPOT_KINDS },
        "summary": text(300)
    }));
    json!({ "anyOf": [near, far] })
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
        let tx = self.tx()?;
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
        // Strong is skilled, weak is untrained; the rest start where everyone does (growth.rs).
        for skill in SKILLS {
            match level(skill) {
                1 => self.set_skill_rank(entity, skill, 3)?,
                -1 => self.set_skill_rank(entity, skill, 0)?,
                _ => {}
            }
        }
        let base = tier * 3;
        let sense = |skill: &str| -> Result<i32> { Ok(base + super::growth::rank_bonus(self.skill_rank(entity, skill)?).round() as i32) };
        self.db
            .execute(
                "UPDATE entities SET tier = ?2, perception = ?3, stealth = ?4, wits = ?5 WHERE id = ?1",
                params![entity, tier, sense("perception")?, sense("stealth")?, sense("insight")?],
            )
            .map_err(err)?;
        let mut weapon_drawn = false;
        for g in s.gear.iter().take(10) {
            let n = clean(&g.name, 60);
            if n.is_empty() || names_premises(&n) {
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
            // A working tool carried as a weapon (a boathook, a cudgel, a cleaver) is worth what
            // the tool is: playtest 3's deckhand started with a boathook priced as a sword and
            // sold it on day one for more than a week's wages.
            let value = base_value(if kind == "weapon" && improvised(&n) { "tools" } else { category }, "ordinary");
            self.db
                .execute(
                    "INSERT INTO items (name, owner_id, quality, equipped, category, value, tier) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![n, entity, quality_number(quality), equipped, category, value, gear_tier],
                )
                .map_err(err)?;
        }
        for a in s.abilities.iter().take(4) {
            let n = clean(&a.name, 60);
            if !n.is_empty() {
                let fuel: Vec<&str> = a.fuel.iter().map(|f| f.trim()).filter(|f| super::growth::MOODS.contains(f)).take(3).collect();
                self.db
                    .execute(
                        "INSERT INTO abilities (entity_id, name, detail, kind, fuel, power) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![entity, n, clean(&a.what, 240), pick(&ABILITY_KINDS, &a.kind, "other"), fuel.join(","), pick(&ABILITY_POWER, &a.power, "moderate")],
                    )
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
        // As much as they're said to have, when it's said; otherwise what their wealth suggests.
        let currency: Vec<(String, i64)> = self.coins()?;
        let coins = super::holdings::parse_money(&s.money, &currency).unwrap_or_else(|| referee.range(lo, hi));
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
        let mut stmt = self.db.prepare("SELECT id, name FROM locations WHERE kind != 'waypoint' ORDER BY id").map_err(err)?;
        let rows: Vec<(i64, String)> = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(err)?.filter_map(|r| r.ok()).collect();
        if let Some((id, _)) = rows.iter().find(|(_, n)| simplify(n) == want) {
            return Ok(Some(*id));
        }
        // The same place in other words: "the old Saltery" is The Saltery, "Sarn River" is The
        // River Sarn, "Mother Ock's Cookshop" is Mother Ock's. Only when exactly one place fits
        // (or one of several is named as the same kind of place), and never on the generic words
        // alone ("the market" isn't the Fish Market).
        let (mine, kinds) = place_words(name);
        if mine.is_empty() {
            return Ok(None);
        }
        // What kind of place it is may be left out, but can't differ: the North Gate is not the
        // North Stair.
        let fits: Vec<(i64, bool)> = rows
            .iter()
            .filter_map(|(id, n)| {
                let (theirs, their_kinds) = place_words(n);
                (theirs == mine && (kinds.is_subset(&their_kinds) || their_kinds.is_subset(&kinds))).then_some((*id, their_kinds == kinds))
            })
            .collect();
        if fits.len() == 1 {
            return Ok(Some(fits[0].0));
        }
        // Several could be meant ("the old Saltery" fits The Saltery and The Saltery Yard): the
        // one named as the same kind of place, if just one is.
        let same: Vec<i64> = fits.iter().filter(|f| f.1).map(|f| f.0).collect();
        Ok(if same.len() == 1 { Some(same[0]) } else { None })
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

    /// Every person's name the world has, living or dead, the player included.
    pub fn people_names(&self) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT name FROM entities").map_err(err)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Where someone arriving at an area actually stands: the spot inside it that the way in
    /// reaches (a road straight from the area to one of its own places), built ones first. None
    /// when this isn't an area, when the area itself is where its people are (built as a place),
    /// or when nothing inside it is joined to it.
    pub fn entry_spot(&self, id: i64) -> Result<Option<i64>> {
        let kind = self.location_kind(id)?;
        if !AREA_KINDS.contains(&kind.as_str()) {
            return Ok(None);
        }
        let people: i64 = self
            .db
            .query_row("SELECT COUNT(*) FROM entities WHERE location_id = ?1 AND alive = 1 AND kind != 'player'", params![id], |r| r.get(0))
            .map_err(err)?;
        if people > 0 {
            return Ok(None);
        }
        self.db
            .query_row(
                "SELECT l.id FROM locations l JOIN routes r ON (r.a = ?1 AND r.b = l.id) OR (r.b = ?1 AND r.a = l.id)
                 WHERE l.parent_id = ?1 AND r.blocked = 0 ORDER BY l.built DESC, l.id LIMIT 1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)
    }

    /// Places a route joins to this one: (location, name).
    fn neighbors(&self, id: i64) -> Result<Vec<(i64, String)>> {
        let mut stmt = self
            .db
            .prepare("SELECT l.id, l.name FROM routes r JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END WHERE r.a = ?1 OR r.b = ?1")
            .map_err(err)?;
        let rows = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// A known place by this name that the words can mean from `here`. A room's name ("the
    /// Cellar") only means one right by: joined to here, or to a place joined to here (the inn's
    /// kitchen and its common room share one cellar; the smithy down the street has its own).
    /// Any other name means the place with that name wherever it is (find_location), for the
    /// caller to judge whether it's near enough.
    pub fn place_meant_from(&self, here: i64, name: &str) -> Result<Option<i64>> {
        if !room_like(name) {
            return self.find_location(name);
        }
        let want = simplify(name);
        let first = self.neighbors(here)?;
        if let Some((id, _)) = first.iter().find(|(id, n)| *id != here && simplify(n) == want) {
            return Ok(Some(*id));
        }
        for (next, _) in &first {
            if let Some((id, _)) = self.neighbors(*next)?.iter().find(|(id, n)| *id != here && simplify(n) == want) {
                return Ok(Some(*id));
            }
        }
        Ok(None)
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
        // Another town down the road sits beside this one, not inside it.
        let parent = match (kind, self.town_of(from)?) {
            ("settlement", Some(town)) => self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![town], |r| r.get::<_, Option<i64>>(0)).map_err(err)?,
            _ => parent,
        };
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
            // A name, never "A traveling peddler" (playtest 3).
            let n = super::delta::label(&clean(&p.name, 60));
            if n.is_empty() {
                ids.push(None);
                continue;
            }
            // Someone the world already has by their full name is that person, not a twin.
            if super::delta::personal_name(&n) && n.split_whitespace().count() >= 2 && self.person_named(&n)?.is_some() {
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
            // Someone who could matter gets a mind: the Performer gives them an inner life.
            self.seed_mind(id, &p.personality, &p.goals, &attitude)?;
            // An ability named after the person isn't a name for an ability.
            for a in p.abilities.iter().take(2).filter(|a| !a.name.trim().is_empty() && simplify(&a.name) != simplify(&p.name)) {
                let kind = if ABILITY_KINDS.contains(&a.kind.as_str()) { a.kind.as_str() } else { "other" };
                let power = if ABILITY_POWER.contains(&a.power.as_str()) { a.power.as_str() } else { "moderate" };
                // Power follows strength: a common thug can't wield a legend's gift.
                let most = match tier {
                    ..=2 => 0,
                    3..=4 => 1,
                    5..=6 => 2,
                    _ => 3,
                };
                let power = ABILITY_POWER[ABILITY_POWER.iter().position(|p| *p == power).unwrap_or(1).min(most)];
                self.db
                    .execute("INSERT INTO abilities (entity_id, name, kind, power) VALUES (?1, ?2, ?3, ?4)", params![id, clean(&a.name, 40), kind, power])
                    .map_err(err)?;
            }
            if !hostile {
                self.open_shop(id, &p.trade, loc, referee)?;
            }
            if seen && !p.hidden {
                self.learn("entity", id, KNOWN)?;
            }
            ids.push(Some(id));
        }
        // In the opening scene (no budget), what the player character already carries is theirs,
        // not a copy in someone else's hands; and coins are never things, only the ledger holds
        // money.
        let theirs: Vec<String> = match self.player()?.filter(|_| budget.is_none()) {
            Some(p) => {
                let mut stmt = self.db.prepare("SELECT name FROM items WHERE owner_id = ?1").map_err(err)?;
                let rows = stmt.query_map(params![p], |r| r.get::<_, String>(0)).map_err(err)?;
                rows.collect::<std::result::Result<Vec<String>, _>>().map_err(err)?.iter().map(|n| simplify(n)).collect()
            }
            None => Vec::new(),
        };
        for it in items.iter().take(budget.map(|b| b.items_max).unwrap_or(10)) {
            let n = clean(&it.name, 60);
            let s = simplify(&n);
            let copy = theirs.iter().any(|t| *t == s || (t.len() >= 4 && s.contains(t.as_str())) || (s.len() >= 4 && t.contains(s.as_str())));
            if n.is_empty() || super::delta::is_money(&n) || copy {
                continue;
            }
            let category = pick(&CATEGORIES, &it.category, "other");
            // Everyday goods top out at costly; only fine things can be precious or priceless.
            let worth = match pick(&VALUES, &it.value, "ordinary") {
                "precious" | "priceless" if !matches!(category, "luxury" | "magic" | "weapons" | "armor" | "animals") => "costly",
                w => w,
            };
            let value = base_value(category, worth);
            let holder = it.holder.and_then(|h| h.checked_sub(1)).and_then(|h| ids.get(h).copied().flatten());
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
        let tx = self.tx()?;
        let area_name = clean(&s.area.name, 60);
        let area_kind = pick(&AREA_KINDS, &s.area.kind, "region");
        let danger = s.area.danger.clamp(0, 10);
        let area = match self.find_location(&area_name)? {
            Some(id) => id,
            None => {
                // Somewhere new inside a town the world already has (a New Life opening in a
                // yard on the beach of the last life's town) goes in that town, not beside it.
                let said = format!("{} {}", s.area.summary, s.place.summary);
                let parent = if area_kind == "settlement" || area_kind == "region" { None } else { self.town_named_in(&said)? };
                let id = self.add_location(parent, area_kind, if area_name.is_empty() { "The Region" } else { &area_name }, danger, "generated")?;
                self.set_place(id, &s.area.summary, "")?;
                if area_kind == "settlement" {
                    self.add_settlement(id, wealth_index(&s.area.wealth), size_index(&s.area.size))?;
                }
                id
            }
        };
        let place_name = clean(&s.place.name, 60);
        // A place the world already has (a New Life opening where the last life walked) is that
        // place, not a second one built beside it.
        let existing = if place_name.is_empty() { None } else { self.find_location(&place_name)? };
        let place = if place_name.is_empty() || simplify(&place_name) == simplify(&self.location_name(area)?) {
            area
        } else if let Some(id) = existing {
            id
        } else {
            self.add_location(Some(area), pick(&PLACE_KINDS, &s.place.kind, "other"), &place_name, danger, "generated")?
        };
        let was_built = self.is_built(place)? && (existing.is_some() || place == area);
        if !was_built {
            self.set_place(place, &s.place.summary, pick(&["bright", "dim", "dark"], &s.place.light, "dim"))?;
        }
        let mut names: Vec<String> = self.neighbors(place)?.iter().map(|(_, n)| simplify(n)).collect();
        names.push(simplify(&self.location_name(place)?));
        for e in s.exits.iter().take(5) {
            let key = simplify(&e.name);
            if key.is_empty() || names.contains(&key) {
                continue;
            }
            names.push(key);
            // A way to somewhere the world already has joins up with it, if it's in this town;
            // a namesake in another town is somewhere else. A room's name only means a place
            // right by, and a name that comes back as this very place is it in other words or a
            // part of it of its own (see apply_build).
            let known = match self.place_meant_from(place, &e.name)? {
                Some(there) if there != place && !self.same_town(place, there)? && self.town_of(place)?.is_some() => None,
                other => other,
            };
            match known {
                Some(there) if there != place => {
                    let (terrain, km) = way_terrain(pick(&WAYS, &e.way, "path"));
                    let r = self.add_route(place, there, terrain, km, 0)?;
                    self.learn("route", r, KNOWN)?;
                }
                Some(_) if !names_a_part(&e.name, &self.location_name(place)?) => {}
                _ => {
                    self.add_stub(place, Some(area), e, danger)?;
                }
            }
        }
        if was_built {
            // Already furnished: only people the opening adds who aren't there already.
            let here: Vec<String> = self.present_names(place)?.iter().map(|n| simplify(n)).collect();
            let newcomers: Vec<CastIn> = s.people.iter().filter(|p| !here.contains(&simplify(&p.name)) && self.person_named(&p.name).ok().flatten().is_none()).cloned().collect();
            self.furnish(referee, place, &newcomers, &[], &[], None, true)?;
        } else {
            self.furnish(referee, place, &s.people, &s.items, &s.features, None, true)?;
        }
        self.db.execute("UPDATE locations SET built = 1 WHERE id = ?1", params![place]).map_err(err)?;
        self.move_entity(player, place)?;
        let eye: i64 = self.db.query_row("SELECT MAX(perception, tier * 3) FROM entities WHERE id = ?1", params![player], |r| r.get(0)).map_err(err)?;
        self.enter(referee, place, eye as f64, false)?;
        tx.commit().map_err(err)?;
        Ok(place)
    }

    /// What `apply_start` left without words: the area around this place and the places its ways
    /// on lead to, those the world only knows by name.
    pub fn blanks(&self, place: i64) -> Result<Blanks> {
        let area = self
            .db
            .query_row("SELECT a.id FROM locations p JOIN locations a ON a.id = p.parent_id WHERE p.id = ?1 AND a.summary = ''", params![place], |r| r.get(0))
            .optional()
            .map_err(err)?;
        let mut stmt = self
            .db
            .prepare(
                "SELECT DISTINCT l.id, l.name FROM routes r JOIN locations l ON l.id = CASE WHEN r.a = ?1 THEN r.b ELSE r.a END
                 WHERE (r.a = ?1 OR r.b = ?1) AND l.built = 0 AND l.summary = '' ORDER BY l.id",
            )
            .map_err(err)?;
        let rows = stmt.query_map(params![place], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        Ok(Blanks { area, exits: rows.collect::<std::result::Result<_, _>>().map_err(err)? })
    }

    /// Fills those in, except any that got words of their own meanwhile. Call with the turn set.
    pub fn describe(&self, b: &Blanks, d: &DetailsIn) -> Result<()> {
        let tx = self.tx()?;
        let put = |id: i64, name: Option<&str>, said: &str| {
            self.db.execute("UPDATE locations SET summary = ?2 WHERE id = ?1 AND summary = '' AND name = COALESCE(?3, name)", params![id, said, name]).map_err(err)
        };
        if let Some(id) = b.area {
            put(id, None, &clean(&d.area, 400))?;
        }
        for (id, name) in &b.exits {
            put(*id, Some(name), &clean(d.exit(name).unwrap_or_default(), 200))?;
        }
        tx.commit().map_err(err)
    }

    /// A place filled in ahead of the player. Returns false (and changes nothing) if it was
    /// already built, so two builds of the same place can't both land.
    pub fn apply_build(&self, referee: &mut Referee, loc: i64, b: &BuildIn, budget: &Budget) -> Result<bool> {
        if self.is_built(loc)? {
            return Ok(false);
        }
        let tx = self.tx()?;
        let summary: String = self.db.query_row("SELECT summary FROM locations WHERE id = ?1", params![loc], |r| r.get(0)).map_err(err)?;
        let parent: Option<i64> = self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![loc], |r| r.get(0)).map_err(err)?;
        let parent_name = match parent {
            Some(p) => Some(self.location_name(p)?),
            None => None,
        };
        let written = own_summary(&b.place.summary, parent_name.as_deref());
        let summary = if written.is_empty() { summary } else { written };
        self.set_place(loc, &summary, pick(&["bright", "dim", "dark"], &b.place.light, "dim"))?;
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
            // A place with this name elsewhere in the world is the same place: link to it, when
            // it's really next door. Somewhere in another town or out on the road is reached by
            // travel, the long way: a doorway from Ostermill's square onto the Tow Road once
            // made the four hour walk home take half an hour (playtest 3).
            // A name that comes back as this very place is never a way from here to here: "the
            // old Saltery" is this place in other words, "The Saltery Yard" a part of it of its
            // own. A room's name is only a place right by (place_meant_from).
            match self.place_meant_from(loc, &e.name)? {
                Some(existing) if existing != loc => {
                    if self.same_town(loc, existing)? {
                        let (terrain, km) = way_terrain(pick(&WAYS, &e.way, "path"));
                        self.add_route(loc, existing, terrain, km, 0)?;
                    }
                }
                Some(_) if !names_a_part(&e.name, &self.location_name(loc)?) => {}
                _ => {
                    self.add_stub(loc, parent.or(Some(loc)), e, danger)?;
                }
            }
            names.push(key);
            added += 1;
        }
        // Checked again against the world as it is now: two places built side by side each
        // checked against the world before the other was in it.
        let mut people = b.people.clone();
        let existing = self.people_names()?;
        // The Cartographer already checked style against the card and lore.
        // Only actual collisions can have changed since then.
        unname_taken(&mut people, &existing);
        self.furnish(referee, loc, &people, &b.items, &b.features, Some(budget), false)?;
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
            let detail: String = self.db.query_row("SELECT detail FROM entities WHERE id = ?1", params![e.id], |r| r.get(0)).map_err(err)?;
            let activity = self.doing_now(e.id)?;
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
        let things: Vec<(String, i64, i32)> = rows.iter().map(|(_, _, cat, value, quality, tcat, tval)| (tcat.clone().unwrap_or_else(|| cat.clone()), tval.unwrap_or(*value).max(1), *quality)).collect();
        let fair = self.fair_prices(loc, &things.iter().map(|(c, b, q)| (c.as_str(), *b, *q)).collect::<Vec<_>>())?;
        Ok(rows.into_iter().zip(fair).map(|((id, name, ..), fair)| (id, name, (fair as f64 * (1.0 + greed / 400.0)).round() as i64)).collect())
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
        let tx = self.tx()?;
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

    /// A spot a short walk from where the player stands, in the same town or place: made if it
    /// isn't known yet (a name for now; built when they get there), with a short way to it.
    /// Returns the spot.
    pub fn apply_nearby(&self, here: i64, j: &JourneyIn) -> Result<Option<i64>> {
        let n = clean(&j.name, 60);
        if !j.exists || n.is_empty() {
            return Ok(None);
        }
        let tx = self.tx()?;
        // Only a place in this town (or right by, for a room's name) is a short walk away: a
        // known place of that name somewhere else gets no 300 m road from here; a spot by that
        // name is made here instead.
        let known = match self.place_meant_from(here, &n)? {
            Some(id) if id == here || self.same_town(here, id)? => Some(id),
            _ => None,
        };
        let spot = match known {
            Some(id) => id,
            None => {
                let parent = match self.town_of(here)? {
                    Some(t) => Some(t),
                    None => self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![here], |r| r.get::<_, Option<i64>>(0)).map_err(err)?.or(Some(here)),
                };
                let id = self.add_location(parent, pick(&SPOT_KINDS, &j.kind, "other"), &n, self.danger_of(here)?, "generated")?;
                self.db.execute("UPDATE locations SET built = 0, summary = ?2 WHERE id = ?1", params![id, clean(&j.summary, 300)]).map_err(err)?;
                id
            }
        };
        if spot != here && self.km_between(here, spot)?.is_none() {
            let r = self.add_route(here, spot, "road", 0.3, 0)?;
            self.learn("route", r, KNOWN)?;
        }
        self.learn("location", spot, KNOWN)?;
        tx.commit().map_err(err)?;
        Ok(Some(spot))
    }

    /// Sets out for a far place: out to the open area first, then leg by leg along known roads,
    /// hour by hour, until they arrive or something stops them. Call with the turn set.
    pub fn journey(&self, referee: &mut Referee, player: i64, dest: i64, method: &str) -> Result<JourneyOut> {
        let mut out = JourneyOut::default();
        let pname: String = self.db.query_row("SELECT name FROM entities WHERE id = ?1", params![player], |r| r.get(0)).map_err(err)?;
        let dest_name = self.location_name(dest)?;
        let Some(here) = self.entity_location(player)? else { return Ok(out) };
        let start = self.area_of(here)?;
        // Already there: nothing to tell. Told "is already in Enclave Transit Annex" as the
        // outcome of seeing someone out through a door, the narrator was handed a line that
        // says nothing happened, beside a <here> naming the spot (friend's logs, Dec 2026).
        if start == dest {
            eprintln!("[world] {pname} is already in {dest_name}: no journey");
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
        // The way they asked for, or else whatever gets them there: from where they stand, or
        // else out through the wider area they're in. Each way is tried once, from each start
        // once; journeys never teleport.
        let mut methods: Vec<Method> = Vec::with_capacity(4);
        for m in [method, Method::Walk, Method::Ride, Method::Ship] {
            if m != Method::Teleport && !methods.contains(&m) {
                methods.push(m);
            }
        }
        let froms: &[i64] = if here == start { &[here] } else { &[here, start] };
        let mut plan = None;
        'find: for &from in froms {
            for &m in &methods {
                if let Some(p) = self.plan_travel(from, dest, m)? {
                    plan = Some((from, p));
                    break 'find;
                }
            }
        }
        let Some((from, plan)) = plan else {
            out.lines.push(format!("{pname} wants to go to {dest_name}, but knows no way there."));
            return Ok(out);
        };
        self.move_entity(player, from)?;
        let before = self.now()?;
        let mut trip = self.travel(referee, player, &plan)?;
        // A town or other area is a container: arriving puts them at the spot the way in reaches.
        let mut entry = None;
        if trip.arrived && let Some(spot) = self.entry_spot(trip.location)? {
            self.move_entity(player, spot)?;
            trip.location = spot;
            entry = Some(self.location_name(spot)?);
        }
        let took = describe_span(self.now()? - before, trip.nights);
        let how = match plan.method {
            Method::Ride => "riding",
            Method::Cart => "by cart",
            Method::Ship => "by ship",
            Method::Fly => "flying",
            _ => "on foot",
        };
        // Whoever travels with the player is there too.
        self.bring_party(player)?;
        if trip.arrived {
            let at = entry.map(|e| format!(", arriving at {e}")).unwrap_or_default();
            if plan.hours < 0.75 && trip.nights == 0 {
                out.lines.push(format!("{pname} goes to {dest_name} {how}, {took}{at}."));
            } else {
                out.lines.push(format!("{pname} travels to {dest_name} {how}, {took} on the road{at}."));
            }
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
        let n = super::delta::label(&clean(&x.name, 60));
        // Who they are, never where they are: a name that's a place in the world ("The swamp
        // between Grelt Fen and Sunken Abbey") becomes what they are.
        let n = if n.is_empty() || self.find_location(&n)?.is_some() || simplify(&n) == simplify(&self.location_name(at)?) { plain_name(&x.what) } else { n };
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
            // A fight the player didn't start is still a fight: Try Again goes back to the moment
            // it began, not further.
            if hostile {
                self.mark_checkpoint("a fight started")?;
            }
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
}

fn attr(s: &str) -> String {
    s.replace('"', "'").replace(['<', '>'], "")
}

/// "two days", "five hours", "about an hour", "a few minutes".
fn describe_span(minutes: i64, nights: u32) -> String {
    let hours = (minutes as f64 / 60.0).round() as i64;
    if nights > 0 || hours >= 24 {
        let days = (minutes as f64 / 1440.0).ceil().max(1.0) as i64;
        if days == 1 { "a day".into() } else { format!("{days} days") }
    } else if minutes < 15 {
        "a few minutes".into()
    } else if minutes < 45 {
        "about half an hour".into()
    } else if hours <= 1 {
        "about an hour".into()
    } else {
        format!("{hours} hours")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taken_names_are_the_newest_personal_names_once_each() {
        let existing: Vec<String> = ["Dmitri Volkov", "a nervous clerk", "Yelena Petrova", "YELENA PETROVA", "Boris"].iter().map(|s| s.to_string()).collect();
        assert_eq!(names_taken(&existing, 10), vec!["Boris".to_string(), "YELENA PETROVA".to_string(), "Dmitri Volkov".to_string()]);
        assert_eq!(names_taken(&existing, 1), vec!["Boris".to_string()]);
    }

    #[test]
    fn a_built_summary_keeps_only_the_place_itself() {
        let copied = "The main artery leading north, lined with grand buildings. Part of Moscow (settlement): Moscow, the sprawling capital of the USSR, is a city of stark";
        assert_eq!(own_summary(copied, Some("Moscow")), "The main artery leading north, lined with grand buildings.");
        assert_eq!(own_summary("A quiet yard. Already connected to: Red Square", None), "A quiet yard.");
        // Nothing of its own left: the caller keeps the summary the place had.
        assert_eq!(own_summary("Part of Moscow (settlement): the capital.", Some("Moscow")), "");
        // "Part of" in its own words is the place's own.
        assert_eq!(own_summary("Part of the old wall still stands here.", Some("Moscow")), "Part of the old wall still stands here.");
    }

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
                { "name": "ledger", "what": "a thick ledger", "category": "luxury", "value": "ordinary", "holder": 1, "for_sale": false, "hidden": 0 },
                { "name": "bottle of rum", "what": "dark rum", "category": "drink", "value": "costly", "holder": 1, "for_sale": true, "hidden": 0 },
                { "name": "tallow candle", "what": "a stub of candle", "category": "tools", "value": "cheap", "holder": null, "for_sale": false, "hidden": 0 }
            ],
            "features": [ { "name": "smoky hearth", "what": "a fire that smokes", "kind": "object", "hidden": 0, "danger": 0 } ]
        }))
        .unwrap()
    }

    #[test]
    fn an_opening_is_asked_for_in_two_parts() {
        let s = start_schema();
        assert!(s["properties"]["area"]["properties"].get("summary").is_none() && s["properties"]["place"]["properties"].get("summary").is_some());
        for part in ["exits", "items", "features"] {
            let props = &s["properties"][part]["items"]["properties"];
            assert!(props.get("name").is_some() && props.get("summary").is_none() && props.get("what").is_none(), "{part}");
        }
        assert!(s["properties"]["people"]["items"]["properties"].get("goals").is_some(), "the first reply can show them");
        let mut st = start();
        let second = details_schema(&st.exit_names());
        assert_eq!(second["properties"]["exits"]["required"], json!(["Harbor Street", "Cellar"]));
        assert!(details_schema(&[])["properties"].get("exits").is_none(), "nothing there is left open");
        // The answer goes on from an outline that reads back as the same opening.
        let again: StartIn = serde_json::from_str(&st.outline()).unwrap();
        assert_eq!((again.people.len(), again.items[1].holder, again.exits[1].hidden), (2, Some(1), 6));
        assert!(again.area.summary.is_empty() && again.place.summary == st.place.summary);
        let d: DetailsIn = serde_json::from_value(json!({ "area": "Rain and herring.", "exits": { "the cellar": "Dry, for once." } })).unwrap();
        st.fill(&d);
        assert_eq!((st.area.summary.as_str(), st.exits[0].summary.as_str(), st.exits[1].summary.as_str()), ("Rain and herring.", "", "Dry, for once."));
    }

    #[test]
    fn details_fill_only_what_is_still_blank() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let whole = w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        assert_eq!(w.blanks(whole).unwrap(), Blanks::default());
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let bare: StartIn = serde_json::from_str(&start().outline()).unwrap();
        let place = w.apply_start(&mut Referee::seeded(3), p, &bare).unwrap();
        let b = w.blanks(place).unwrap();
        assert!(b.area.is_some());
        assert_eq!(b.exits.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(), ["Harbor Street", "Cellar"]);
        w.db.execute("UPDATE locations SET summary = 'Built since.' WHERE id = ?1", params![b.exits[0].0]).unwrap();
        w.describe(&b, &serde_json::from_value(json!({ "area": "Rain and herring.", "exits": { "Harbor Street": "Late.", "Cellar": "Dry, for once." } })).unwrap()).unwrap();
        let said = |id: i64| w.db.query_row("SELECT summary FROM locations WHERE id = ?1", params![id], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!((said(b.area.unwrap()), said(b.exits[0].0), said(b.exits[1].0)), ("Rain and herring.".into(), "Built since.".into(), "Dry, for once.".into()));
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
    fn the_opening_never_copies_the_players_things_or_makes_coins_items() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let sheet: SheetIn = serde_json::from_value(json!({
            "tier": 2, "gear": [{ "name": "belt knife", "kind": "weapon", "quality": "ordinary", "equipped": true }, { "name": "letter of introduction", "kind": "other", "quality": "ordinary", "equipped": false }],
            "money": "four coppers", "wealth": "comfortable"
        }))
        .unwrap();
        w.apply_sheet(&mut Referee::seeded(1), p, &sheet).unwrap();
        assert_eq!(w.balance(w.purse(p).unwrap()).unwrap(), 4, "the opening said four coppers, so it's four, not what 'comfortable' would roll");
        let mut st = start();
        st.items.extend(serde_json::from_value::<Vec<ItemIn>>(json!([
            { "name": "Letter of Introduction", "what": "the player's letter", "category": "other", "value": "cheap", "holder": 1, "for_sale": false, "hidden": 0 },
            { "name": "Short Belt Knife", "what": "a knife", "category": "weapons", "value": "ordinary", "holder": 1, "for_sale": false, "hidden": 0 },
            { "name": "Copper Coins", "what": "four coppers", "category": "other", "value": "cheap", "holder": 1, "for_sale": false, "hidden": 0 }
        ])).unwrap());
        w.apply_start(&mut Referee::seeded(3), p, &st).unwrap();
        let names: Vec<String> = {
            let mut stmt = w.db.prepare("SELECT name FROM items WHERE owner_id IS NULL OR owner_id != ?1").unwrap();
            stmt.query_map(params![p], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        };
        assert!(names.contains(&"ledger".to_string()), "the place's own things stay: {names:?}");
        assert!(!names.iter().any(|n| n.contains("Letter") || n.contains("Knife") || n.contains("Coins")), "{names:?}");
    }

    #[test]
    fn finds_are_as_fine_as_the_dice_allow() {
        let mut r = Referee::seeded(5);
        let mut tally = std::collections::HashMap::new();
        for _ in 0..2000 {
            *tally.entry(roll_budget(&mut r, "building", 1, 2).finest).or_insert(0) += 1;
        }
        assert!(tally["ordinary"] > 1000 && tally.contains_key("costly"), "{tally:?}");
        assert!(tally.get("priceless").copied().unwrap_or(0) < 40, "{tally:?}");
        let rich = (0..400).filter(|_| roll_budget(&mut r, "dungeon", 8, 5).finest == "ordinary").count();
        assert_eq!(rich, 0, "a deadly, wealthy place is worth the trouble");
        let item = |name: &str, value: &str, for_sale: bool| ItemIn { name: name.into(), value: value.into(), for_sale, ..Default::default() };
        let mut items = vec![item("Gold Idol", "priceless", false), item("tin cup", "cheap", false), item("Silk Bolt", "precious", true), item("The Sunken Crown", "priceless", false)];
        temper(&mut items, "costly", "<lore>Everyone knows the sunken crown lies here.</lore>");
        assert_eq!(items.iter().map(|i| i.value.as_str()).collect::<Vec<_>>(), ["costly", "cheap", "precious", "priceless"]);
    }

    fn built_with_exits(w: &World, loc: i64, exits: &[&str]) {
        let budget = Budget { people_max: 0, hostiles: 0, hostile_tier: 1, items_max: 0, features_max: 0, exits_min: 0, exits_max: 4, hidden: 0, finest: "priceless" };
        let exits: Vec<serde_json::Value> = exits.iter().map(|n| json!({ "name": n, "kind": "room", "way": "door", "summary": "", "hidden": 0 })).collect();
        let b: BuildIn = serde_json::from_value(json!({ "place": { "light": "dim", "summary": "" }, "exits": exits, "people": [], "items": [], "features": [] })).unwrap();
        w.db.execute("UPDATE locations SET built = 0 WHERE id = ?1", params![loc]).unwrap();
        assert!(w.apply_build(&mut Referee::seeded(1), loc, &b, &budget).unwrap());
    }

    fn joined_to(w: &World, loc: i64, name: &str) -> Vec<i64> {
        w.neighbors(loc).unwrap().into_iter().filter(|(_, n)| n == name).map(|(id, _)| id).collect()
    }

    #[test]
    fn a_place_is_never_joined_to_itself() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let place = w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        let town = w.town_of(place).unwrap();
        let saltery = w.add_location(town, "building", "The Saltery", 0, "story").unwrap();
        built_with_exits(&w, saltery, &["The Saltery Yard", "the old Saltery"]);
        assert!(joined_to(&w, saltery, "the old Saltery").is_empty(), "the place itself in other words is no place of its own");
        let selfish: i64 = w.db.query_row("SELECT COUNT(*) FROM routes WHERE a = b", [], |r| r.get(0)).unwrap();
        assert_eq!(selfish, 0);
        let yard = joined_to(&w, saltery, "The Saltery Yard");
        assert_eq!(yard.len(), 1, "the yard is a place of its own");
        assert_ne!(yard[0], saltery);
        assert!(w.add_route(saltery, saltery, "door", 0.01, 0).is_err());
    }

    #[test]
    fn a_rooms_name_is_only_the_room_close_by() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let inn = w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        let town = w.town_of(inn).unwrap();
        // The opening gave the inn a cellar.
        let cellar = joined_to(&w, inn, "Cellar")[0];
        // The inn's kitchen, off its common room, shares the inn's cellar.
        let kitchen = w.add_location(Some(inn), "room", "Kitchen", 0, "story").unwrap();
        w.add_route(inn, kitchen, "door", 0.01, 0).unwrap();
        built_with_exits(&w, kitchen, &["the cellar"]);
        assert_eq!(joined_to(&w, kitchen, "Cellar"), vec![cellar]);
        // The smithy down the street has a cellar of its own.
        let street = w.find_location("Harbor Street").unwrap().unwrap();
        let smithy = w.add_location(town, "building", "Hobb's Smithy", 0, "story").unwrap();
        w.add_route(street, smithy, "door", 0.01, 0).unwrap();
        built_with_exits(&w, smithy, &["Cellar"]);
        let own = joined_to(&w, smithy, "Cellar");
        assert_eq!(own.len(), 1);
        assert_ne!(own[0], cellar, "never the inn's");
        assert!(room_like("the Back Room") && room_like("Servants' Quarters") && !room_like("Harbor Street") && !room_like("The Saltery Yard"));
    }

    #[test]
    fn a_spot_nearby_is_never_a_road_into_another_town() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let place = w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        let town = w.town_of(place).unwrap();
        let fenford = w.add_location(None, "settlement", "Fenford", 2, "story").unwrap();
        let theirs = w.add_location(Some(fenford), "building", "The Weigh House", 0, "story").unwrap();
        let j: JourneyIn = serde_json::from_value(json!({ "exists": true, "nearby": true, "name": "The Weigh House", "kind": "building", "summary": "Scales and clerks." })).unwrap();
        let spot = w.apply_nearby(place, &j).unwrap().unwrap();
        assert_ne!(spot, theirs);
        assert_eq!(w.town_of(spot).unwrap(), town);
        assert_eq!(w.km_between(place, theirs).unwrap(), None, "no 300 m road to Fenford");
        assert_eq!(w.km_between(place, spot).unwrap(), Some(0.3));
    }

    #[test]
    fn a_spot_down_the_street_is_made_inside_the_town() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let place = w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        let town = w.area_of(place).unwrap();
        let j: JourneyIn = serde_json::from_value(json!({ "exists": true, "nearby": true, "name": "The Weigh House", "kind": "building", "summary": "Scales and clerks." })).unwrap();
        let spot = w.apply_nearby(place, &j).unwrap().unwrap();
        assert_eq!(w.town_of(spot).unwrap(), Some(town));
        assert!(!w.is_built(spot).unwrap(), "built when the player gets there");
        let out = w.journey(&mut Referee::seeded(1), p, spot, "walk").unwrap();
        assert!(out.arrived && out.lines[0].contains("goes to The Weigh House on foot, a few minutes"), "{:?}", out.lines);
        assert_eq!(w.entity_location(p).unwrap(), Some(spot));
        // Asked again, it's the same place.
        assert_eq!(w.apply_nearby(place, &j).unwrap(), Some(spot));
    }

    #[test]
    fn arriving_at_a_town_puts_you_where_the_road_comes_in() {
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Brimford", 1, "authored").unwrap();
        let square = w.add_location(Some(town), "square", "Market Square", 1, "authored").unwrap();
        let far = w.add_location(None, "settlement", "Highmere", 1, "authored").unwrap();
        for r in [w.add_route(town, square, "road", 0.5, 0).unwrap(), w.add_route(town, far, "road", 10.0, 0).unwrap()] {
            w.learn("route", r, "known").unwrap();
        }
        // The same two places joined twice is still one way.
        assert_eq!(w.add_route(far, town, "forest", 30.0, 3).unwrap(), w.add_route(town, far, "road", 10.0, 0).unwrap());
        let p = w.add_entity("player", "Bram", Some(far), 2).unwrap();
        // A safe road (danger 0): nothing stops the walk.
        let out = w.journey(&mut Referee::seeded(4), p, town, "walk").unwrap();
        assert!(out.arrived, "{:?}", out.lines);
        assert_eq!(w.entity_location(p).unwrap(), Some(square), "{:?}", out.lines);
        assert!(out.lines[0].contains("arriving at Market Square") && out.lines[0].contains("on the road"), "{:?}", out.lines);
        // A town whose people stand in it (built as one place) is where you arrive.
        let q = w.add_entity("npc", "Gate Guard", Some(town), 2).unwrap();
        assert_eq!(w.entry_spot(town).unwrap(), None);
        w.db.execute("UPDATE entities SET alive = 0 WHERE id = ?1", params![q]).unwrap();
        assert_eq!(w.entry_spot(town).unwrap(), Some(square));
    }

    #[test]
    fn a_short_far_answer_from_inside_a_town_is_a_spot_in_it() {
        let j: JourneyIn = serde_json::from_value(json!({
            "exists": true, "nearby": false, "name": "Eel House", "kind": "settlement", "wealth": "poor", "size": "hamlet", "danger": 1, "summary": "Eels and smoke.",
            "legs": [{ "through": null, "kind": "settlement", "terrain": "road", "km": 2.2, "danger": 1, "summary": "Behind the quay." }]
        }))
        .unwrap();
        let k = short_trip_in_town(j.clone(), true);
        assert!(k.nearby && k.kind == "building" && k.legs.is_empty());
        assert!(!short_trip_in_town(j.clone(), false).nearby, "from the wilds it's still a journey");
        let mut far = j;
        far.legs[0].km = 14.0;
        assert!(!short_trip_in_town(far, true).nearby, "a real road stays a road");
    }

    #[test]
    fn an_inn_named_from_inside_a_town_is_in_that_town() {
        // Playtest 4: "push into the Half Tide" came back as a settlement two hours away.
        let j: JourneyIn = serde_json::from_value(json!({
            "exists": true, "nearby": false, "name": "Half Tide", "kind": "settlement", "wealth": "poor", "size": "hamlet", "danger": 2, "summary": "Past the cliffs.",
            "legs": [{ "through": null, "kind": "settlement", "terrain": "road", "km": 9.0, "danger": 2, "summary": "Along the cliffs." }]
        }))
        .unwrap();
        assert!(!in_town_spot(j.clone(), true, "the Half Tide").nearby, "a bare name says nothing about what it is");
        let cabin = in_town_spot(j.clone(), true, "Elevator");
        assert!(cabin.nearby && cabin.name == "Elevator" && cabin.summary.is_empty() && cabin.legs.is_empty());
        // The same room by its full name keeps what was written about it.
        let mut lab = j.clone();
        lab.name = "Mineral Laboratory B".into();
        lab.summary = "Rows of humming tanks.".into();
        let lab = in_town_spot(lab, true, "the mineral lab");
        assert!(lab.nearby && lab.name == "Mineral Laboratory B" && lab.summary == "Rows of humming tanks.");
        assert_eq!(in_town_spot(j.clone(), true, "the harbor office").kind, "building");
        let k = in_town_spot(j.clone(), true, "the Half Tide inn");
        assert!(k.nearby && k.kind == "building" && k.legs.is_empty());
        assert_eq!(in_town_spot(j.clone(), true, "Fishcross market").kind, "market");
        assert_eq!(in_town_spot(j.clone(), true, "Salt Lantern Baths").kind, "building");
        assert!(!in_town_spot(j, false, "the Half Tide inn").nearby, "from the wilds an inn can be a day away");
        assert_eq!(spot_kind_of("Cordage Street"), Some("street"));
        assert_eq!(spot_kind_of("Saltmarsh"), None);
    }

    #[test]
    fn a_new_life_somewhere_new_in_a_known_town_is_inside_it() {
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Marrowick", 2, "authored").unwrap();
        let beach = w.add_location(Some(town), "landmark", "Strandlea beach", 2, "authored").unwrap();
        let fen = w.add_location(None, "settlement", "Fenford", 2, "authored").unwrap();
        let inn = w.add_location(Some(fen), "building", "The Gull", 2, "authored").unwrap();
        assert_eq!(w.find_location("Strandlea").unwrap(), Some(beach), "the strand by any other word");
        assert_eq!(w.town_named_in("A shingle yard on the edge of Marrowick.").unwrap(), Some(town));
        assert!(w.names_other_town("the inn at Fenford", Some(town)).unwrap());
        assert!(!w.names_other_town("the Half Tide inn", Some(town)).unwrap());
        let p = w.add_entity("player", "Ruth", None, 2).unwrap();
        let st: StartIn = serde_json::from_value(json!({
            "area": { "name": "The Shingle Reach", "kind": "landmark", "wealth": "poor", "size": "hamlet", "danger": 1, "summary": "Salvage yards along the shore below Marrowick." },
            "place": { "name": "Reach Salvagers' Yard", "kind": "yard", "light": "bright", "summary": "Ropes and ribs of boats." },
            "exits": [{ "name": "The Gull", "kind": "building", "way": "path", "summary": "An inn.", "hidden": 0 }],
            "people": [], "items": [], "features": []
        }))
        .unwrap();
        let yard = w.apply_start(&mut Referee::seeded(3), p, &st).unwrap();
        assert_eq!(w.town_of(yard).unwrap(), Some(town), "inside Marrowick, not beside it");
        let linked: i64 = w.db.query_row("SELECT COUNT(*) FROM routes WHERE (a = ?1 AND b = ?2) OR (a = ?2 AND b = ?1)", params![yard, inn], |r| r.get(0)).unwrap();
        assert_eq!(linked, 0, "a namesake in another town is not next door");
    }

    #[test]
    fn a_new_life_opening_in_a_known_place_reuses_it() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let place = w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        let people = |w: &World| w.db.query_row("SELECT COUNT(*) FROM entities WHERE kind != 'player'", [], |r| r.get::<_, i64>(0)).unwrap();
        let locations = |w: &World| w.db.query_row("SELECT COUNT(*) FROM locations", [], |r| r.get::<_, i64>(0)).unwrap();
        let (before_people, before_places) = (people(&w), locations(&w));
        // The next life opens in the same tavern, with Oda and one newcomer.
        let q = w.add_entity("player", "Tamsin", None, 2).unwrap();
        w.db.execute("UPDATE entities SET alive = 0 WHERE id = ?1", params![p]).unwrap();
        let mut st = start();
        st.people.truncate(1);
        st.people.push(serde_json::from_value(json!({ "name": "Gull", "what": "a deckhand drying off", "doing": "dripping", "tier": 1, "attitude": "curious" })).unwrap());
        let again = w.apply_start(&mut Referee::seeded(4), q, &st).unwrap();
        assert_eq!(again, place, "the same tavern, not a second one");
        assert_eq!(locations(&w), before_places, "no copies of the tavern or its ways out");
        assert_eq!(people(&w), before_people + 1, "only the newcomer is added: {}", people(&w));
    }

    #[test]
    fn encounters_are_named_for_who_they_are_and_start_a_fight_checkpoint() {
        let w = World::in_memory().unwrap();
        let swamp = w.add_location(None, "waypoint", "The swamp between Grelt Fen and Sunken Abbey", 5, "generated").unwrap();
        let e = Encounter { rarity: super::super::referee::Rarity::Common, nature: Nature::Hostile, threat_tier: 3, danger: 5, terrain: "swamp".into(), at_night: false, camping: false };
        let x: EncounterIn = serde_json::from_value(json!({
            "name": "The swamp between Grelt Fen and Sunken Abbey", "kind": "group", "count": 4,
            "what": "Heavily armed peat smugglers in oilskins", "doing": "waiting", "attitude": "hostile", "approach": "They close in."
        }))
        .unwrap();
        let line = w.apply_encounter(&mut Referee::seeded(1), swamp, &e, &x).unwrap();
        assert!(line.starts_with("They run into Heavily armed peat smugglers"), "{line}");
        assert!(w.fate().unwrap().checkpoint.is_some(), "Try Again has the moment the fight began");
    }

    #[test]
    fn a_first_name_the_world_already_has_is_asked_again() {
        let cast: Vec<CastIn> = serde_json::from_value(json!([
            { "name": "Bramwell Hart", "what": "a stout clerk", "personality": "Fussy." },
            { "name": "Sabine Cray", "what": "the toll keeper", "personality": "Hard." },
            { "name": "Odette Vane", "what": "a net mender", "personality": "Kind." },
            { "name": "Odette Lark", "what": "a weary ferrywoman", "personality": "Tired." },
            { "name": "Weary traveler", "what": "a weary traveler", "personality": "" }
        ]))
        .unwrap();
        let existing = vec!["Bram Lowery".to_string(), "Sabine Cray".to_string(), "Weary peat barge captain".to_string()];
        assert_eq!(taken_names(&cast, &existing), vec!["Bramwell".to_string(), "Odette".to_string()], "Sabine Cray is the same person; the first Odette is fine");
        let mut renamed = cast.clone();
        unname_taken(&mut renamed, &existing);
        assert_eq!(renamed.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["Stout clerk", "Sabine Cray", "Odette Vane", "Weary ferrywoman", "Weary traveler"]);
    }

    #[test]
    fn a_place_is_asked_for_in_three_parts_that_add_up_to_the_whole() {
        let budget = Budget { people_max: 3, hostiles: 1, hostile_tier: 4, items_max: 5, features_max: 4, exits_min: 1, exits_max: 4, hidden: 2, finest: "priceless" };
        let keys = |v: &Value| v["properties"].as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        let whole = keys(&build_schema(&budget));
        let parts: Vec<String> = [build_place_schema(&budget), build_people_schema(&budget), build_things_schema(&budget, 2)].iter().flat_map(keys).collect();
        assert_eq!(parts, whole, "the stages cover every part, in the order the whole place was written in");
        // Each part parses on its own into the same answer type, and they merge into one build.
        let a: BuildIn = serde_json::from_str(r#"{"place":{"light":"dim","summary":"A yard."},"exits":[]}"#).unwrap();
        let b: BuildIn = serde_json::from_str(r#"{"people":[{"name":"Odo","what":"a carter","doing":"","tier":2,"attitude":"","hostile":false,"hidden":false,"trade":[]}]}"#).unwrap();
        let c: BuildIn = serde_json::from_str(r#"{"items":[],"features":[{"name":"Well","what":"","kind":"object","hidden":0,"danger":0}]}"#).unwrap();
        assert_eq!((a.place.light.as_str(), b.people.len(), c.features.len()), ("dim", 1, 1));
        // A holder can only be someone the people stage really made.
        let things = build_things_schema(&budget, 2).to_string();
        assert!(things.contains(r#""maximum":2"#), "{things}");
        assert!(build_things_schema(&budget, 0).to_string().contains(r#""holder":{"type":"null"}"#));
    }

    #[test]
    fn a_place_built_while_the_player_waits_is_leaner_but_no_safer() {
        let budget = Budget { people_max: 4, hostiles: 2, hostile_tier: 5, items_max: 5, features_max: 4, exits_min: 1, exits_max: 4, hidden: 2, finest: "priceless" };
        let lean = budget.clone().hurried();
        assert_eq!((lean.people_max, lean.items_max, lean.features_max, lean.exits_max), (2, 3, 2, 3));
        assert_eq!((lean.hostiles, lean.hostile_tier, lean.exits_min, lean.hidden), (2, 5, 1, 2), "danger and the ways on are as rolled");
        assert!(lean.place_tokens() + lean.people_tokens() + lean.things_tokens() < budget.place_tokens() + budget.people_tokens() + budget.things_tokens());
    }

    #[test]
    fn places_are_built_once_within_their_budget() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        w.apply_start(&mut Referee::seeded(3), p, &start()).unwrap();
        let street = w.find_location("Harbor Street").unwrap().unwrap();
        let budget = Budget { people_max: 1, hostiles: 1, hostile_tier: 4, items_max: 1, features_max: 1, exits_min: 0, exits_max: 1, hidden: 1, finest: "priceless" };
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
        assert_eq!(tiers, vec![("Cutpurse".into(), 4, true), ("Second Thug".into(), 6, false)], "one hostile at the rolled tier, the rest capped");
        // The tavern is already connected, so only one new way out was added.
        let names: Vec<String> = w.neighbors(street).unwrap().into_iter().map(|(_, n)| n).collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[test]
    fn premises_are_not_equipment_but_their_keys_and_deeds_are() {
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Wren", None, 2).unwrap();
        let mut sheet = SheetIn::default();
        for name in ["potion shop", "family farm", "silver rapier", "shop key", "deed to the farm", "miniature shop"] {
            sheet.gear.push(GearIn { name: name.into(), kind: "other".into(), ..Default::default() });
        }
        w.apply_sheet(&mut Referee::seeded(2), p, &sheet).unwrap();
        let mut stmt = w.db.prepare("SELECT name FROM items WHERE owner_id=?1 ORDER BY name").unwrap();
        let actual: Vec<String> = stmt.query_map([p], |r| r.get(0)).unwrap().collect::<std::result::Result<_, _>>().unwrap();
        assert_eq!(actual, ["deed to the farm", "miniature shop", "shop key", "silver rapier"]);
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
        assert_eq!((tier, stealth), (3, 12), "tier 3 base 9, skilled in stealth +3");
        assert_eq!(w.skill_rank(p, "stealth").unwrap(), 3);
        assert_eq!(w.skill_rank(p, "melee").unwrap(), 0, "weak is untrained");
        let (kind, power): (String, String) = w.db.query_row("SELECT kind, power FROM abilities WHERE entity_id = ?1", params![p], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((kind.as_str(), power.as_str()), ("other", "moderate"), "an old style sheet still works");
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

    #[test]
    fn misspelled_gear_is_mended_and_tools_are_priced_as_tools() {
        let mut sh = SheetIn { tier: 2, gear: vec![GearIn { name: "boohook".into(), kind: "weapon".into(), quality: "ordinary".into(), equipped: true }, GearIn { name: "Oilskin coat".into(), kind: "clothing".into(), ..Default::default() }], ..Default::default() };
        mend_names(&mut sh, "A deckhand with a boathook, an oilskin coat and a tinderbox.");
        assert_eq!(sh.gear[0].name, "boathook");
        assert_eq!(sh.gear[1].name, "Oilskin coat");
        assert!(improvised("boathook") && improvised("iron cudgel") && !improvised("longsword"));
        let w = World::in_memory().unwrap();
        let p = w.add_entity("player", "Sefa", None, 2).unwrap();
        w.apply_sheet(&mut Referee::seeded(1), p, &sh).unwrap();
        let value: i64 = w.db.query_row("SELECT value FROM items WHERE name = 'boathook'", [], |r| r.get(0)).unwrap();
        assert_eq!(value, base_value("tools", "ordinary"), "worth what the tool is, still fought with as a weapon");
    }

    #[test]
    fn the_same_place_in_other_words_is_that_place() {
        let w = World::in_memory().unwrap();
        let town = w.add_location(None, "settlement", "Tarnwick", 2, "authored").unwrap();
        let saltery = w.add_location(Some(town), "landmark", "The Saltery", 2, "authored").unwrap();
        let river = w.add_location(Some(town), "landmark", "The River Sarn", 2, "authored").unwrap();
        let ock = w.add_location(Some(town), "building", "Mother Ock's", 2, "authored").unwrap();
        let stair = w.add_location(Some(town), "street", "The North Stair", 2, "authored").unwrap();
        assert_eq!(w.find_location("the old Saltery").unwrap(), Some(saltery));
        assert_eq!(w.find_location("Sarn River").unwrap(), Some(river));
        assert_eq!(w.find_location("Mother Ock's Cookshop").unwrap(), Some(ock));
        assert_eq!(w.find_location("North Stair").unwrap(), Some(stair));
        assert_eq!(w.find_location("the North Gate").unwrap(), None, "another kind of place by the same word is another place");
        assert_eq!(w.find_location("the market").unwrap(), None, "generic words alone name nothing");
    }

    #[test]
    fn names_are_names() {
        assert_eq!(plain_name("junior clerk for the toll house"), "Junior clerk");
        assert_eq!(crate::world::delta::label("A traveling peddler"), "Traveling peddler");
        assert_eq!(crate::world::delta::label("A pair of weary carters"), "Weary carters");
        let cast = vec![
            CastIn { name: "Garrick".into(), what: "a burly laborer".into(), ..Default::default() },
            CastIn { name: "Fish Seller".into(), what: "a fish seller hawking eels".into(), ..Default::default() },
        ];
        let existing = vec!["Garrick".to_string(), "Fish Seller".to_string()];
        assert_eq!(taken_names(&cast, &existing), vec!["Garrick".to_string()], "a second Garrick, mind or not; a second fish seller is just another fish seller");
    }
}
