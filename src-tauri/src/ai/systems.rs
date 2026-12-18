//! Switches for every system beyond the narrator, so each one can be tested on its own. They
//! live in Settings > General (src/lib/prefs.tsx) and ride along with every story the play
//! screen sends (StoryIn.systems), so flipping one takes effect on the next turn.
//!
//! Always on, whatever the switches say: the narrator, memory and Codex recall, the name guard and
//! dash filter, rerolls, edits, undo, the Author (highlight rewrite), the WUPI Assistant. The
//! Director has its own switch already: each story's choices drawer.
//!
//! A story sent without switches (tests, the prompt lab) has every system on, so the existing
//! tests keep exercising the whole engine.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Systems {
    /// The full engine narrator instructions (GM note tags for outcome, scene, people, events,
    /// threads, time, ending). Off: a plain narrator that judges outcomes by the fiction and only
    /// reads <memory> and <lore>.
    pub engine_narrator: bool,
    /// Crafter and Cartographer: the player sheet, places, the people in them, roads, building
    /// ahead of the player, and the <scene>/<here> notes. Every system below except the recap
    /// needs this on to have anything to work with.
    pub world: bool,
    /// Interpreter and Referee: reading the player's turn into actions, the dice, <outcome>,
    /// <condition>, travel and death. Needs world and the GM Prompt: without it the narrator is
    /// told to judge outcomes itself, and two referees disagree.
    pub referee: bool,
    /// Prices, buying and selling through the Referee, owned or rented places (<holding>), and the
    /// coin rules for out of character questions. Needs world and referee.
    pub economy: bool,
    /// Fight plans for people with a mind. Needs world, referee and performer.
    pub tactics: bool,
    /// The Tracker reading each narrator message into world changes. Needs world.
    pub tracker: bool,
    /// The Performer (NPC feelings, memories, intentions), minds from the Codex, and the
    /// <people> note. Needs world.
    pub performer: bool,
    /// News spreading, <rumor>, and news on arrival. Needs world.
    pub rumors: bool,
    /// <event>: the law, grudges, wanderers, thieves, weather, people back from errands. Needs world.
    pub events: bool,
    /// <time>: the time of day when it moves into a new part of the day. Needs world.
    pub time: bool,
    /// The Archivist and <threads>. Needs world.
    pub archivist: bool,
    /// The Scenarist (milestones, endings, timeline) and <ending>. Needs world.
    pub scenario: bool,
    /// People out of sight living on, and places catching up when the player walks in. Needs world.
    pub offscreen: bool,
    /// The Developer moving the wider world every few story days. Needs world.
    pub developer: bool,
    /// The "Previously" recap after time away.
    pub recap: bool,
}

impl Systems {
    pub fn all_on() -> Systems {
        Systems {
            engine_narrator: true,
            world: true,
            referee: true,
            economy: true,
            tactics: true,
            tracker: true,
            performer: true,
            rumors: true,
            events: true,
            time: true,
            archivist: true,
            scenario: true,
            offscreen: true,
            developer: true,
            recap: true,
        }
    }

    /// The switches as they really apply: one whose needs are off is off too. Settings keeps a
    /// dimmed switch as it was set (so it comes back when its needs do), so the story it sends
    /// can carry one on whose needs are off. Mirrors LIST in src/components/settings/SystemsForm.tsx.
    pub fn settle(mut self) -> Systems {
        self.referee &= self.world && self.engine_narrator;
        self.economy &= self.world && self.referee;
        self.tracker &= self.world;
        self.performer &= self.world;
        self.tactics &= self.world && self.referee && self.performer;
        self.rumors &= self.world;
        self.events &= self.world;
        self.time &= self.world;
        self.archivist &= self.world;
        self.scenario &= self.world;
        self.offscreen &= self.world;
        self.developer &= self.world;
        self
    }

    /// The names of the systems that are on, for the log.
    pub fn on(&self) -> Vec<String> {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(m)) => m.into_iter().filter(|(_, v)| v.as_bool() == Some(true)).map(|(k, _)| k).collect(),
            _ => Vec::new(),
        }
    }

    pub fn describe(&self) -> String {
        let on = self.on();
        if on.is_empty() { "narrator only".into() } else { format!("narrator + {}", on.join(", ")) }
    }
}

/// StoryIn.systems, settled on the way in. Online Only (no local model) has no world: the
/// systems that read or build it run on the local model, so they're off with it.
pub fn settled<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Systems, D::Error> {
    Systems::deserialize(d).map(|s| s.local_off(super::api::online_only()).settle())
}

impl Systems {
    /// Online Only: the world and the full GM Prompt go (and everything that needs them, by
    /// `settle`); the narrator, memory, the Codex and the recap stay.
    pub fn local_off(mut self, online_only: bool) -> Systems {
        if online_only {
            self.world = false;
            self.engine_narrator = false;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_whose_needs_are_off_is_off() {
        let s: Systems = serde_json::from_str(r#"{ "world": true, "referee": true, "economy": true, "tactics": true, "performer": true }"#).unwrap();
        let s = s.settle();
        assert!(!s.referee, "no referee without the GM Prompt");
        assert!(!s.economy && !s.tactics, "nor what needs the referee");
        assert!(s.performer);
        let all = Systems::all_on();
        assert_eq!(all.clone().settle(), all);
        assert_eq!(all.clone().local_off(false).settle(), all);
        assert_eq!(all.clone().local_off(true).settle().on(), vec!["recap".to_string()], "online only keeps what runs without the local model");
        let s: Systems = serde_json::from_str(r#"{ "tracker": true, "scenario": true, "recap": true }"#).unwrap();
        assert_eq!(s.settle().on(), vec!["recap".to_string()], "nothing in the world runs without the world");
    }

    #[test]
    fn missing_keys_are_off_and_all_on_covers_every_switch() {
        let s: Systems = serde_json::from_str(r#"{ "tracker": true }"#).unwrap();
        assert_eq!(s.on(), vec!["tracker".to_string()]);
        let all = Systems::all_on();
        let n = serde_json::to_value(&all).unwrap().as_object().unwrap().len();
        assert_eq!(all.on().len(), n);
    }
}
