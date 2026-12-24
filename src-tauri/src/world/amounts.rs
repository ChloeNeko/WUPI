//! Amounts as people write them: "two hundred gold", "forty-five minutes", "an hour and a half",
//! "a couple of the arrows", "1,500". Every number the engine reads from words goes through here.
//! Each reader used to look at the one word before the unit, so "two hundred gold" paid a
//! hundred and "forty-five minutes later" passed five.

/// Lowercase words and numbers. "1,500" and "2.5" stay whole; anything else that isn't a letter
/// or a digit splits, so "forty-five" is two words.
pub fn tokens(text: &str) -> Vec<String> {
    let c: Vec<char> = text.to_lowercase().chars().collect();
    let digit = |i: usize| c.get(i).is_some_and(|x| x.is_ascii_digit());
    let mut out = Vec::new();
    let mut word = String::new();
    for (i, &ch) in c.iter().enumerate() {
        // Digits before and after: a thousands comma has exactly three after it.
        let inside = i > 0 && digit(i - 1) && digit(i + 1);
        if ch.is_alphanumeric() || (ch == '.' && inside && !word.contains('.')) {
            word.push(ch);
        } else if ch == ',' && inside && digit(i + 2) && digit(i + 3) && !digit(i + 4) {
            // Left out: "1,500" is 1500.
        } else if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn small(w: &str) -> Option<f64> {
    const ONES: [&str; 9] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
    ONES.iter().position(|o| *o == w).map(|i| i as f64 + 1.0)
}

fn teen(w: &str) -> Option<f64> {
    const TEENS: [&str; 10] = ["ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
    TEENS.iter().position(|o| *o == w).map(|i| i as f64 + 10.0)
}

fn tens(w: &str) -> Option<f64> {
    const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    TENS.iter().position(|o| *o == w).map(|i| i as f64 * 10.0 + 20.0)
}

fn is_a(w: &str) -> bool {
    matches!(w, "a" | "an")
}

/// A whole run of words as one number, or None when they aren't one.
fn number(t: &[String]) -> Option<f64> {
    let w: Vec<&str> = t.iter().map(String::as_str).collect();
    match w.as_slice() {
        [] => return None,
        ["another"] => return Some(1.0),
        ["half"] | ["half", "a" | "an" | "the"] | ["a" | "one", "half"] => return Some(0.5),
        ["half", "dozen"] | ["half", "a", "dozen"] | ["a", "half", "dozen"] => return Some(6.0),
        ["quarter"] | ["a" | "one", "quarter"] | ["quarter", "of", "a" | "an"] | ["a" | "one", "quarter", "of", "a" | "an"] => return Some(0.25),
        ["three", "quarters", "of", "a" | "an"] => return Some(0.75),
        [n @ .., "and", "a", "half"] if !n.is_empty() => return number(&t[..n.len()]).filter(|n| *n >= 1.0).map(|n| n + 0.5),
        // "A couple of hours", "dozens of arrows".
        [n @ .., "of"] if n.last().is_some_and(|l| matches!(*l, "couple" | "dozen" | "dozens")) => return number(&t[..n.len()]),
        _ => {}
    }
    // What the last word was, which decides what may follow it.
    #[derive(PartialEq, Clone, Copy)]
    enum Last {
        Start,
        A,
        Unit,
        Tens,
        Vague,
        Hundred,
        Thousand,
        And,
        Done,
    }
    let (mut total, mut group, mut last) = (0.0f64, 0.0f64, Last::Start);
    for (i, w) in w.iter().enumerate() {
        let open = matches!(last, Last::Start | Last::Hundred | Last::Thousand | Last::And);
        last = if is_a(w) && i == 0 {
            group = 1.0;
            Last::A
        } else if *w == "and" && matches!(last, Last::Hundred | Last::Thousand) {
            Last::And
        } else if let Some(n) = small(w).filter(|_| open || last == Last::Tens) {
            group += n;
            Last::Unit
        } else if let Some(n) = teen(w).filter(|_| open) {
            group += n;
            Last::Unit
        } else if let Some(n) = tens(w).filter(|_| open) {
            group += n;
            Last::Tens
        } else if w.starts_with(|c: char| c.is_ascii_digit()) && open {
            // "A hundred and 50": the digits fill what the word before left empty.
            let n = w.parse::<f64>().ok().filter(|n| i == 0 || *n < if group > 0.0 { 100.0 } else { 1000.0 })?;
            group += n;
            Last::Unit
        } else if matches!(*w, "few" | "couple" | "several") && matches!(last, Last::Start | Last::A) {
            group = match *w {
                "few" => 3.0,
                "couple" => 2.0,
                _ => 4.0,
            };
            Last::Vague
        } else if matches!(*w, "hundred" | "hundreds") && (matches!(last, Last::Start | Last::A | Last::Unit | Last::Tens | Last::Vague) || (last == Last::Thousand && group == 0.0)) {
            group = group.max(1.0) * 100.0;
            Last::Hundred
        } else if matches!(*w, "dozen" | "dozens") && matches!(last, Last::Start | Last::A | Last::Unit | Last::Tens | Last::Vague) {
            group = group.max(1.0) * 12.0;
            Last::Done
        } else if matches!(*w, "thousand" | "thousands") && total == 0.0 && !matches!(last, Last::Thousand | Last::And | Last::Done) {
            total = group.max(1.0) * 1000.0;
            group = 0.0;
            Last::Thousand
        } else {
            return None;
        };
    }
    (last != Last::And).then_some(total + group)
}

/// Whether this word alone is part of a number (never "a", which is mostly just "a").
pub fn is_number(w: &str) -> bool {
    number(std::slice::from_ref(&w.to_string())).is_some() && !is_a(w)
}

/// Words that say nothing about how many: "a good two hours", "three whole days".
const FILLER: [&str; 9] = ["good", "full", "whole", "solid", "long", "short", "more", "extra", "further"];

/// The number said right before word `i`, and where it starts: the longest run of words there
/// that reads as one.
pub fn before(t: &[String], i: usize) -> Option<(f64, usize)> {
    let mut end = i.min(t.len());
    while end > 0 && FILLER.contains(&t[end - 1].as_str()) {
        end -= 1;
    }
    let (n, mut start) = (end.saturating_sub(9)..end).find_map(|s| number(&t[s..end]).map(|n| (n, s)))?;
    // "A good two hours", "another three days".
    if start >= 2 && FILLER.contains(&t[start - 1].as_str()) && is_a(&t[start - 2]) {
        start -= 2;
    }
    if start >= 1 && t[start - 1] == "another" {
        start -= 1;
    }
    Some((n, start))
}

/// A length of time read from words: "two hours and thirty minutes", "an hour and a half".
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Length {
    pub minutes: f64,
    /// Whether a number was said with it. "Hours later" has none and counts as one.
    pub counted: bool,
    /// Its first word, and the one after its last.
    pub start: usize,
    pub end: usize,
}

/// The length of time whose first unit is word `i`; `unit` says how many minutes a unit word is.
pub fn length(t: &[String], i: usize, unit: &dyn Fn(&str) -> Option<i64>) -> Option<Length> {
    let mut last = unit(t.get(i)?)? as f64;
    let said = before(t, i);
    let mut out = Length { minutes: said.map_or(1.0, |s| s.0) * last, counted: said.is_some(), start: said.map_or(i, |s| s.1), end: i + 1 };
    loop {
        let rest = &t[out.end..];
        if matches!(rest, [a, b, c, after @ ..] if a == "and" && b == "a" && c == "half" && !after.first().is_some_and(|w| unit(w).is_some())) {
            out.minutes += last / 2.0;
            out.end += 3;
            return Some(out);
        }
        // Smaller units after it are part of it, when they have a number of their own.
        let from = out.end + usize::from(rest.first().is_some_and(|w| w == "and"));
        let more = (from + 1..t.len().min(from + 8)).find_map(|j| {
            let u = unit(&t[j])? as f64;
            let (n, start) = before(t, j)?;
            (start == from && u < last).then_some((n, u, j + 1))
        });
        let Some((n, u, end)) = more else { return Some(out) };
        out.minutes += n * u;
        out.end = end;
        last = u;
    }
}

/// One form for a thing's singular and plural: "torches" and "torch", "knives" and "knife".
fn stem(w: &str) -> String {
    let cut = |end: &str, put: &str| w.strip_suffix(end).filter(|s| s.len() >= 2).map(|s| format!("{s}{put}"));
    match w {
        "staves" | "staffs" => "staff".into(),
        "feet" => "foot".into(),
        "teeth" => "tooth".into(),
        _ => ["ches", "shes", "xes", "sses"]
            .iter()
            .find_map(|e| cut(e, &e[..e.len() - 2]))
            .or_else(|| ["knives", "loaves", "leaves", "scarves", "wolves", "halves"].contains(&w).then(|| w[..w.len() - 3].to_string() + "f"))
            .or_else(|| w.strip_suffix("ies").filter(|s| s.len() >= 3).map(|s| format!("{s}y")))
            .or_else(|| (!w.ends_with("ss") && !w.ends_with("us")).then(|| cut("s", "")).flatten())
            .unwrap_or_else(|| if w == "knife" { "knif".into() } else { w.into() }),
    }
}

/// Things there's no single one of: "the bread" is all of it, however many it's counted as.
const MASS: [&str; 34] = [
    "ale", "ammo", "ammunition", "beer", "bread", "cash", "cheese", "cloth", "clothing", "coal", "dust", "equipment", "flour", "food", "firewood", "fish", "gear", "grain", "hay", "iron", "jerky", "leather",
    "loot", "meat", "oil", "ore", "powder", "rice", "rope", "salt", "timber", "water", "wine", "wood",
];

const MEASURES: [&str; 32] = [
    "bag", "barrel", "bottle", "bowl", "box", "bundle", "coil", "crate", "cup", "flask", "glass", "handful", "jar", "jug", "keg", "loaf", "mug", "pack", "piece", "pint", "plate", "pot", "pouch", "roll", "sack",
    "skin", "slice", "strip", "tankard", "tin", "vial", "waterskin",
];

/// What words say about how many of something.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said {
    Count(i64),
    /// Every one: "all my arrows", "the arrows".
    All,
    /// The words never speak of it.
    Nothing,
}

/// A number that is all a taking or handing over says: "buy one", "give her two", "grab a few and
/// go". One with a thing after it ("buy two ales") is about that thing.
fn bare(t: &[String]) -> Option<f64> {
    const DEALS: [&str; 24] = [
        "buy", "buys", "purchase", "purchases", "take", "takes", "grab", "grabs", "get", "gets", "steal", "steals", "sell", "sells", "give", "gives", "hand", "hands", "drop", "drops", "leave", "leaves", "pocket", "pockets",
    ];
    const AFTER: [&str; 18] = ["and", "then", "for", "from", "with", "to", "before", "off", "please", "more", "at", "as", "so", "but", "on", "in", "while", "back"];
    (1..t.len()).find_map(|i| {
        let verb = i - usize::from(i >= 2 && matches!(t[i - 1].as_str(), "him" | "her" | "them" | "me" | "back"));
        if !DEALS.contains(&t[verb - 1].as_str()) {
            return None;
        }
        (i + 1..=t.len().min(i + 5)).rev().find_map(|e| {
            let ends = t.get(e).is_none_or(|w| AFTER.contains(&w.as_str()));
            (ends && !(e == i + 1 && is_a(&t[i]))).then(|| number(&t[i..e])).flatten()
        })
    })
}

/// How many of `name` the words say, out of `have`: "two of the healing potions", "half my
/// arrows", "a torch".
pub fn how_many(text: &str, name: &str, have: i64) -> Said {
    let lower = text.to_lowercase();
    let t = tokens(text);
    let named = tokens(name);
    let head = named.iter().position(|w| w == "of").filter(|at| *at > 0).map_or(named.last(), |at| named.get(at - 1)).map(|w| stem(w));
    let Some(head) = head else { return Said::Nothing };
    let at = |i: usize| t.get(i).map_or("", String::as_str);
    let determiner = |w: &str| matches!(w, "the" | "my" | "his" | "her" | "their" | "our" | "your" | "its" | "these" | "those" | "this" | "that");
    let count = |i: usize| -> Option<i64> {
        let (n, start) = before(&t, i)?;
        // "A two-handed sword" is one sword.
        if i > 0 && t.get(i).is_some() && lower.contains(&format!("{}-{}", t[i - 1], t[i])) {
            return None;
        }
        if n < 1.0 {
            // Half a loaf is one loaf broken; half the arrows is half of them.
            return Some(if t[start..i].iter().any(|w| is_a(w)) { 1 } else { (have as f64 * n).ceil() as i64 });
        }
        Some(n.round() as i64)
    };
    let (mut one, mut all) = (false, false);
    for k in 0..t.len() {
        if stem(&t[k]) != head {
            continue;
        }
        let plural = t[k] != head && t[k].ends_with('s');
        // Back over the rest of its name, then over a word or two describing it.
        let mut j = k;
        while j > 0 && named.contains(&t[j - 1]) && !is_number(at(j - 1)) {
            j -= 1;
        }
        if j >= 2 && at(j - 1) == "of" && MEASURES.contains(&stem(at(j - 2)).as_str()) {
            j -= 2;
        }
        let mut found = None;
        for back in 0..=2 {
            if j < back || (back > 0 && (determiner(at(j - back)) || matches!(at(j - back), "of" | "to" | "and" | "for" | "with" | "from" | "at" | "then"))) {
                break;
            }
            let here = j - back;
            found = count(here).filter(|n| *n > 1 || !plural);
            // "Two of the arrows", "half my arrows", "both the potions".
            if found.is_none() && here >= 1 && determiner(at(here - 1)) {
                let of = here - 1;
                let from = if of >= 1 && at(of - 1) == "of" { of - 1 } else { of };
                found = if from < of || of >= 1 && at(of - 1) == "half" { count(from) } else { None };
                if found.is_none() && of >= 1 && at(of - 1) == "both" {
                    found = Some(2);
                }
            }
            if found.is_none() && here >= 1 && at(here - 1) == "both" {
                found = Some(2);
            }
            if found.is_some() {
                break;
            }
        }
        if let Some(n) = found.filter(|n| *n >= 1) {
            return Said::Count(n.min(have.max(1)));
        }
        if plural || MASS.contains(&head.as_str()) { all = true } else { one = true }
    }
    // "Three of them".
    for i in 1..t.len() {
        if at(i) == "of" && matches!(at(i + 1), "them" | "these" | "those") && let Some(n) = count(i).filter(|n| *n >= 1) {
            return Said::Count(n.min(have.max(1)));
        }
    }
    // "I look over her torches and buy one": the number stands for what was just named.
    if (one || all) && let Some(n) = bare(&t).filter(|n| *n >= 1.0) {
        return Said::Count((n.round() as i64).min(have.max(1)));
    }
    all |= (0..t.len()).any(|i| match at(i) {
        "everything" => true,
        "all" => matches!(at(i + 1), "" | "of" | "them" | "the"),
        _ => false,
    });
    if all {
        Said::All
    } else if one {
        Said::Count(1)
    } else {
        Said::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_the_way_people_write_them() {
        let read = |s: &str| {
            let t = tokens(&format!("give {s} gold"));
            before(&t, t.len() - 1).map(|b| b.0)
        };
        for (said, n) in [
            ("a", 1.0),
            ("three", 3.0),
            ("sixty", 60.0),
            ("thirteen", 13.0),
            ("twenty five", 25.0),
            ("forty-five", 45.0),
            ("two hundred", 200.0),
            ("a hundred and fifty", 150.0),
            ("two hundred and twenty-five", 225.0),
            ("a hundred and 50", 150.0),
            ("three thousand five hundred", 3500.0),
            ("a thousand and one", 1001.0),
            ("1,500", 1500.0),
            ("2.5", 2.5),
            ("5 thousand", 5000.0),
            ("a dozen", 12.0),
            ("two dozen", 24.0),
            ("half a dozen", 6.0),
            ("a few hundred", 300.0),
            ("a couple of", 2.0),
            ("several", 4.0),
            ("half a", 0.5),
            ("two and a half", 2.5),
            ("a good two", 2.0),
            ("three more", 3.0),
        ] {
            assert_eq!(read(said), Some(n), "{said}");
        }
        for not in ["the", "some", "her"] {
            assert_eq!(read(not), None, "{not}");
        }
        // Two numbers side by side are two numbers: the nearer one is meant.
        assert_eq!(read("two or three"), Some(3.0));
        assert_eq!(read("two silver and fifty"), Some(50.0));
    }

    #[test]
    fn lengths_add_up_their_parts() {
        let unit = |w: &str| match w.trim_end_matches('s') {
            "minute" => Some(1),
            "hour" => Some(60),
            "day" => Some(1440),
            _ => None,
        };
        let read = |s: &str| {
            let t = tokens(s);
            let i = t.iter().position(|w| unit(w).is_some()).unwrap();
            length(&t, i, &unit).unwrap()
        };
        for (said, minutes) in [
            ("an hour and a half", 90.0),
            ("two and a half hours", 150.0),
            ("half an hour", 30.0),
            ("a quarter of an hour", 15.0),
            ("two hours and thirty minutes", 150.0),
            ("a day, two hours and five minutes", 1565.0),
            ("2.5 hours", 150.0),
            ("an hour and a bit", 60.0),
            ("two hours and the minutes crawl", 120.0),
        ] {
            assert_eq!(read(said).minutes, minutes, "{said}");
            assert!(read(said).counted);
        }
        assert!(!read("hours later").counted);
        let l = read("I wait two hours and ten minutes more");
        assert_eq!((l.start, l.end), (2, 7));
    }

    #[test]
    fn how_many_of_a_thing_the_words_ask_for() {
        for (said, name, n) in [
            ("two healing potions", "healing potion", Said::Count(2)),
            ("I hand her two of my healing potions", "healing potion", Said::Count(2)),
            ("half the arrows", "arrows", Said::Count(5)),
            ("half of my arrows", "arrows", Said::Count(5)),
            ("a torch", "torches", Said::Count(1)),
            ("give Mara the torch", "torch", Said::Count(1)),
            ("three small torches", "torch", Said::Count(3)),
            ("both potions", "healing potion", Said::Count(2)),
            ("a dozen arrows", "arrow", Said::Count(10)),
            ("two bottles of wine", "wine", Said::Count(2)),
            ("two loaves of bread", "loaf of bread", Said::Count(2)),
            ("three of them", "arrows", Said::Count(3)),
            ("I look over the arrows, then hand Mara four arrows", "arrows", Said::Count(4)),
            ("torches I look over her torches and buy one", "torch", Said::Count(1)),
            ("I count my arrows and give her two for the road", "arrows", Said::Count(2)),
            ("I eye the torches and grab a few", "torch", Said::Count(3)),
            ("I hand her the arrows and buy two ales", "arrows", Said::All),
            // All of it, or nothing said.
            ("my arrows", "arrows", Said::All),
            ("the bread", "bread", Said::All),
            ("all of them", "arrows", Said::All),
            ("with a nod", "arrows", Said::Nothing),
            ("", "arrows", Said::Nothing),
            // One sword, however many hands it takes.
            ("a two-handed sword", "two-handed sword", Said::Count(1)),
        ] {
            assert_eq!(how_many(said, name, 10), n, "{said} / {name}");
        }
    }
}
