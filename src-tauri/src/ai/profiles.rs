//! Sampler profiles, one per job. Same model, different settings: prose jobs get the creative
//! profile with dash bans and DRY, data jobs get near greedy sampling and a JSON schema.

use serde_json::{json, Value};
use std::fmt::Write;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// A fresh random seed per call, picked here so it can be logged and replayed.
pub fn seed() -> u32 {
    static N: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let mut x = t ^ N.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    // splitmix64
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((x ^ (x >> 31)) & 0xFFFF_FFFE) as u32
}

/// The dash and "<" token bans, read from the running model's vocab, so structured jobs get them
/// too: no prompt has to ask for them, and neither JSON nor any text field needs those tokens.
/// Replaced whenever the engine starts on a model (ai::Ai::start): token ids belong to one vocab,
/// and another model's would ban the wrong tokens.
static BANS: RwLock<Vec<u32>> = RwLock::new(Vec::new());

pub fn set_bans(bans: &[u32]) {
    *BANS.write().unwrap_or_else(|e| e.into_inner()) = bans.to_vec();
}

/// The line break and tab tokens, read from the running model's vocab (gguf::layout_token_ids):
/// structured jobs never get them, so their JSON comes out on one line.
static LAYOUT: RwLock<Vec<u32>> = RwLock::new(Vec::new());

pub fn set_layout(layout: &[u32]) {
    *LAYOUT.write().unwrap_or_else(|e| e.into_inner()) = layout.to_vec();
}

/// Ban lists already spelled out as llama-server reads them, by `bans_json`'s tag. A model has
/// two (prose and structured jobs); a few more are kept so a request made just before the model
/// was changed still finds its own.
static SPELLED: Mutex<Vec<(String, Arc<str>)>> = Mutex::new(Vec::new());
const SPELLED_MAX: usize = 8;
const BANS_TAG: &str = "@bans:";

/// A request's banned tokens. The list is about 107,000 ids and a megabyte and a half of JSON, the
/// same on every call, and each request is copied several times on its way (the queue, the log,
/// the server's own format). So the request carries a short tag, and llama.rs puts the list, spelled
/// out once, in its place as the request is sent.
fn bans_json(bans: &[u32]) -> Value {
    if bans.is_empty() {
        return json!([]);
    }
    let mut h = std::hash::DefaultHasher::new();
    bans.hash(&mut h);
    let tag = format!("{BANS_TAG}{:016x}:{}", h.finish(), bans.len());
    let mut kept = SPELLED.lock().unwrap_or_else(|e| e.into_inner());
    if !kept.iter().any(|(t, _)| *t == tag) {
        let mut list = String::with_capacity(bans.len() * 16);
        for (i, id) in bans.iter().enumerate() {
            let _ = write!(list, "{}[{id},false]", if i == 0 { "[" } else { "," });
        }
        list.push(']');
        if kept.len() >= SPELLED_MAX {
            kept.remove(0);
        }
        kept.push((tag.clone(), list.into()));
    }
    Value::String(tag)
}

/// The list a tag from `bans_json` stands for, as JSON.
pub fn spelled_bans(tag: &str) -> Option<Arc<str>> {
    SPELLED.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(t, _)| t == tag).map(|(_, l)| l.clone())
}

/// How many tokens a request's bans hold, whichever way they're written (for the session log).
pub fn ban_count(bias: &Value) -> Option<usize> {
    match bias {
        Value::Array(a) => Some(a.len()),
        Value::String(tag) => tag.strip_prefix(BANS_TAG)?.rsplit(':').next()?.parse().ok(),
        _ => None,
    }
}

/// A structured job's bans: `bans`, then every layout token.
fn data_bans(bans: &[u32]) -> Vec<u32> {
    let mut all = bans.to_vec();
    all.extend(LAYOUT.read().unwrap_or_else(|e| e.into_inner()).iter());
    all
}

/// The order the samplers run in, llama.cpp's own.
const SAMPLERS: [&str; 9] = ["penalties", "dry", "top_n_sigma", "top_k", "typ_p", "top_p", "min_p", "xtc", "temperature"];

/// Shared base: caching on, the job pinned to its own slot, stop at the end of the model turn.
/// The stops are Gemma's; a Qwen model gets its own on the way out (format.rs).
/// A model's file can carry sampler settings of its own (general.sampling.*), and llama-server
/// uses them for whatever a request leaves out. So every one it could set is spelled out here or in
/// the profiles below: no model of the player's own changes how WUPI keeps track.
fn base(slot: u32, prompt: &str, n_predict: u32) -> Value {
    json!({
        "prompt": prompt,
        "id_slot": slot,
        "cache_prompt": true,
        "n_predict": n_predict,
        "stop": ["<turn|>", "<|turn>"],
        "repeat_penalty": 1.0,
        "presence_penalty": 0.0,
        "frequency_penalty": 0.0,
        "repeat_last_n": 64,
        "xtc_probability": 0.0,
        "mirostat": 0,
        "samplers": SAMPLERS,
    })
}

/// How far back DRY looks for repeated runs, in tokens: about the last three replies.
pub const DRY_WINDOW: u32 = 2048;

/// Auxiliary prose keeps its original sampling. The narrator applies the
/// player's own settings below. Neither profile is used for tracking.
pub fn prose(slot: u32, prompt: &str, n_predict: u32, temperature: f32, bans: &[u32]) -> Value {
    let family = super::format::family();
    let mut own = super::local::defaults_for(family);
    if family == super::gguf::Family::Gemma {
        own.top_p = 1.0;
        own.min_p = 0.1;
    }
    let gemma = super::local::defaults_for(super::gguf::Family::Gemma);
    let temperature = temperature as f64 * own.temperature / gemma.temperature;
    let mut b = base(slot, prompt, n_predict);
    let o = b.as_object_mut().unwrap();
    o.insert("seed".into(), json!(seed()));
    o.insert("temperature".into(), json!(temperature));
    o.insert("top_k".into(), json!(own.top_k));
    o.insert("top_p".into(), json!(own.top_p));
    o.insert("min_p".into(), json!(own.min_p));
    o.insert("presence_penalty".into(), json!(own.presence_penalty));
    // Default sequence breakers (\n : " *) stay as they are.
    o.insert("dry_multiplier".into(), json!(0.8));
    o.insert("dry_base".into(), json!(1.75));
    // Only the last few replies, and only runs longer than a name or a long word: over the whole
    // slot, any three tokens seen anywhere before (the card, the Codex, a name) get pushed off
    // course mid-word, which spells "suffocating" as "suffocous".
    o.insert("dry_allowed_length".into(), json!(4));
    o.insert("dry_penalty_last_n".into(), json!(DRY_WINDOW));
    o.insert("logit_bias".into(), bans_json(bans));
    b
}

/// The narrator uses Settings > Local, including its own probability cutoffs.
pub fn narrator(slot: u32, prompt: &str, n_predict: u32, temperature: f32, bans: &[u32], tuned: &super::local::LocalConfig) -> Value {
    let mut b = prose(slot, prompt, n_predict, temperature, bans);
    // Settings' temperature is already the model's own (local::reset_for): not scaled again.
    b["temperature"] = json!(temperature);
    b["presence_penalty"] = json!(tuned.presence_penalty);
    b["top_k"] = json!(tuned.top_k);
    b["top_p"] = json!(tuned.top_p);
    b["min_p"] = json!(tuned.min_p);
    b["repeat_penalty"] = json!(tuned.repeat_penalty);
    b["dry_multiplier"] = json!(tuned.dry);
    b
}

/// Structured jobs: JSON schema enforced by grammar, no DRY (JSON repeats keys on purpose), and
/// no presence penalty, Qwen's included (it would push the model off every key it has already
/// written). Each job keeps its own low temperature; the trimming is the model's own: Gemma 4's
/// generation config (top_k 64, top_p 0.95), or Qwen 4's for replies without thinking (top_k
/// 20, top_p 0.8). min_p goes on top, so a small model like E4B, tracking while an online
/// storyteller narrates, never picks from the long tail of a warmer job (the Cartographer's 0.6).
pub fn data(slot: u32, prompt: &str, n_predict: u32, temperature: f32, schema: Value) -> Value {
    let mut b = base(slot, prompt, n_predict);
    let o = b.as_object_mut().unwrap();
    o.insert("seed".into(), json!(seed()));
    o.insert("temperature".into(), json!(temperature));
    let qwen = super::format::qwen();
    o.insert("top_k".into(), json!(if qwen { 20 } else { 64 }));
    o.insert("top_p".into(), json!(if qwen { 0.8 } else { 0.95 }));
    o.insert("min_p".into(), json!(0.05));
    o.insert("dry_multiplier".into(), json!(0.0));
    o.insert("json_schema".into(), schema);
    let bans = data_bans(&BANS.read().unwrap_or_else(|e| e.into_inner()));
    if !bans.is_empty() {
        o.insert("logit_bias".into(), bans_json(&bans));
    }
    b
}

/// The interpreter's requests: structured, on its own slot, and with its own adapter when the
/// server has one loaded (engine::INTERPRETER_LORA). Every request to its slot goes through
/// here, the warmup included, so the slot's cache is always made the same way.
pub fn interpreter(prompt: &str, n_predict: u32, temperature: f32, schema: Value) -> Value {
    let mut b = data(super::engine::SLOT_INTERPRETER, prompt, n_predict, temperature, schema);
    with_lora(&mut b);
    b
}

/// Asks for the interpreter's adapter, when it's loaded.
pub fn with_lora(b: &mut Value) {
    if super::engine::INTERPRETER_LORA.load(Ordering::SeqCst) {
        b["lora"] = json!([{ "id": 0, "scale": 1.0 }]);
    }
}

/// Creative structured output (choices, the WUPI assistant): JSON schema plus the prose bans.
/// Its temperature was set for Gemma's 1.0, so it's scaled to the running model's own, as
/// `prose` does: Qwen 4 writes at 0.7 without thinking.
pub fn data_prose(slot: u32, prompt: &str, n_predict: u32, temperature: f32, schema: Value, bans: &[u32]) -> Value {
    let own = super::local::defaults_for(super::format::family());
    let gemma = super::local::defaults_for(super::gguf::Family::Gemma);
    let temperature = (temperature as f64 * own.temperature / gemma.temperature) as f32;
    let mut b = data(slot, prompt, n_predict, temperature, schema);
    b["min_p"] = json!(0.1);
    b["logit_bias"] = bans_json(&data_bans(bans));
    b
}

/// The most a reply may run to, per Response Length setting: room for the paragraphs <style>
/// asks for, cut off past that. Flexible has the most room, since the moment decides.
pub fn reply_tokens(length: &str) -> u32 {
    match length {
        "short" => 260,
        "long" | "flexible" => 900,
        _ => 520,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{engine, gguf::Meta, local};

    #[test]
    fn gemma_narration_and_tracking_have_independent_samplers() {
        let e4b = Meta { arch: "gemma4".into(), per_layer: 256, ..Default::default() };
        let a4b = Meta { arch: "gemma4".into(), experts: 128, ..Default::default() };
        for model in [e4b, a4b] {
            let c = local::defaults_for(model.family());
            let story = narrator(engine::SLOT_NARRATOR, "story", 520, c.temperature as f32, &[], &c);
            for (key, expected) in [
                ("temperature", 1.0), ("top_k", 64.0), ("top_p", 0.95), ("min_p", 0.05),
                ("repeat_penalty", 1.0), ("presence_penalty", 0.0), ("frequency_penalty", 0.0),
                ("dry_multiplier", 0.8), ("dry_base", 1.75), ("dry_allowed_length", 4.0), ("dry_penalty_last_n", 2048.0),
            ] {
                assert_eq!(story[key].as_f64(), Some(expected), "{key}");
            }
            let reroll = narrator(engine::SLOT_NARRATOR, "story", 520, 1.05, &[], &c);
            assert_eq!(reroll["temperature"], json!(1.05_f32));
            assert_eq!(reroll["min_p"], 0.05);
        }
        let schema = json!({"type": "object"});
        let tracker = data(engine::SLOT_TRACKER, "state", 700, 0.1, schema.clone());
        assert_eq!(tracker["json_schema"], schema);
        assert_eq!(tracker["temperature"], json!(0.1_f32));
        assert_eq!(tracker["top_k"], 64);
        assert_eq!(tracker["top_p"], 0.95);
        assert_eq!(tracker["min_p"], 0.05);
        assert_eq!(tracker["dry_multiplier"], 0.0);
        assert_eq!(tracker["presence_penalty"], 0.0);
        // Whatever the player sets reaches the story and nothing else.
        let mine = local::LocalConfig { temperature: 1.7, top_k: 5, top_p: 0.4, min_p: 0.3, repeat_penalty: 1.4, dry: 1.9, presence_penalty: 1.1, banned_words: Vec::new() };
        let story = narrator(engine::SLOT_NARRATOR, "story", 520, 1.7, &[], &mine);
        for (key, expected) in [("top_k", 5.0), ("top_p", 0.4), ("min_p", 0.3), ("repeat_penalty", 1.4), ("dry_multiplier", 1.9), ("presence_penalty", 1.1)] {
            assert_eq!(story[key].as_f64(), Some(expected), "{key}");
        }
        // What a model's file could set by itself is always said, for every kind of job.
        for body in [&story, &tracker, &data_prose(engine::SLOT_DIRECTOR, "choices", 300, 1.0, schema, &[]), &interpreter("turn", 400, 0.1, json!({}))] {
            for key in ["temperature", "top_k", "top_p", "min_p", "repeat_penalty", "repeat_last_n", "xtc_probability", "mirostat", "samplers"] {
                assert!(!body[key].is_null(), "{key}");
            }
            assert_eq!((&body["xtc_probability"], &body["mirostat"]), (&json!(0.0), &json!(0)));
        }
        let other = prose(engine::SLOT_MISC, "description", 300, 0.6, &[]);
        assert_eq!(other["top_p"], 1.0);
        assert_eq!(other["min_p"], 0.1);
    }
}
