//! Owning things: houses, businesses, land, whole towns (economy.rs keeps the money).
//!
//! - **Buying or renting.** A building has an owner (whoever runs it or lives there) or stands
//!   vacant and is sold by the town. Owners have to be talked into selling (greed helps); the
//!   price follows the local cost of living. Asking for "a house in town" when none is named
//!   finds one for sale. Renting pays a daily rent to the owner instead.
//! - **Businesses run themselves, day by day,** when Rust catches them up: takings from the
//!   town's size, wealth, prosperity, unrest and demand for what it sells, the business's size,
//!   pricing and reputation, and how well it's staffed (and by whom). Costs are upkeep and
//!   wages, paid from the business's own till. Unpaid staff quit. Without a manager or the
//!   owner working there, it runs at three quarters, and dishonest staff skim, which only an
//!   audit can catch. Bad weeks happen: break-ins, spoiled stock, fires.
//! - **Running it** (`manage`): collect the takings, put money in, set prices, expand, repair,
//!   audit the books, sell it.
//! - **Towns** are holdings too: taxes instead of takings. Heavy taxes pay more and breed
//!   unrest; unrest saps prosperity, brings riots and in the end can throw the owner out. Funding
//!   walls, a watch, a market or roads changes the town itself once built.

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use super::clock::DAY;
use super::economy::WORLD_ACCOUNT;
use super::referee::Referee;
use super::resolve::Body;
use super::{err, Result, World};

/// Kinds of holding: words that name it, base value in a modest town, daily takings and upkeep
/// as shares of its value, staff needed per size, the skill its work needs, what it sells.
struct BusinessKind {
    kind: &'static str,
    words: &'static [&'static str],
    value: i64,
    takings: f64,
    upkeep: f64,
    staff: f64,
    skill: &'static str,
    sells: &'static str,
}

const KINDS: [BusinessKind; 16] = [
    BusinessKind { kind: "inn", words: &["inn", "lodge", "hostel", "guesthouse"], value: 60_000, takings: 0.008, upkeep: 0.002, staff: 3.0, skill: "persuasion", sells: "lodging" },
    BusinessKind { kind: "tavern", words: &["tavern", "pub", "alehouse", "bar", "taproom", "saloon"], value: 40_000, takings: 0.008, upkeep: 0.002, staff: 2.0, skill: "persuasion", sells: "drink" },
    BusinessKind { kind: "smithy", words: &["smithy", "forge", "blacksmith", "armory", "armourer"], value: 35_000, takings: 0.008, upkeep: 0.0018, staff: 1.0, skill: "crafting", sells: "weapons" },
    BusinessKind { kind: "clinic", words: &["clinic", "apothecary", "infirmary", "herbalist"], value: 30_000, takings: 0.007, upkeep: 0.0015, staff: 1.0, skill: "medicine", sells: "medicine" },
    BusinessKind { kind: "stable", words: &["stable", "stables", "livery"], value: 25_000, takings: 0.006, upkeep: 0.0015, staff: 1.0, skill: "riding", sells: "animals" },
    BusinessKind { kind: "mill", words: &["mill", "bakery", "brewery"], value: 30_000, takings: 0.006, upkeep: 0.0015, staff: 1.0, skill: "crafting", sells: "food" },
    BusinessKind { kind: "workshop", words: &["workshop", "carpenter", "tannery", "weaver", "tailor", "potter"], value: 25_000, takings: 0.007, upkeep: 0.0015, staff: 1.0, skill: "crafting", sells: "tools" },
    // A pitch at a market: a stall, rented by the week for little, not a shop's whole building.
    BusinessKind { kind: "stall", words: &["stall", "pitch", "booth", "stand", "kiosk", "barrow"], value: 4_000, takings: 0.01, upkeep: 0.001, staff: 1.0, skill: "persuasion", sells: "food" },
    BusinessKind { kind: "shop", words: &["shop", "store", "emporium", "market", "boutique", "trading post"], value: 30_000, takings: 0.007, upkeep: 0.0015, staff: 1.0, skill: "persuasion", sells: "tools" },
    BusinessKind { kind: "warehouse", words: &["warehouse", "storehouse", "granary", "depot"], value: 20_000, takings: 0.004, upkeep: 0.001, staff: 1.0, skill: "", sells: "materials" },
    BusinessKind { kind: "farm", words: &["farm", "orchard", "vineyard", "ranch", "homestead", "fields"], value: 25_000, takings: 0.006, upkeep: 0.0015, staff: 2.0, skill: "survival", sells: "food" },
    BusinessKind { kind: "mine", words: &["mine", "quarry"], value: 100_000, takings: 0.007, upkeep: 0.002, staff: 6.0, skill: "athletics", sells: "materials" },
    BusinessKind { kind: "ship", words: &["ship", "boat", "vessel", "barge"], value: 80_000, takings: 0.007, upkeep: 0.002, staff: 4.0, skill: "sailing", sells: "materials" },
    BusinessKind { kind: "manor", words: &["manor", "estate", "villa", "mansion", "keep", "castle", "hall"], value: 150_000, takings: 0.002, upkeep: 0.001, staff: 2.0, skill: "", sells: "luxury" },
    BusinessKind { kind: "house", words: &["house", "home", "cottage", "hut", "cabin", "apartment", "flat", "room", "townhouse", "shack"], value: 15_000, takings: 0.0, upkeep: 0.0004, staff: 0.0, skill: "", sells: "lodging" },
    BusinessKind { kind: "settlement", words: &["town", "village", "city", "hamlet", "barony", "lordship", "fief", "domain"], value: 0, takings: 0.0, upkeep: 0.0, staff: 0.0, skill: "", sells: "" },
];

/// What a whole settlement is worth, by size, and its daily taxes at a fair rate.
const TOWN_VALUE: [i64; 6] = [150_000, 500_000, 2_000_000, 5_000_000, 15_000_000, 50_000_000];
const TOWN_TAX: [i64; 6] = [150, 500, 2_000, 5_000, 15_000, 50_000];
const SIZE_TRADE: [f64; 6] = [0.4, 0.6, 0.85, 1.0, 1.2, 1.4];
/// Words for a ruler, for who can sell a town.
const RULER: [&str; 12] = ["lord", "lady", "mayor", "elder", "chief", "baron", "baroness", "count", "duke", "king", "queen", "reeve"];

fn kind_info(kind: &str) -> &'static BusinessKind {
    KINDS.iter().find(|k| k.kind == kind).or_else(|| KINDS.iter().find(|k| k.kind == "house")).expect("house is a kind")
}

/// The kind of holding some words describe.
pub fn kind_from(words: &str) -> Option<&'static str> {
    let w = words.to_lowercase();
    let has = |x: &str| w.split(|c: char| !c.is_alphanumeric()).any(|t| t == x || t.trim_end_matches('s') == x) || (x.contains(' ') && w.contains(x));
    KINDS.iter().find(|k| k.words.iter().any(|x| has(x))).map(|k| k.kind)
}

/// What to call a property nobody has named yet: a name, never "A house for sale".
fn generic_property(kind: &str) -> String {
    let mut c = kind.chars();
    let kind = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
    format!("Empty {kind}")
}

fn has_any(words: &str, list: &[&str]) -> bool {
    super::words::any(words, list)
}

/// The money named at word `i`, in base units, when that word is one of the story's coins with a
/// number before it: "two hundred gold". Something made of it ("a gold ring") is no money.
pub(crate) fn coins_at(t: &[String], i: usize, coins: &[(String, i64)]) -> Option<i64> {
    const MADE: [&str; 34] = [
        "amulet", "band", "bangle", "bar", "bell", "bowl", "bracelet", "brooch", "button", "candlestick", "chain", "chalice", "charm", "circlet", "cup", "dagger", "earring", "goblet", "ingot", "key", "locket", "medal",
        "medallion", "necklace", "ore", "pendant", "pin", "plate", "ring", "spoon", "statue", "thread", "tooth", "watch",
    ];
    let name = t[i].trim_end_matches('s');
    let (_, value) = coins.iter().find(|(n, _)| n.to_lowercase().trim_end_matches('s') == name)?;
    if t.get(i + 1).is_some_and(|w| MADE.contains(&w.as_str()) || w.strip_suffix('s').is_some_and(|w| MADE.contains(&w))) {
        return None;
    }
    let (n, _) = super::amounts::before(t, i)?;
    Some((n * *value as f64).round() as i64)
}

/// An amount of money in words ("50 gold", "3 silver and 20 copper"), in base units, using the
/// story's coins. None when the words name no amount.
pub fn parse_money(words: &str, coins: &[(String, i64)]) -> Option<i64> {
    let t = super::amounts::tokens(words);
    let total = (0..t.len()).filter_map(|i| coins_at(&t, i, coins)).fold(0i64, i64::saturating_add);
    (total > 0).then_some(total)
}

#[derive(Clone, Debug)]
struct Holding {
    kind: String,
    name: String,
    location: Option<i64>,
    owner: Option<i64>,
    account: i64,
    value: i64,
    income: i64,
    upkeep: i64,
    condition: String,
    level: i32,
    policy: String,
    reputation: f64,
    updated_at: i64,
    tenant: Option<i64>,
    rent: i64,
    recent: Value,
}

impl World {
    fn holding(&self, id: i64) -> Result<Holding> {
        self.db
            .query_row(
                "SELECT kind, name, location_id, owner_id, COALESCE(account_id, 0), value, condition, level, policy, reputation, updated_at, tenant_id, rent, recent, income, upkeep FROM holdings WHERE id = ?1",
                params![id],
                |r| {
                    Ok(Holding {
                        kind: r.get(0)?,
                        name: r.get(1)?,
                        location: r.get(2)?,
                        owner: r.get(3)?,
                        account: r.get(4)?,
                        value: r.get(5)?,
                        condition: r.get(6)?,
                        level: r.get(7)?,
                        policy: r.get(8)?,
                        reputation: r.get(9)?,
                        updated_at: r.get(10)?,
                        tenant: r.get(11)?,
                        rent: r.get(12)?,
                        recent: serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or(json!({})),
                        income: r.get(14)?,
                        upkeep: r.get(15)?,
                    })
                },
            )
            .map_err(err)
    }

    pub fn holding_name(&self, id: i64) -> Result<String> {
        Ok(self.holding(id)?.name)
    }

    /// The business kind of a holding and the skill its work needs.
    pub fn business_kind_of(&self, id: i64) -> Result<(&'static str, &'static str)> {
        let h = self.holding(id)?;
        let k = kind_info(&h.kind);
        Ok((k.kind, k.skill))
    }

    /// The holding at this place the player owns or rents, if any; at a settlement, the town itself.
    pub fn holding_here(&self, here: i64, pid: i64) -> Result<Option<i64>> {
        let direct: Option<i64> = self
            .db
            .query_row(
                "SELECT id FROM holdings WHERE location_id = ?1 AND (owner_id = ?2 OR tenant_id = ?2) ORDER BY kind = 'settlement' LIMIT 1",
                params![here, pid],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        if direct.is_some() {
            return Ok(direct);
        }
        let Some(s) = self.settlement_of(here)? else { return Ok(None) };
        self.db
            .query_row("SELECT id FROM holdings WHERE location_id = ?1 AND kind = 'settlement' AND owner_id = ?2", params![s.location_id, pid], |r| r.get(0))
            .optional()
            .map_err(err)
    }

    pub fn add_owner_hours(&self, id: i64, hours: f64) -> Result<()> {
        let mut h = self.holding(id)?;
        let before = h.recent["owner_hours"].as_f64().unwrap_or(0.0);
        h.recent["owner_hours"] = json!(before + hours);
        self.db.execute("UPDATE holdings SET recent = ?2 WHERE id = ?1", params![id, h.recent.to_string()]).map_err(err)?;
        Ok(())
    }

    /// What a holding of this kind is worth at this place.
    fn worth(&self, loc: i64, kind: &str) -> Result<i64> {
        if kind == "settlement" {
            let size = self.settlement_of(loc)?.map(|s| s.size).unwrap_or(0).min(5);
            return Ok(TOWN_VALUE[size]);
        }
        Ok((kind_info(kind).value as f64 * self.price_level(loc, "lodging")?).round().max(1.0) as i64)
    }

    fn staff_of(&self, holding: i64) -> Result<Vec<(i64, i64, String, String, i64)>> {
        let mut stmt = self
            .db
            .prepare("SELECT j.id, j.worker_id, j.role, e.name, j.wage FROM jobs j JOIN entities e ON e.id = j.worker_id WHERE j.holding_id = ?1 AND j.status = 'active' AND e.alive = 1")
            .map_err(err)?;
        let rows = stmt.query_map(params![holding], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    fn honesty(&self, id: i64) -> Result<f64> {
        Ok(self.db.query_row("SELECT honesty FROM npc_minds WHERE entity_id = ?1", params![id], |r| r.get::<_, i64>(0)).optional().map_err(err)?.unwrap_or(50) as f64)
    }

    /// Brings a holding up to the present, a day at a time. Returns world events it produced.
    /// Money moves day by day against a running count of the till, then goes into the ledger
    /// once per kind and payee, so catching up after a long absence writes a handful of rows,
    /// not one per day.
    pub fn run_holding(&self, referee: &mut Referee, id: i64) -> Result<Vec<i64>> {
        let mut h = self.holding(id)?;
        let now = self.now()?;
        if h.updated_at == 0 {
            self.db.execute("UPDATE holdings SET updated_at = ?2 WHERE id = ?1", params![id, now]).map_err(err)?;
            return Ok(Vec::new());
        }
        let days = (now - h.updated_at) / DAY;
        if days < 1 {
            return Ok(Vec::new());
        }
        let loc = h.location.unwrap_or(0);
        let town = self.settlement_of(loc)?;
        let size = town.map(|s| s.size).unwrap_or(0).min(5);
        let prosperity = town.map(|s| s.prosperity).unwrap_or(0.8);
        let mut unrest: i32 = match town {
            Some(s) => self.db.query_row("SELECT unrest FROM settlements WHERE location_id = ?1", params![s.location_id], |r| r.get(0)).map_err(err)?,
            None => 0,
        };
        let k = kind_info(&h.kind);
        let legacy = !KINDS.iter().any(|x| x.kind == h.kind);
        let business = !legacy && h.kind != "settlement" && k.takings > 0.0;
        let staff = self.staff_of(id)?;
        let owner_days = h.recent["owner_hours"].as_f64().unwrap_or(0.0) / 8.0;
        let mut events = Vec::new();
        let (mut takings, mut costs, mut wages, mut skim, mut trouble) = (0i64, 0i64, 0i64, 0i64, Vec::<String>::new());
        let mut quit: Vec<(i64, String)> = Vec::new();
        let level_factor = 1.0 + 0.6 * (h.level - 1).max(0) as f64;
        let ran = days.min(400);
        // What a business day earns before the day's luck: none of it changes while catching up.
        let managed = owner_days > 0.0 || staff.iter().any(|s| s.2 == "manager");
        let (earning, honesty) = if business {
            let needed = k.staff * h.level as f64;
            let working = staff.len() as f64 + owner_days / ran as f64;
            let staffing = if needed > 0.0 { (working / needed).min(1.2) } else { 1.0 };
            let skill = if staff.is_empty() {
                1.0
            } else {
                staff.iter().map(|s| 0.8 + 0.1 * self.effective_rank(s.1, k.skill).unwrap_or(1) as f64).sum::<f64>() / staff.len() as f64
            };
            let supervision = if managed || needed == 0.0 { 1.0 } else { 0.75 };
            let pricing = match h.policy.as_str() {
                "cheap" => 0.9,
                "dear" => 1.1,
                _ => 1.0,
            };
            let demand = match town {
                Some(s) => self
                    .db
                    .query_row("SELECT demand / MAX(supply, 0.05) FROM market WHERE location_id = ?1 AND category = ?2", params![s.location_id, k.sells], |r| r.get::<_, f64>(0))
                    .optional()
                    .map_err(err)?
                    .unwrap_or(1.0)
                    .powf(0.5),
                None => 0.6,
            };
            let damaged = if h.condition == "damaged" { 0.7 } else { 1.0 };
            let earning = h.value as f64 * k.takings * level_factor * staffing * skill * supervision * pricing * (0.75 + 0.05 * h.reputation) * demand * SIZE_TRADE[size] * prosperity * damaged;
            // Unsupervised, dishonest hands take a cut.
            let honesty: Vec<f64> = if managed { Vec::new() } else { staff.iter().map(|s| self.honesty(s.1)).collect::<Result<_>>()? };
            (earning, honesty)
        } else {
            (0.0, Vec::new())
        };
        // The till as it stands, and what each staff member is owed in unpaid days.
        let mut till = self.balance(h.account)?;
        let mut unpaid: Vec<i64> = Vec::with_capacity(staff.len());
        for s in &staff {
            unpaid.push(self.db.query_row("SELECT unpaid FROM jobs WHERE id = ?1", params![s.0], |r| r.get(0)).map_err(err)?);
        }
        let unpaid_before = unpaid.clone();
        let (mut skims, mut pay) = (vec![0i64; staff.len()], vec![0i64; staff.len()]);
        let (mut upkeep_paid, mut rent_paid) = (0i64, 0i64);
        let mut losses: Vec<(&'static str, i64)> = Vec::new();
        let mut lose = |what: &'static str, amount: i64| match losses.iter_mut().find(|l| l.0 == what) {
            Some(l) => l.1 += amount,
            None => losses.push((what, amount)),
        };
        for day in 0..ran {
            let mut revenue = 0.0;
            if h.kind == "settlement" {
                let rate = match h.policy.as_str() {
                    "low" => 0.6,
                    "high" => 1.5,
                    "crushing" => 2.2,
                    _ => 1.0,
                };
                revenue = TOWN_TAX[size] as f64 * rate * prosperity * (1.0 - 0.05 * unrest as f64).max(0.2) * referee.variance(0.15);
            } else if legacy {
                // Holdings made before businesses had kinds: their own takings and upkeep.
                revenue = h.income as f64 * prosperity * referee.variance(0.4);
            } else if business {
                revenue = earning * (1.0 - 0.04 * unrest as f64).max(0.3) * referee.variance(0.3);
                for (i, honest) in honesty.iter().enumerate() {
                    if *honest < 45.0 {
                        let cut = (revenue * (45.0 - honest) / 300.0).round() as i64;
                        if cut > 0 {
                            revenue -= cut as f64;
                            skim += cut;
                            skims[i] += cut;
                        }
                    }
                }
            }
            let revenue = revenue.round().max(0.0) as i64;
            if revenue > 0 {
                till += revenue;
                takings += revenue;
            }
            let upkeep = if legacy { h.upkeep } else { (h.value as f64 * k.upkeep * level_factor).round() as i64 + if h.kind == "settlement" { TOWN_TAX[size] / 5 } else { 0 } };
            if upkeep > 0 {
                let paid = upkeep.min(till);
                till -= paid;
                upkeep_paid += paid;
                costs += paid;
                if paid < upkeep && h.condition != "struggling" {
                    h.condition = "struggling".into();
                }
            }
            for (i, s) in staff.iter().enumerate() {
                if quit.iter().any(|q| q.0 == s.0) {
                    continue;
                }
                if till >= s.4 {
                    till -= s.4;
                    pay[i] += s.4;
                    wages += s.4;
                    unpaid[i] = 0;
                } else {
                    unpaid[i] += 1;
                    if unpaid[i] >= 3 {
                        quit.push((s.0, s.3.clone()));
                    }
                }
            }
            // The tenant's rent goes to the owner.
            if h.tenant.is_some() && h.rent > 0 {
                let paid = h.rent.min(till);
                till -= paid;
                rent_paid += paid;
                costs += paid;
            }
            // Weekly: reputation drifts, towns stir, bad weeks happen.
            if (day + 1) % 7 == 0 {
                h.reputation = (h.reputation
                    + match h.policy.as_str() {
                        "cheap" => 0.3,
                        "dear" => -0.3,
                        _ => (5.0 - h.reputation) * 0.1,
                    })
                .clamp(0.0, 10.0);
                if h.kind == "settlement" {
                    if let Some(s) = town {
                        let push = match h.policy.as_str() {
                            "low" => -1,
                            "high" => 1,
                            "crushing" => 2,
                            _ => if unrest > 2 { -1 } else { 0 },
                        };
                        let guards = staff.iter().filter(|x| x.2 == "guard").count() as i32 / 3;
                        self.db
                            .execute("UPDATE settlements SET unrest = MAX(0, MIN(10, unrest + ?2)), prosperity = MAX(0.5, prosperity - 0.02 * MAX(0, unrest - 5)) WHERE location_id = ?1", params![s.location_id, push - guards])
                            .map_err(err)?;
                        // The taxes of the days to come feel the town's mood as it is now.
                        unrest = self.db.query_row("SELECT unrest FROM settlements WHERE location_id = ?1", params![s.location_id], |r| r.get(0)).map_err(err)?;
                        if unrest >= 9 && referee.happens(0.15) {
                            self.db.execute("UPDATE holdings SET owner_id = NULL WHERE id = ?1", params![id]).map_err(err)?;
                            events.push(self.log_event("rebellion", Some(s.location_id), json!({ "name": h.name, "holding": id }))?);
                            trouble.push("the townsfolk rose up and threw off their ruler".into());
                            break;
                        } else if unrest >= 7 && referee.happens(0.25) {
                            let cost = (TOWN_TAX[size] as f64 * referee.range(2, 6) as f64) as i64;
                            let paid = cost.min(till);
                            till -= paid;
                            lose("riot damage", paid);
                            trouble.push("riots in the streets".into());
                        }
                    }
                } else if k.takings > 0.0 && referee.happens(0.06 + 0.01 * unrest as f64) {
                    let what = ["a break-in", "spoiled stock", "a brawl that smashed the place up", "a fire in the back", "a cheating supplier"][referee.range(0, 4) as usize];
                    let cost = (h.value as f64 * (0.005 + 0.025 * referee.unit())).round() as i64;
                    let paid = cost.min(till);
                    till -= paid;
                    lose(what, paid);
                    costs += paid;
                    if cost as f64 > h.value as f64 * 0.02 {
                        h.condition = "damaged".into();
                    }
                    trouble.push(what.into());
                }
            }
        }
        // Into the ledger: what came in first, so the till always covers what goes out.
        if takings > 0 {
            self.transfer(WORLD_ACCOUNT, h.account, takings, "takings")?;
        }
        for (i, s) in staff.iter().enumerate() {
            if skims[i] > 0 {
                self.transfer(WORLD_ACCOUNT, self.purse(s.1)?, skims[i], "skimmed")?;
            }
        }
        if upkeep_paid > 0 {
            self.transfer(h.account, WORLD_ACCOUNT, upkeep_paid, "upkeep")?;
        }
        for (i, s) in staff.iter().enumerate() {
            if pay[i] > 0 {
                self.transfer(h.account, self.purse(s.1)?, pay[i], "wages")?;
            }
        }
        if rent_paid > 0 {
            let to = match h.owner {
                Some(o) => self.purse(o)?,
                None => WORLD_ACCOUNT,
            };
            self.transfer(h.account, to, rent_paid, "rent")?;
        }
        for (what, amount) in losses.into_iter().filter(|l| l.1 > 0) {
            self.transfer(h.account, WORLD_ACCOUNT, amount, what)?;
        }
        for (i, s) in staff.iter().enumerate() {
            if quit.iter().any(|q| q.0 == s.0) {
                self.db.execute("UPDATE jobs SET status = 'quit', unpaid = ?2 WHERE id = ?1", params![s.0, unpaid[i]]).map_err(err)?;
            } else if unpaid[i] != unpaid_before[i] {
                self.db.execute("UPDATE jobs SET unpaid = ?2 WHERE id = ?1", params![s.0, unpaid[i]]).map_err(err)?;
            }
        }
        if h.condition == "struggling" && till > 0 && costs < takings {
            h.condition = "sound".into();
        }
        for (_, name) in &quit {
            events.push(self.log_event("staff_quit", h.location, json!({ "name": name, "holding": id }))?);
        }
        let recent = json!({ "days": days, "takings": takings, "costs": costs, "wages": wages, "skim": skim, "trouble": trouble, "quit": quit.iter().map(|q| q.1.clone()).collect::<Vec<_>>(), "owner_hours": 0.0 });
        self.db
            .execute(
                "UPDATE holdings SET updated_at = ?2, reputation = ?3, condition = ?4, recent = ?5 WHERE id = ?1",
                params![id, h.updated_at + days * DAY, h.reputation, h.condition, recent.to_string()],
            )
            .map_err(err)?;
        Ok(events)
    }

    /// Every holding at a place, brought up to the present (sim.rs calls this when catching up).
    pub fn run_holdings_at(&self, referee: &mut Referee, location: i64) -> Result<Vec<i64>> {
        let ids: Vec<i64> = {
            let mut stmt = self.db.prepare("SELECT id FROM holdings WHERE location_id = ?1").map_err(err)?;
            let rows = stmt.query_map(params![location], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let mut events = Vec::new();
        for id in ids {
            events.extend(self.run_holding(referee, id)?);
        }
        Ok(events)
    }

    fn size_word(level: i32) -> &'static str {
        ["small", "modest", "sizable", "large", "grand"][(level - 1).clamp(0, 4) as usize]
    }

    /// How a holding is doing, in words, with what's in its till.
    fn report(&self, id: i64, pname: &str) -> Result<String> {
        let h = self.holding(id)?;
        let till = self.money(self.balance(h.account)?)?;
        let mut line = if h.kind == "settlement" {
            let (unrest, prosperity): (i32, f64) = self
                .db
                .query_row("SELECT unrest, prosperity FROM settlements WHERE location_id = ?1", params![h.location.unwrap_or(0)], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(err)?
                .unwrap_or((0, 1.0));
            let mood = match unrest {
                0..=2 => "content",
                3..=4 => "grumbling",
                5..=6 => "restless",
                7..=8 => "angry",
                _ => "on the edge of revolt",
            };
            let fortunes = if prosperity >= 1.15 { "thriving" } else if prosperity >= 0.95 { "getting by" } else { "struggling" };
            format!("{} is {pname}'s to rule: taxes are {}, the people are {mood}, the town is {fortunes}. The treasury holds {till}.", h.name, h.policy)
        } else {
            let k = kind_info(&h.kind);
            let rep = match h.reputation {
                r if r >= 7.5 => "well liked",
                r if r >= 4.0 => "known well enough",
                _ => "poorly thought of",
            };
            let prices = if k.takings > 0.0 { format!(", its prices {}", h.policy) } else { String::new() };
            let whose = if h.tenant.is_some() && h.owner.map(|o| Some(o) != self.player().ok().flatten()).unwrap_or(true) { "rents" } else { "owns" };
            format!("{pname} {whose} {} ({}, {}): {}, {rep}{prices}. Its till holds {till}.", h.name, Self::size_word(h.level), k.kind, h.condition)
        };
        let days = h.recent["days"].as_i64().unwrap_or(0);
        if days > 0 {
            line += &format!(
                " Over the last {days} day{}: takings {}, costs {}{}.",
                if days == 1 { "" } else { "s" },
                self.money(h.recent["takings"].as_i64().unwrap_or(0))?,
                self.money(h.recent["costs"].as_i64().unwrap_or(0))?,
                match h.recent["wages"].as_i64().unwrap_or(0) {
                    0 => String::new(),
                    w => format!(", wages {}", self.money(w)?),
                }
            );
        }
        let trouble: Vec<String> = h.recent["trouble"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default();
        if !trouble.is_empty() {
            line += &format!(" Trouble: {}.", trouble.join(", "));
        }
        let quit: Vec<String> = h.recent["quit"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default();
        if !quit.is_empty() {
            line += &format!(" Quit over unpaid wages: {}.", quit.join(", "));
        }
        let staff = self.staff_of(id)?;
        if !staff.is_empty() {
            line += &format!(" Staff: {}.", staff.iter().map(|s| format!("{} ({})", s.3, s.2)).collect::<Vec<_>>().join(", "));
        } else if kind_info(&h.kind).staff > 0.0 {
            line += " Nobody works there.";
        }
        Ok(line)
    }

    /// For the scene when the player arrives somewhere they own or rent.
    pub fn holding_note(&self, referee: &mut Referee, here: i64, pid: i64, pname: &str) -> Result<Option<String>> {
        let ids: Vec<i64> = {
            let mut stmt = self.db.prepare("SELECT id FROM holdings WHERE location_id = ?1 AND (owner_id = ?2 OR tenant_id = ?2)").map_err(err)?;
            let rows = stmt.query_map(params![here, pid], |r| r.get(0)).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        let mut lines = Vec::new();
        for id in ids {
            self.run_holding(referee, id)?;
            lines.push(self.report(id, pname)?);
        }
        Ok((!lines.is_empty()).then(|| format!("<holding>\n{}\n</holding>", lines.join("\n"))))
    }

    /// A vacant or for sale place named in a town: an existing building there by name, or one
    /// found on the market ("a house").
    fn property_for(&self, here: i64, words: &str) -> Result<Option<i64>> {
        let want = super::build::simplify(words);
        if want.len() >= 3 {
            let mut stmt = self.db.prepare("SELECT l.id, l.name FROM locations l JOIN knowledge k ON k.subject = 'location' AND k.subject_id = l.id WHERE l.kind IN ('building', 'other', 'dock', 'yard', 'market', 'hall', 'ship')").map_err(err)?;
            let rows: Vec<(i64, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<std::result::Result<_, _>>().map_err(err)?;
            let town = self.settlement_of(here)?.map(|s| s.location_id);
            for (id, name) in rows {
                let n = super::build::simplify(&name);
                if n.len() >= 3 && (want.contains(&n) || n.contains(&want)) && self.settlement_of(id)?.map(|s| s.location_id) == town {
                    return Ok(Some(id));
                }
            }
        }
        Ok(None)
    }

    /// Who owns a place: its holding's owner, whoever runs a business there, or whoever lives
    /// there. None when it stands vacant.
    fn owner_of_place(&self, loc: i64) -> Result<Option<i64>> {
        if let Some(o) = self.db.query_row("SELECT owner_id FROM holdings WHERE location_id = ?1 AND kind <> 'settlement'", params![loc], |r| r.get::<_, Option<i64>>(0)).optional().map_err(err)? {
            return Ok(o);
        }
        let vendor: Option<i64> = self
            .db
            .query_row("SELECT e.id FROM entities e JOIN vendors v ON v.entity_id = e.id WHERE e.location_id = ?1 AND e.alive = 1 ORDER BY e.id LIMIT 1", params![loc], |r| r.get(0))
            .optional()
            .map_err(err)?;
        if vendor.is_some() {
            return Ok(vendor);
        }
        self.db
            .query_row("SELECT entity_id FROM npc_minds WHERE home_id = ?1 ORDER BY entity_id LIMIT 1", params![loc], |r| r.get(0))
            .optional()
            .map_err(err)
    }

    /// Buys or rents a place. `place` is where it is when the player pointed at it, `seller` the
    /// person here they're dealing with.
    pub fn acquire(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, here: i64, place: Option<i64>, seller: Option<&Body>, words: &str, ability: f64) -> Result<String> {
        let renting = has_any(words, &["rent", "lease", "to let"]);
        let wanted_kind = kind_from(words);
        // A town, from whoever rules it.
        if wanted_kind == Some("settlement") {
            let Some(town) = self.settlement_of(here)? else { return Ok(format!("{pname} wants to buy the land here, but there's no town to buy.")) };
            let Some(ruler) = seller.filter(|b| {
                let d: String = self.db.query_row("SELECT detail || ' ' || name FROM entities WHERE id = ?1", params![b.id], |r| r.get(0)).unwrap_or_default();
                has_any(&d, &RULER)
            }) else {
                return Ok(format!("{pname} would have to deal with whoever rules {} for that.", self.location_name(town.location_id)?));
            };
            return self.buy(referee, key, pid, pname, town.location_id, "settlement", Some(ruler), false, ability, 4.0);
        }
        // A place that's plainly something else isn't what they asked for: renting "the empty
        // pitch by the weighbeam" from the market keeper is a stall, not the whole market, and
        // never a house (playtest 3).
        let fits = |l: i64| -> Result<bool> {
            let Some(want) = wanted_kind else { return Ok(true) };
            let about: String = self.db.query_row("SELECT name || ' ' || summary FROM locations WHERE id = ?1", params![l], |r| r.get(0)).map_err(err)?;
            Ok(kind_from(&about).is_none_or(|k| k == want))
        };
        let pointed = match place {
            Some(l) if fits(l)? => Some(l),
            _ => None,
        };
        let named = match self.property_for(here, words)? {
            Some(l) if fits(l)? => Some(l),
            _ => None,
        };
        let mut loc = pointed.or(named);
        // Rooms belong to their building.
        if let Some(l) = loc && self.location_kind(l)? == "room" {
            loc = self.parent_of(l)?.or(Some(l));
        }
        let loc = match loc {
            Some(l) => l,
            None => {
                // Nothing named: something of the kind they want, on the market in this town.
                if self.settlement_of(here)?.is_none() {
                    return Ok(format!("{pname} wants to buy property, but there's nothing for sale out here."));
                }
                let kind = wanted_kind.unwrap_or("house");
                let name = generic_property(kind);
                let spot = if kind == "stall" { "other" } else { "building" };
                let id = self.add_location(Some(here), spot, &name, 0, "generated")?;
                let up = if renting { "to let" } else { "up for sale" };
                self.db.execute("UPDATE locations SET summary = ?2 WHERE id = ?1", params![id, format!("A {kind} standing empty, {up}.")]).map_err(err)?;
                self.add_route(here, id, "door", 0.05, 0)?;
                self.learn("location", id, "known")?;
                id
            }
        };
        let summary: String = self.db.query_row("SELECT name || ' ' || summary FROM locations WHERE id = ?1", params![loc], |r| r.get(0)).map_err(err)?;
        let kind = kind_from(&summary).filter(|k| *k != "settlement").or(wanted_kind.filter(|k| *k != "settlement")).unwrap_or("house");
        let owner = self.owner_of_place(loc)?;
        if owner == Some(pid) {
            return Ok(format!("{} is already {pname}'s.", self.location_name(loc)?));
        }
        let owner_body = match owner {
            Some(o) => match seller.filter(|b| b.id == o) {
                Some(b) => Some(b.clone()),
                None => {
                    let name = self.body_name(o)?;
                    return Ok(format!("{pname} would have to deal with {name}, who owns {}.", self.location_name(loc)?));
                }
            },
            None => None,
        };
        self.buy(referee, key, pid, pname, loc, kind, owner_body.as_ref(), renting, ability, 2.0)
    }

    fn buy(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, loc: i64, kind: &str, owner: Option<&Body>, renting: bool, ability: f64, attachment: f64) -> Result<String> {
        let place = self.location_name(loc)?;
        let value = self.worth(loc, kind)?;
        let greed = match owner {
            Some(o) => self.greed(o.id)?,
            None => 50.0,
        };
        let daily_rent = (value as f64 * 0.0025).round().max(1.0) as i64;
        let ask = if renting { daily_rent * 7 } else { (value as f64 * (1.0 + greed / 300.0)).round() as i64 };
        let price = match owner {
            Some(o) => self.haggled(o.id, ask, true)?,
            None => ask,
        };
        let purse = self.purse(pid)?;
        let have = self.balance(purse)?;
        let what = if renting { format!("{} a week to rent {place}", self.money(price)?) } else { format!("{} for {place}", self.money(price)?) };
        if have < price {
            return Ok(format!("{pname} would need {what}, and only has {}.", self.money(have)?));
        }
        if let Some(o) = owner {
            // Owners have to be talked into it; greed and a fat offer help.
            let difficulty = o.shrewd() + attachment - (greed - 50.0) / 20.0 - if renting { 2.0 } else { 0.0 };
            let c = self.check_once(referee, key, ability, difficulty)?;
            if !c.degree.succeeded() {
                return Ok(format!("{pname} offers {what} to {}, who won't {}.", o.name, if renting { "let it" } else { "sell" }));
            }
        }
        let now = self.now()?;
        let existing: Option<i64> = self.db.query_row("SELECT id FROM holdings WHERE location_id = ?1 AND kind = ?2", params![loc, kind], |r| r.get(0)).optional().map_err(err)?;
        let id = match existing {
            Some(id) => id,
            None => self.add_holding(kind, &place, Some(loc), owner.map(|o| o.id), value, 0, 0)?,
        };
        if renting {
            // A week paid ahead goes into the place's till, and the rent comes out of it daily.
            let account: i64 = self.db.query_row("SELECT account_id FROM holdings WHERE id = ?1", params![id], |r| r.get(0)).map_err(err)?;
            self.transfer(purse, account, price, &format!("rent for {place}"))?;
            self.db.execute("UPDATE holdings SET tenant_id = ?2, rent = ?3, updated_at = ?4 WHERE id = ?1", params![id, pid, daily_rent, now]).map_err(err)?;
        } else {
            let to = match owner {
                Some(o) => self.purse(o.id)?,
                None => WORLD_ACCOUNT,
            };
            self.transfer(purse, to, price, &format!("bought {place}"))?;
            self.db.execute("UPDATE holdings SET owner_id = ?2, tenant_id = NULL, rent = 0, value = ?3, updated_at = ?4 WHERE id = ?1", params![id, pid, value, now]).map_err(err)?;
        }
        self.learn("location", loc, "known")?;
        let mut line = if renting {
            format!("{pname} rents {place} for {}, a week paid ahead.", self.money(price)?)
        } else {
            format!("{pname} buys {place} for {}. It's theirs now.", self.money(price)?)
        };
        if let Some(o) = owner && kind != "settlement" && kind_info(kind).takings > 0.0 && !renting {
            line += &format!(" {}'s own goods stay {}'s; the place itself is {pname}'s.", o.name, o.name);
        }
        line += &format!(" {pname} has {} left.", self.money(self.balance(purse)?)?);
        Ok(line)
    }

    /// Takes someone on to work at the player's holding here.
    pub fn hire_staff(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, who: &Body, holding: i64, words: &str) -> Result<String> {
        let h = self.holding(holding)?;
        let k = kind_info(&h.kind);
        if who.hostile || who.kind == "creature" {
            return Ok(format!("{pname} offers {} work at {}; that's not going to happen.", who.name, h.name));
        }
        let active: Option<i64> = self.db.query_row("SELECT id FROM jobs WHERE worker_id = ?1 AND holding_id = ?2 AND status = 'active'", params![who.id, holding], |r| r.get(0)).optional().map_err(err)?;
        if active.is_some() {
            return Ok(format!("{} already works at {}.", who.name, h.name));
        }
        let role = if has_any(words, &["manage", "manager", "run", "steward", "in charge"]) {
            "manager"
        } else if has_any(words, &["guard", "watch", "protect", "bouncer", "garrison"]) {
            "guard"
        } else {
            "worker"
        };
        let skill = if role == "guard" { "melee" } else { k.skill };
        let wage = self.haggled(who.id, (self.wage_of(h.location.unwrap_or(0), who.id, skill, role == "guard")? as f64 * if role == "manager" { 1.5 } else { 1.0 }).round() as i64, true)?;
        let purse = self.purse(pid)?;
        if self.balance(purse)? < wage {
            return Ok(format!("{} would want {} a day, more than {pname} has.", who.name, self.money(wage)?));
        }
        if let Some(t) = self.db.query_row("SELECT trust FROM npc_minds WHERE entity_id = ?1", params![who.id], |r| r.get::<_, i32>(0)).optional().map_err(err)? {
            let difficulty = who.shrewd() - 3.0 - (self.greed(who.id)? - 50.0) / 25.0 - 0.3 * t as f64;
            if t <= -4 || !self.check_once(referee, key, 6.0, difficulty)?.degree.succeeded() {
                return Ok(format!("{pname} offers {} work at {} for {} a day; they turn it down.", who.name, h.name, self.money(wage)?));
            }
        }
        self.transfer(purse, self.purse(who.id)?, wage, "a day's wages")?;
        let now = self.now()?;
        self.db
            .execute("INSERT INTO jobs (worker_id, holding_id, role, skill, wage, since) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![who.id, holding, role, skill, wage, now])
            .map_err(err)?;
        self.db.execute("DELETE FROM party WHERE entity_id = ?1", params![who.id]).map_err(err)?;
        if let Some(l) = h.location {
            self.move_entity(who.id, l)?;
        }
        self.db.execute("UPDATE npc_minds SET activity = ?2 WHERE entity_id = ?1", params![who.id, format!("working at {} for {pname}", h.name)]).map_err(err)?;
        if self.balance(h.account)? < wage * 3 {
            return Ok(format!(
                "{pname} takes {} on at {} as {role} for {} a day, the first day paid now. Wages come out of its till, which is nearly empty.",
                who.name,
                h.name,
                self.money(wage)?
            ));
        }
        Ok(format!("{pname} takes {} on at {} as {role} for {} a day, the first day paid now; after that wages come out of its till.", who.name, h.name, self.money(wage)?))
    }

    /// Lets someone go from a holding of the player's.
    pub fn fire_staff(&self, pname: &str, id: i64, pid: i64) -> Result<Option<String>> {
        let row: Option<(i64, String, String)> = self
            .db
            .query_row(
                "SELECT j.id, e.name, h.name FROM jobs j JOIN holdings h ON h.id = j.holding_id JOIN entities e ON e.id = j.worker_id WHERE j.worker_id = ?1 AND j.status = 'active' AND (h.owner_id = ?2 OR h.tenant_id = ?2)",
                params![id, pid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(err)?;
        let Some((job, name, place)) = row else { return Ok(None) };
        self.db.execute("UPDATE jobs SET status = 'fired' WHERE id = ?1", params![job]).map_err(err)?;
        self.db.execute("UPDATE npc_minds SET activity = '', trust = MAX(-10, trust - 1) WHERE entity_id = ?1", params![id]).map_err(err)?;
        Ok(Some(format!("{pname} lets {name} go from {place}.")))
    }

    /// Runs something the player owns or rents here. `words` says what they do.
    pub fn manage(&self, referee: &mut Referee, key: &str, pid: i64, pname: &str, here: i64, words: &str, ability: f64) -> Result<Vec<String>> {
        let Some(id) = self.holding_here(here, pid)? else { return Ok(vec![format!("{pname} has nothing of their own to run here.")]) };
        self.run_holding(referee, id)?;
        let mut h = self.holding(id)?;
        let k = kind_info(&h.kind);
        let mut lines = Vec::new();
        let purse = self.purse(pid)?;
        let coins: Vec<(String, i64)> = self.coins()?;
        let daily_costs = (h.value as f64 * k.upkeep).round() as i64 + self.staff_of(id)?.iter().map(|s| s.4).sum::<i64>() + h.rent;
        let owner = h.owner == Some(pid);
        // Selling it comes first; nothing else matters after.
        if owner && has_any(words, &["sell it", "sell the", "sell my", "put it up for sale", "get rid of", "sell up"]) {
            let offer = (self.worth(h.location.unwrap_or(here), &h.kind)? as f64 * (0.75 + 0.1 * referee.unit())).round() as i64;
            self.transfer(WORLD_ACCOUNT, purse, offer, &format!("sold {}", h.name))?;
            let till = self.balance(h.account)?;
            if till > 0 {
                self.transfer(h.account, purse, till, "the till, on selling")?;
            }
            self.db.execute("UPDATE holdings SET owner_id = NULL, tenant_id = NULL WHERE id = ?1", params![id]).map_err(err)?;
            self.db.execute("UPDATE jobs SET status = 'quit' WHERE holding_id = ?1 AND status = 'active'", params![id]).map_err(err)?;
            return Ok(vec![format!("{pname} sells {} for {}, plus what was in its till. {pname} now has {}.", h.name, self.money(offer)?, self.money(self.balance(purse)?)?)]);
        }
        if has_any(words, &["collect", "takings", "profit", "earnings", "withdraw", "take the money", "empty the till", "cash out", "take what"]) {
            let float = daily_costs * 3;
            let take = (self.balance(h.account)? - float).max(0);
            if take > 0 {
                self.transfer(h.account, purse, take, "collected takings")?;
                lines.push(format!("{pname} takes {} from {}, leaving enough for a few days' costs. {pname} now has {}.", self.money(take)?, h.name, self.money(self.balance(purse)?)?));
            } else {
                lines.push(format!("{pname} looks in the till at {}: there's nothing to spare beyond a few days' costs.", h.name));
            }
        }
        if has_any(words, &["deposit", "put in", "pay in", "top up", "fund the", "add money", "put money", "leave money"]) {
            let amount = parse_money(words, &coins).unwrap_or(daily_costs.max(1) * 7).min(self.balance(purse)?);
            if amount > 0 {
                self.transfer(purse, h.account, amount, "paid in")?;
                lines.push(format!("{pname} puts {} into {}'s till.", self.money(amount)?, h.name));
            } else {
                lines.push(format!("{pname} has nothing to put into {}.", h.name));
            }
        }
        let policy = if h.kind == "settlement" {
            if has_any(words, &["lower tax", "cut tax", "low tax", "ease tax", "reduce tax"]) {
                Some("low")
            } else if has_any(words, &["crushing", "squeeze", "bleed them"]) {
                Some("crushing")
            } else if has_any(words, &["raise tax", "higher tax", "high tax", "increase tax"]) {
                Some(if h.policy == "high" { "crushing" } else { "high" })
            } else if has_any(words, &["fair tax", "normal tax"]) {
                Some("fair")
            } else {
                None
            }
        } else if k.takings > 0.0 {
            if has_any(words, &["cheap", "lower price", "cut price", "undercut", "discount"]) {
                Some("cheap")
            } else if has_any(words, &["dearer", "raise price", "raise the price", "higher price", "premium", "expensive"]) {
                Some("dear")
            } else if has_any(words, &["fair price", "normal price"]) {
                Some("fair")
            } else {
                None
            }
        } else {
            None
        };
        if let Some(p) = policy {
            h.policy = p.into();
            self.db.execute("UPDATE holdings SET policy = ?2 WHERE id = ?1", params![id, p]).map_err(err)?;
            lines.push(if h.kind == "settlement" { format!("{pname} sets taxes in {} to {p}.", h.name) } else { format!("{pname} sets {}'s prices to {p}.", h.name) });
        }
        if has_any(words, &["repair", "fix up", "rebuild", "mend"]) && h.condition == "damaged" {
            let cost = (h.value as f64 * 0.02).round() as i64;
            if self.balance(purse)? >= cost {
                self.transfer(purse, WORLD_ACCOUNT, cost, "repairs")?;
                self.db.execute("UPDATE holdings SET condition = 'sound' WHERE id = ?1", params![id]).map_err(err)?;
                lines.push(format!("{pname} pays {} to have {} repaired.", self.money(cost)?, h.name));
            } else {
                lines.push(format!("Repairs to {} would cost {}, more than {pname} has.", h.name, self.money(cost)?));
            }
        }
        // Building something: bigger premises, or works for a town.
        let town_works: [(&[&str], &str, Value); 4] = [
            (&["wall", "palisade", "fortif*", "defenses", "defences"], "walls", json!({ "danger": -1 })),
            (&["watch", "garrison", "patrol", "barracks", "militia"], "a town watch", json!({ "unrest": -2 })),
            (&["market", "road", "bridge", "harbor", "harbour", "port", "trade"], "better trade", json!({ "prosperity": 0.08 })),
            (&["temple", "shrine", "school", "hospital", "a well", "wells", "granary"], "public works", json!({ "unrest": -1, "prosperity": 0.03 })),
        ];
        let building = has_any(words, &["build", "fund", "construct", "commission", "expand", "upgrade", "enlarge", "renovate", "improve", "extend"]);
        if building && h.kind == "settlement" {
            if let Some((_, what, effect)) = town_works.iter().find(|(w, _, _)| has_any(words, w)) {
                let size = self.settlement_of(here)?.map(|s| s.size).unwrap_or(0).min(5);
                let cost = TOWN_TAX[size] * 30;
                if self.balance(h.account)? + self.balance(purse)? < cost {
                    lines.push(format!("{what} would cost {}, more than {pname} and the treasury have.", self.money(cost)?));
                } else {
                    let from_treasury = cost.min(self.balance(h.account)?);
                    if from_treasury > 0 {
                        self.transfer(h.account, WORLD_ACCOUNT, from_treasury, what)?;
                    }
                    if cost > from_treasury {
                        self.transfer(purse, WORLD_ACCOUNT, cost - from_treasury, what)?;
                    }
                    self.add_project("build", what, h.location.unwrap_or(here), Some(pid), 60.0 + 20.0 * size as f64, 10, json!({ "settle": effect, "town": h.location }))?;
                    lines.push(format!("{pname} pays {} to have {what} built in {}. It will take weeks.", self.money(cost)?, h.name));
                }
            }
        } else if building && h.kind != "settlement" {
            if h.level >= 5 {
                lines.push(format!("{} is as big as it can get.", h.name));
            } else {
                let cost = (self.worth(h.location.unwrap_or(here), &h.kind)? as f64 * 0.5 * h.level as f64).round() as i64;
                if self.balance(purse)? < cost {
                    lines.push(format!("Expanding {} would cost {}, more than {pname} has.", h.name, self.money(cost)?));
                } else {
                    self.transfer(purse, WORLD_ACCOUNT, cost, "expansion")?;
                    self.add_project("build", &format!("expanding {}", h.name), h.location.unwrap_or(here), Some(pid), 12.0 * h.level as f64, 3, json!({ "upgrade": id }))?;
                    lines.push(format!("{pname} pays {} to have {} expanded. The work will take a while.", self.money(cost)?, h.name));
                }
            }
        }
        if has_any(words, &["audit", "books", "ledger", "accounts", "inspect", "check on the staff", "look into"]) {
            let staff = self.staff_of(id)?;
            let mut caught = Vec::new();
            for s in &staff {
                if self.honesty(s.1)? >= 45.0 {
                    continue;
                }
                let hide = self.effective_rank(s.1, "deception")? as f64 * 1.5 + self.body(s.1)?.tier as f64 * 2.0;
                let eye = ability + super::growth::rank_bonus(self.effective_rank(pid, "lore")?);
                if self.check_once(referee, &format!("{key}:audit:{}", s.1), eye, 4.0 + hide)?.degree.succeeded() {
                    caught.push(s.3.clone());
                    let f = super::knowledge::FactIn {
                        kind: "theft".into(),
                        summary: format!("{} has been skimming from {}.", s.3, h.name),
                        actor: Some(s.1),
                        victim: Some(pid),
                        location: h.location,
                        juice: 2,
                        crime: true,
                    };
                    self.witnessed(&f, &[pid])?;
                }
            }
            lines.push(if caught.is_empty() {
                format!("{pname} goes over the books at {}: nothing looks wrong.", h.name)
            } else {
                format!("{pname} goes over the books at {} and finds money missing: {} has been skimming.", h.name, caught.join(" and "))
            });
        }
        lines.push(self.report(id, pname)?);
        Ok(lines)
    }

    /// A finished project that changes a holding or a town (sim.rs).
    pub fn apply_project_result(&self, result: &Value) -> Result<()> {
        if let Some(id) = result["upgrade"].as_i64() {
            self.db.execute("UPDATE holdings SET level = MIN(5, level + 1) WHERE id = ?1", params![id]).map_err(err)?;
        }
        if let (Some(e), Some(town)) = (result.get("settle"), result["town"].as_i64()) {
            if let Some(d) = e["danger"].as_i64() {
                self.db.execute("UPDATE locations SET danger = MAX(0, MIN(10, danger + ?2)) WHERE id = ?1", params![town, d]).map_err(err)?;
            }
            if let Some(u) = e["unrest"].as_i64() {
                self.db.execute("UPDATE settlements SET unrest = MAX(0, MIN(10, unrest + ?2)) WHERE location_id = ?1", params![town, u]).map_err(err)?;
            }
            if let Some(p) = e["prosperity"].as_f64() {
                self.db.execute("UPDATE settlements SET prosperity = MAX(0.5, MIN(1.8, prosperity + ?2)) WHERE location_id = ?1", params![town, p]).map_err(err)?;
            }
        }
        Ok(())
    }

    /// Holdings someone owns, for the narrator's picture of a person (and the player's own).
    pub fn holdings_of(&self, owner: i64) -> Result<Vec<String>> {
        let mut stmt = self.db.prepare("SELECT name, kind FROM holdings WHERE owner_id = ?1 OR tenant_id = ?1 ORDER BY id").map_err(err)?;
        let rows = stmt.query_map(params![owner], |r| Ok(format!("{} ({})", r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::resolve::{Action, Intent};

    fn town() -> (World, i64, i64) {
        let mut w = World::in_memory().unwrap();
        let p = w.ensure_player("Wren", "Ashford").unwrap();
        let here = w.entity_location(p).unwrap().unwrap();
        w.add_settlement(here, 3, 2).unwrap();
        let purse = w.purse(p).unwrap();
        w.transfer(0, purse, 5_000_000, "inheritance").unwrap();
        w.set_turn("t0", "").unwrap();
        (w, p, here)
    }

    fn act(w: &World, kind: &str, target: Option<&str>, how: &str, seed: u64) -> Vec<String> {
        let scene = w.scene().unwrap();
        let t = target.and_then(|n| scene.things.iter().find(|t| t.name == n)).map(|t| t.local);
        let intent = Intent { actions: vec![Action { kind: kind.into(), target: t, target_name: if t.is_none() { target.map(String::from) } else { None }, how: how.into(), ..Default::default() }], ..Default::default() };
        w.resolve_turn(&mut Referee::seeded(seed), &scene, &intent).unwrap().lines
    }

    #[test]
    fn money_in_words() {
        let coins = vec![("gold".to_string(), 10_000), ("silver".to_string(), 100), ("copper".to_string(), 1)];
        assert_eq!(parse_money("put 50 gold in the till", &coins), Some(500_000));
        assert_eq!(parse_money("3 silver and 20 copper", &coins), Some(320));
        assert_eq!(parse_money("some money", &coins), None);
        // The whole number, not its last word.
        for (said, gold) in [("two hundred gold", 200), ("twenty-five gold", 25), ("sixty gold", 60), ("a hundred and fifty gold", 150), ("1,500 gold", 1500), ("a couple of gold pieces", 2)] {
            assert_eq!(parse_money(said, &coins), Some(gold * 10_000), "{said}");
        }
        assert_eq!(parse_money("two gold and fifty silver", &coins), Some(25_000));
        // A thing made of it is no payment.
        assert_eq!(parse_money("a gold ring", &coins), None);
        assert_eq!(parse_money("two silver spoons and three copper", &coins), Some(3));
        assert_eq!(kind_from("the Drowned Lantern tavern"), Some("tavern"));
        assert_eq!(kind_from("a little cottage"), Some("house"));
    }

    #[test]
    fn a_vacant_shop_is_bought_staffed_run_and_its_takings_collected() {
        let (mut w, p, here) = town();
        let lines = act(&w, "acquire", Some("a shop"), "buy a shop", 1);
        assert!(lines[0].contains("buys"), "{lines:?}");
        let shop = w.holding_here(w.entity_location(p).unwrap().unwrap(), p).unwrap();
        assert!(shop.is_none(), "it's next door, not here");
        let (hid, loc): (i64, i64) = w.db.query_row("SELECT id, location_id FROM holdings WHERE owner_id = ?1", params![p], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        w.move_entity(p, loc).unwrap();
        let clerk = w.add_entity("npc", "Pell", Some(loc), 2).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![clerk]).unwrap();
        w.seed_mind(clerk, "Eager.", &[], "friendly").unwrap();
        w.db.execute("UPDATE npc_minds SET honesty = 80, trust = 3 WHERE entity_id = ?1", params![clerk]).unwrap();
        w.learn("entity", clerk, "known").unwrap();
        let mut hired = false;
        for seed in 0..10 {
            w.set_turn(&format!("h{seed}"), "").unwrap();
            if act(&w, "hire", Some("Pell"), "to run my shop as manager", seed).iter().any(|l| l.contains("takes Pell on")) {
                hired = true;
                break;
            }
        }
        assert!(hired);
        let till: i64 = w.db.query_row("SELECT account_id FROM holdings WHERE id = ?1", params![hid], |r| r.get(0)).unwrap();
        w.transfer(0, till, 50_000, "float").unwrap();
        w.advance(30 * DAY).unwrap();
        w.run_holding(&mut Referee::seeded(3), hid).unwrap();
        let recent: String = w.db.query_row("SELECT recent FROM holdings WHERE id = ?1", params![hid], |r| r.get(0)).unwrap();
        let v: Value = serde_json::from_str(&recent).unwrap();
        assert!(v["takings"].as_i64().unwrap() > 0, "{recent}");
        assert!(v["wages"].as_i64().unwrap() > 0, "{recent}");
        let purse = w.purse(p).unwrap();
        let before = w.balance(purse).unwrap();
        w.set_turn("c1", "").unwrap();
        let lines = act(&w, "manage", None, "collect the takings", 4);
        assert!(lines.iter().any(|l| l.contains("takes")), "{lines:?}");
        assert!(w.balance(purse).unwrap() > before);
        let _ = here;
    }

    #[test]
    fn crushing_taxes_breed_unrest_and_can_cost_a_town() {
        let (w, p, here) = town();
        let h = w.add_holding("settlement", "Ashford", Some(here), Some(p), 2_000_000, 0, 0).unwrap();
        w.db.execute("UPDATE holdings SET policy = 'crushing', updated_at = 1 WHERE id = ?1", params![h]).unwrap();
        w.advance(200 * DAY).unwrap();
        w.run_holding(&mut Referee::seeded(9), h).unwrap();
        let unrest: i32 = w.db.query_row("SELECT unrest FROM settlements WHERE location_id = ?1", params![here], |r| r.get(0)).unwrap();
        assert!(unrest >= 7, "{unrest}");
        let owner: Option<i64> = w.db.query_row("SELECT owner_id FROM holdings WHERE id = ?1", params![h], |r| r.get(0)).unwrap_or(None);
        let _ = owner; // may or may not have fallen yet; the unrest is the point
    }

    #[test]
    fn dishonest_staff_skim_when_nobody_watches_and_an_audit_can_catch_it() {
        let (mut w, p, here) = town();
        let loc = w.add_location(Some(here), "building", "Corner Tavern", 0, "authored").unwrap();
        let h = w.add_holding("tavern", "Corner Tavern", Some(loc), Some(p), 40_000, 0, 0).unwrap();
        w.db.execute("UPDATE holdings SET updated_at = 1 WHERE id = ?1", params![h]).unwrap();
        let thief = w.add_entity("npc", "Sly Tom", Some(loc), 2).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id) VALUES (?1)", params![thief]).unwrap();
        w.seed_mind(thief, "Shifty.", &[], "neutral").unwrap();
        w.db.execute("UPDATE npc_minds SET honesty = 5 WHERE entity_id = ?1", params![thief]).unwrap();
        w.db.execute("INSERT INTO jobs (worker_id, holding_id, role, skill, wage, since) VALUES (?1, ?2, 'worker', 'persuasion', 10, 0)", params![thief, h]).unwrap();
        let till: i64 = w.db.query_row("SELECT account_id FROM holdings WHERE id = ?1", params![h], |r| r.get(0)).unwrap();
        w.transfer(0, till, 100_000, "float").unwrap();
        w.advance(20 * DAY).unwrap();
        w.run_holding(&mut Referee::seeded(5), h).unwrap();
        let recent: String = w.db.query_row("SELECT recent FROM holdings WHERE id = ?1", params![h], |r| r.get(0)).unwrap();
        let v: Value = serde_json::from_str(&recent).unwrap();
        assert!(v["skim"].as_i64().unwrap() > 0, "{recent}");
        w.move_entity(p, loc).unwrap();
        let mut caught = false;
        for seed in 0..15 {
            w.set_turn(&format!("a{seed}"), "").unwrap();
            if act(&w, "manage", None, "audit the books", seed).iter().any(|l| l.contains("skimming")) {
                caught = true;
                break;
            }
        }
        assert!(caught);
    }
}
