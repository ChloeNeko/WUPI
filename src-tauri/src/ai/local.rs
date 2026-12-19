//! The local narrator's own settings (Settings > Local): its sampler, and words it may
//! never write. Kept in Data\Settings\local.json and read at every turn, so a change takes effect
//! from the next reply. The defaults are the sampler the narrator was tuned with (profiles.rs).
//!
//! Banned words are caught the way overused names are (names.rs): the stream is watched word by
//! word and steered past one before any of it shows. That needs the local model's tokens, so it
//! only applies while the local model narrates.

use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use super::gguf::Family;

/// How many banned words are kept.
const MAX_WORDS: usize = 300;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LocalConfig {
    pub temperature: f64,
    pub top_k: u32,
    pub top_p: f64,
    pub min_p: f64,
    pub repeat_penalty: f64,
    /// DRY's multiplier: how hard repeated runs of words are pushed away. 0 is off.
    pub dry: f64,
    /// How much a token already written is pushed away, once, however often it came. Qwen asks
    /// for it with thinking off; Gemma doesn't use it.
    pub presence_penalty: f64,
    /// Single words, lowercase.
    pub banned_words: Vec<String>,
}

impl Default for LocalConfig {
    fn default() -> Self {
        defaults_for(Family::Gemma)
    }
}

/// The sampler each model family was made to write with. Gemma's is the one the narrator was
/// tuned with; Qwen's is Qwen's own for replies without thinking (top_p and top_k trim, no min_p,
/// a presence penalty against loops), with WUPI's DRY kept on top.
pub fn defaults_for(f: Family) -> LocalConfig {
    match f {
        Family::Gemma => LocalConfig { temperature: 1.0, top_k: 64, top_p: 1.0, min_p: 0.1, repeat_penalty: 1.0, dry: 0.8, presence_penalty: 0.0, banned_words: Vec::new() },
        Family::Qwen => LocalConfig { temperature: 0.7, top_k: 20, top_p: 0.8, min_p: 0.0, repeat_penalty: 1.0, dry: 0.8, presence_penalty: 1.5, banned_words: Vec::new() },
    }
}

/// The local model changed (setup.rs): its sampler goes back to that model's own, and the banned
/// words stay. Works before the engine has loaded these settings too.
pub fn reset_for(f: Family, data: &Path) -> Result<(), String> {
    let mut fresh = defaults_for(f);
    match LOCAL.get() {
        Some(_) => {
            fresh.banned_words = config().banned_words;
            set_config(fresh)
        }
        None => {
            let file = data.join("Settings").join("local.json");
            let saved: LocalConfig = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            fresh.banned_words = saved.banned_words;
            if let Some(d) = file.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            let text = serde_json::to_string_pretty(&fresh.checked()).map_err(|e| e.to_string())?;
            super::story::write_atomic(&file, &text).map_err(|e| e.to_string())?;
            crate::logs::line("[local] sampler set to the new local model's own");
            Ok(())
        }
    }
}

/// A banned word as it's kept: one word (letters, digits and apostrophes), lowercase.
fn word(w: &str) -> Option<String> {
    let w = w.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    (!w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || c == '\'') && w.chars().count() <= 40).then_some(w)
}

impl LocalConfig {
    /// Inside the ranges Settings offers, whatever the file says.
    fn checked(mut self) -> LocalConfig {
        let d = LocalConfig::default();
        let fix = |v: f64, lo: f64, hi: f64, fallback: f64| if v.is_finite() { v.clamp(lo, hi) } else { fallback };
        self.temperature = fix(self.temperature, 0.0, 2.0, d.temperature);
        self.top_k = self.top_k.min(200);
        self.top_p = fix(self.top_p, 0.0, 1.0, d.top_p);
        self.min_p = fix(self.min_p, 0.0, 1.0, d.min_p);
        self.repeat_penalty = fix(self.repeat_penalty, 1.0, 2.0, d.repeat_penalty);
        self.dry = fix(self.dry, 0.0, 2.0, d.dry);
        self.presence_penalty = fix(self.presence_penalty, 0.0, 2.0, d.presence_penalty);
        let mut words: Vec<String> = Vec::new();
        for w in self.banned_words.iter().filter_map(|w| word(w)) {
            if !words.contains(&w) {
                words.push(w);
            }
        }
        words.truncate(MAX_WORDS);
        self.banned_words = words;
        self
    }
}

struct Local {
    file: PathBuf,
    config: RwLock<LocalConfig>,
    /// Whether these settings were ever saved. Until they are, the sampler is the running model's
    /// own: with no local.json, Qwen 4 once narrated on Gemma's (hotter, no presence penalty).
    saved: std::sync::atomic::AtomicBool,
}

static LOCAL: OnceLock<Local> = OnceLock::new();

/// Loads the saved settings, once (later calls, from an engine restart, keep what's loaded).
pub fn init(data: &Path) {
    let file = data.join("Settings").join("local.json");
    let saved: Option<LocalConfig> = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok());
    let was = saved.is_some();
    let _ = LOCAL.set(Local { file, config: RwLock::new(saved.unwrap_or_default().checked()), saved: std::sync::atomic::AtomicBool::new(was) });
}

pub fn config() -> LocalConfig {
    let Some(l) = LOCAL.get() else { return defaults_for(super::format::family()) };
    let c = l.config.read().map(|c| c.clone()).unwrap_or_default();
    if l.saved.load(std::sync::atomic::Ordering::SeqCst) {
        c
    } else {
        LocalConfig { banned_words: c.banned_words, ..defaults_for(super::format::family()) }
    }
}

pub fn set_config(c: LocalConfig) -> Result<(), String> {
    let l = LOCAL.get().ok_or("the local settings aren't loaded")?;
    let c = c.checked();
    crate::logs::line(&format!(
        "[local] narrator sampler t {} top_k {} top_p {} min_p {} rep {} dry {} presence {}; {} banned word{}",
        c.temperature,
        c.top_k,
        c.top_p,
        c.min_p,
        c.repeat_penalty,
        c.dry,
        c.presence_penalty,
        c.banned_words.len(),
        if c.banned_words.len() == 1 { "" } else { "s" }
    ));
    let text = serde_json::to_string_pretty(&c).map_err(|e| e.to_string())?;
    if let Ok(mut cur) = l.config.write() {
        *cur = c;
    }
    l.saved.store(true, std::sync::atomic::Ordering::SeqCst);
    super::story::write_atomic(&l.file, &text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_the_file_are_kept_in_range_and_words_are_single_and_lowercase() {
        let c: LocalConfig = serde_json::from_str(r#"{ "temperature": 9, "topK": 900, "minP": -1, "repeatPenalty": 0.5, "bannedWords": [" Ozone ", "ozone", "shivers down", "tapestry,", "", "don't"] }"#).unwrap();
        let c = c.checked();
        assert_eq!((c.temperature, c.top_k, c.min_p, c.repeat_penalty), (2.0, 200, 0.0, 1.0));
        assert_eq!(c.top_p, 1.0, "left out: the default");
        assert_eq!(c.banned_words, ["ozone", "tapestry", "don't"]);
    }
}
