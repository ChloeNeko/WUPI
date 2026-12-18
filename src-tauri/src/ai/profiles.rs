//! Sampler profiles, one per job. Same model, different settings: prose jobs get the creative
//! profile with dash bans and DRY, data jobs get near greedy sampling and a JSON schema.

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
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

/// The dash and "<" token bans, once read from the vocab, so structured jobs get them too: no
/// prompt has to ask for them, and neither JSON nor any text field needs those tokens.
static BANS: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();

pub fn set_bans(bans: &[u32]) {
    let _ = BANS.set(bans.to_vec());
}

fn bans_json(bans: &[u32]) -> Value {
    Value::Array(bans.iter().map(|&id| json!([id, false])).collect())
}

/// Shared base: caching on, the job pinned to its own slot, stop at the end of the model turn.
/// The stops are Gemma's; a Qwen model gets its own on the way out (format.rs).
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
    })
}

/// How far back DRY looks for repeated runs, in tokens: about the last three replies.
pub const DRY_WINDOW: u32 = 2048;

/// Narrator and other prose: min_p does the trimming (top_p off), temperature runs last in
/// llama.cpp's chain, DRY catches looping phrases, every dash token is banned.
pub fn prose(slot: u32, prompt: &str, n_predict: u32, temperature: f32, bans: &[u32]) -> Value {
    // Every prose job writes with the running model's own sampler (local::defaults_for). Each
    // job's temperature was set for Gemma's 1.0; Qwen's 0.7 scales them all alike.
    let own = super::local::defaults_for(super::format::family());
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

/// The narrator: prose, on the sampler set in Settings > Local (local.rs). Its defaults are the ones
/// `prose` uses.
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

/// Structured jobs: JSON schema enforced by grammar, no DRY (JSON repeats keys on purpose).
pub fn data(slot: u32, prompt: &str, n_predict: u32, temperature: f32, schema: Value) -> Value {
    let mut b = base(slot, prompt, n_predict);
    let o = b.as_object_mut().unwrap();
    o.insert("seed".into(), json!(seed()));
    o.insert("temperature".into(), json!(temperature));
    o.insert("top_k".into(), json!(64));
    o.insert("top_p".into(), json!(1.0));
    o.insert("min_p".into(), json!(0.05));
    o.insert("dry_multiplier".into(), json!(0.0));
    o.insert("json_schema".into(), schema);
    if let Some(bans) = BANS.get().filter(|b| !b.is_empty()) {
        o.insert("logit_bias".into(), bans_json(bans));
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

/// Creative structured output (choices): JSON schema plus the prose bans.
pub fn data_prose(slot: u32, prompt: &str, n_predict: u32, temperature: f32, schema: Value, bans: &[u32]) -> Value {
    let mut b = data(slot, prompt, n_predict, temperature, schema);
    b["min_p"] = json!(0.1);
    b["logit_bias"] = bans_json(bans);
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
