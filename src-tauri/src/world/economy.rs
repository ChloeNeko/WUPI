//! Money that makes sense. Every price starts from a base value (what it costs in an ordinary
//! town) and is scaled by where you are: how rich the place is, how big, how much of the thing
//! is around, how badly people want it. A night at an inn in a destitute hamlet and in an
//! opulent capital can differ by more than 100 times.
//!
//! Vendors are people. Greedy ones mark up, dishonest ones in poor towns try to scam, and the
//! player only catches it with a good eye. All money moves through a double entry ledger, so
//! properties, businesses and whole cities can be owned and earn or bleed money over time.

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use super::referee::{Degree, Referee};
use super::{err, Result, World};

pub const WEALTH: [&str; 7] = ["destitute", "poor", "modest", "comfortable", "wealthy", "rich", "opulent"];
const WEALTH_LEVEL: [f64; 7] = [0.35, 0.6, 1.0, 1.6, 3.0, 7.0, 20.0];
const SIZE_LEVEL: [f64; 6] = [0.8, 0.9, 1.0, 1.3, 1.8, 3.0];

/// The account money comes from and goes to when it enters or leaves the economy.
pub const WORLD_ACCOUNT: i64 = 0;

/// How strongly a category follows the local cost of living. Rooms and meals follow it fully,
/// a sword far less (it's made somewhere and carried in).
fn wealth_sensitivity(category: &str) -> f64 {
    match category {
        "lodging" | "food" | "drink" | "service" | "labor" | "property" => 1.0,
        "luxury" | "magic" => 0.8,
        "clothing" | "tools" | "animals" => 0.6,
        "weapons" | "armor" => 0.5,
        "materials" => 0.4,
        _ => 0.6,
    }
}

/// Big cities charge extra for things that need space and staff.
fn size_sensitivity(category: &str) -> f64 {
    match category {
        "lodging" | "food" | "drink" | "service" | "property" => 1.0,
        _ => 0.3,
    }
}

/// Masterwork costs about 4x ordinary, junk about a quarter.
fn quality_factor(quality: i32) -> f64 {
    2f64.powf((quality.clamp(0, 100) as f64 - 50.0) / 25.0)
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Settlement {
    pub location_id: i64,
    pub wealth: usize,
    pub size: usize,
    pub prosperity: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Quote {
    /// What it's really worth here.
    pub fair: i64,
    /// What the vendor asks.
    pub asked: i64,
    pub scam: bool,
    /// The player caught the inflated price.
    pub noticed: bool,
}

impl World {
    pub fn add_settlement(&self, location: i64, wealth: usize, size: usize) -> Result<()> {
        self.db
            .execute(
                "INSERT OR REPLACE INTO settlements (location_id, wealth, size) VALUES (?1, ?2, ?3)",
                params![location, wealth.min(6) as i64, size.min(5) as i64],
            )
            .map(|_| ())
            .map_err(err)
    }

    /// The settlement a place belongs to (a shop belongs to its town).
    pub fn settlement_of(&self, location: i64) -> Result<Option<Settlement>> {
        let mut cur = Some(location);
        while let Some(id) = cur {
            let s = self
                .db
                .query_row("SELECT wealth, size, prosperity FROM settlements WHERE location_id = ?1", params![id], |r| {
                    Ok(Settlement { location_id: id, wealth: r.get::<_, i64>(0)? as usize, size: r.get::<_, i64>(1)? as usize, prosperity: r.get(2)? })
                })
                .optional()
                .map_err(err)?;
            if s.is_some() {
                return Ok(s);
            }
            cur = self.db.query_row("SELECT parent_id FROM locations WHERE id = ?1", params![id], |r| r.get(0)).optional().map_err(err)?.flatten();
        }
        Ok(None)
    }

    pub fn set_market(&self, location: i64, category: &str, supply: f64, demand: f64) -> Result<()> {
        self.db
            .execute(
                "INSERT OR REPLACE INTO market (location_id, category, supply, demand) VALUES (?1, ?2, ?3, ?4)",
                params![location, category, supply, demand],
            )
            .map(|_| ())
            .map_err(err)
    }

    /// The multiplier on base value for a category at a place.
    pub fn price_level(&self, location: i64, category: &str) -> Result<f64> {
        // Out in the wilds there's no market; treat it like a poor hamlet.
        let s = self.settlement_of(location)?.unwrap_or(Settlement { location_id: location, wealth: 1, size: 0, prosperity: 1.0 });
        let ws = wealth_sensitivity(category);
        let mut level = WEALTH_LEVEL[s.wealth.min(6)].powf(ws) * SIZE_LEVEL[s.size.min(5)].powf(size_sensitivity(category)) * s.prosperity.powf(ws);
        let market: Option<(f64, f64)> = self
            .db
            .query_row("SELECT supply, demand FROM market WHERE location_id = ?1 AND category = ?2", params![s.location_id, category], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(err)?;
        if let Some((supply, demand)) = market {
            level *= (demand.max(0.05) / supply.max(0.05)).powf(0.7);
        }
        Ok(level)
    }

    pub fn fair_price(&self, location: i64, category: &str, base_value: i64, quality: i32) -> Result<i64> {
        Ok(((base_value as f64) * self.price_level(location, category)? * quality_factor(quality)).round().max(1.0) as i64)
    }

    /// What a vendor asks. Greed marks up; a dishonest vendor in a poor town will often try a
    /// scam, and the player only notices with a good enough eye.
    pub fn quote(
        &self,
        referee: &mut Referee,
        location: i64,
        vendor: Option<i64>,
        category: &str,
        base_value: i64,
        quality: i32,
        buyer_eye: f64,
    ) -> Result<Quote> {
        let fair = self.fair_price(location, category, base_value, quality)?;
        let (honesty, greed, wits) = match vendor {
            Some(v) => self
                .db
                .query_row(
                    "SELECT COALESCE(m.honesty, 50), COALESCE(m.greed, 50), e.wits FROM entities e LEFT JOIN npc_minds m ON m.entity_id = e.id WHERE e.id = ?1",
                    params![v],
                    |r| Ok((r.get::<_, i64>(0)? as f64, r.get::<_, i64>(1)? as f64, r.get::<_, i64>(2)? as f64)),
                )
                .optional()
                .map_err(err)?
                .unwrap_or((50.0, 50.0, 0.0)),
            None => (50.0, 50.0, 0.0),
        };
        let wealth = self.settlement_of(location)?.map(|s| s.wealth).unwrap_or(1);
        let poverty = (2.0 - wealth as f64).max(0.0) / 2.0;
        let markup = 1.0 + greed / 400.0;
        let scam_chance = ((100.0 - honesty) / 100.0).powf(1.5) * (0.15 + 0.85 * poverty);
        let scam = referee.happens(scam_chance);
        let mut asked = fair as f64 * markup * referee.variance(0.1);
        let mut noticed = false;
        if scam {
            asked *= 1.5 + referee.unit() * 2.5;
            noticed = referee.check(buyer_eye, 8.0 + wits).degree.succeeded();
        }
        Ok(Quote { fair, asked: asked.round().max(1.0) as i64, scam, noticed })
    }

    /// Haggling is a contest of wits. Overplaying it can make things worse.
    pub fn haggle(&self, referee: &mut Referee, quote: &Quote, buyer_skill: f64, vendor_wits: f64) -> i64 {
        let fair = quote.fair as f64;
        let asked = quote.asked as f64;
        let price = match referee.check(buyer_skill, 8.0 + vendor_wits).degree {
            Degree::CriticalSuccess => fair * 0.85,
            Degree::Success => (asked + fair * 0.95) / 2.0,
            Degree::Partial => asked * 0.95,
            Degree::Failure => asked,
            Degree::CriticalFailure => asked * 1.1,
        };
        price.round().max(1.0) as i64
    }

    /* Ledger */

    pub fn open_account(&self, owner_kind: &str, owner_id: Option<i64>, name: &str) -> Result<i64> {
        self.db
            .execute("INSERT INTO accounts (owner_kind, owner_id, name) VALUES (?1, ?2, ?3)", params![owner_kind, owner_id, name])
            .map_err(err)?;
        Ok(self.db.last_insert_rowid())
    }

    /// Someone's purse, opened the first time it's needed.
    pub fn purse(&self, entity: i64) -> Result<i64> {
        let found: Option<i64> = self
            .db
            .query_row("SELECT id FROM accounts WHERE owner_kind = 'entity' AND owner_id = ?1 ORDER BY id LIMIT 1", params![entity], |r| r.get(0))
            .optional()
            .map_err(err)?;
        match found {
            Some(id) => Ok(id),
            None => self.open_account("entity", Some(entity), "Purse"),
        }
    }

    pub fn balance(&self, account: i64) -> Result<i64> {
        self.db
            .query_row(
                "SELECT COALESCE((SELECT SUM(amount) FROM ledger WHERE to_account = ?1), 0) - COALESCE((SELECT SUM(amount) FROM ledger WHERE from_account = ?1), 0)",
                params![account],
                |r| r.get(0),
            )
            .map_err(err)
    }

    /// Moves money. Nobody but the world can spend what they don't have.
    pub fn transfer(&self, from: i64, to: i64, amount: i64, memo: &str) -> Result<()> {
        if amount <= 0 {
            return Err("amount must be positive".into());
        }
        if from != WORLD_ACCOUNT && self.balance(from)? < amount {
            return Err("not enough money".into());
        }
        self.db
            .execute(
                "INSERT INTO ledger (at, turn, from_account, to_account, amount, memo) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![self.now()?, self.turn, from, to, amount, memo],
            )
            .map(|_| ())
            .map_err(err)
    }

    /// A property, business, ship or whole settlement, with its own account for income and upkeep.
    pub fn add_holding(&self, kind: &str, name: &str, location: Option<i64>, owner: Option<i64>, value: i64, income: i64, upkeep: i64) -> Result<i64> {
        let account = self.open_account("holding", None, name)?;
        self.db
            .execute(
                "INSERT INTO holdings (kind, name, location_id, owner_id, account_id, value, income, upkeep) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![kind, name, location, owner, account, value, income, upkeep],
            )
            .map_err(err)?;
        let id = self.db.last_insert_rowid();
        self.db.execute("UPDATE accounts SET owner_id = ?2 WHERE id = ?1", params![account, id]).map_err(err)?;
        Ok(id)
    }

    /// "3 gold, 12 silver" using the story's coins. Coins are stored as JSON pairs of
    /// [name, value in base units], biggest first.
    pub fn money(&self, amount: i64) -> Result<String> {
        let coins: Vec<(String, i64)> = self
            .meta("currency")?
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_else(|| vec![("gold".into(), 10_000), ("silver".into(), 100), ("copper".into(), 1)]);
        if amount == 0 {
            return Ok(format!("0 {}", coins.last().map(|c| c.0.as_str()).unwrap_or("coins")));
        }
        let mut left = amount.abs();
        let mut parts = Vec::new();
        for (name, value) in &coins {
            if *value > 0 && left >= *value {
                parts.push(format!("{} {}", left / value, name));
                left %= value;
            }
        }
        Ok(parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn towns() -> (World, i64, i64, i64) {
        let w = World::in_memory().unwrap();
        let hamlet = w.add_location(None, "settlement", "Mudfork", 0, "authored").unwrap();
        let town = w.add_location(None, "settlement", "Ashford", 0, "authored").unwrap();
        let capital = w.add_location(None, "settlement", "Aurelion", 0, "authored").unwrap();
        w.add_settlement(hamlet, 0, 0).unwrap();
        w.add_settlement(town, 2, 2).unwrap();
        w.add_settlement(capital, 6, 5).unwrap();
        (w, hamlet, town, capital)
    }

    #[test]
    fn inns_cost_wildly_different_amounts() {
        let (w, hamlet, town, capital) = towns();
        let base = 50; // a night at an ordinary inn, in base units
        let h = w.fair_price(hamlet, "lodging", base, 50).unwrap();
        let t = w.fair_price(town, "lodging", base, 50).unwrap();
        let c = w.fair_price(capital, "lodging", base, 50).unwrap();
        assert_eq!(t, base);
        assert!(c as f64 / h as f64 > 100.0, "capital {c} vs hamlet {h}");
    }

    #[test]
    fn swords_travel_better_than_rooms() {
        let (w, hamlet, _, capital) = towns();
        let room = w.fair_price(capital, "lodging", 100, 50).unwrap() as f64 / w.fair_price(hamlet, "lodging", 100, 50).unwrap() as f64;
        let sword = w.fair_price(capital, "weapons", 100, 50).unwrap() as f64 / w.fair_price(hamlet, "weapons", 100, 50).unwrap() as f64;
        assert!(sword < room / 10.0);
    }

    #[test]
    fn scarcity_raises_prices() {
        let (w, _, town, _) = towns();
        let before = w.fair_price(town, "food", 100, 50).unwrap();
        w.set_market(town, "food", 0.3, 1.5).unwrap();
        assert!(w.fair_price(town, "food", 100, 50).unwrap() > before * 2);
    }

    #[test]
    fn poor_towns_scam_more() {
        let (w, hamlet, _, capital) = towns();
        let crook = w.add_entity("npc", "Old Gil", Some(hamlet), 1).unwrap();
        w.db.execute("INSERT INTO npc_minds (entity_id, honesty, greed) VALUES (?1, 20, 70)", params![crook]).unwrap();
        let mut r = Referee::seeded(11);
        let mut poor = 0;
        let mut rich = 0;
        for _ in 0..1000 {
            if w.quote(&mut r, hamlet, Some(crook), "food", 20, 50, 5.0).unwrap().scam {
                poor += 1;
            }
            if w.quote(&mut r, capital, Some(crook), "food", 20, 50, 5.0).unwrap().scam {
                rich += 1;
            }
        }
        assert!(poor > rich * 3, "poor {poor} rich {rich}");
    }

    #[test]
    fn ledger_balances_and_refuses_overspending() {
        let (w, _, town, _) = towns();
        let p = w.add_entity("player", "Rook", Some(town), 1).unwrap();
        let purse = w.purse(p).unwrap();
        w.transfer(WORLD_ACCOUNT, purse, 250, "starting coin").unwrap();
        assert_eq!(w.balance(purse).unwrap(), 250);
        let shop = w.add_holding("business", "The Drowned Lantern", Some(town), Some(p), 50_000, 300, 120).unwrap();
        let shop_acct: i64 = w.db.query_row("SELECT account_id FROM holdings WHERE id = ?1", params![shop], |r| r.get(0)).unwrap();
        w.transfer(purse, shop_acct, 200, "stock").unwrap();
        assert_eq!(w.balance(purse).unwrap(), 50);
        assert!(w.transfer(purse, shop_acct, 51, "too much").is_err());
        assert_eq!(w.money(31_205).unwrap(), "3 gold, 12 silver, 5 copper");
    }
}
