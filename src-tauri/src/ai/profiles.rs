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

fn bans_json(bans: &[u32]) -> Value {
    Value::Array(bans.iter().map(|&id| json!([id, false])).collect())
}

/// Shared base: caching on, the job pinned to its own slot, stop at the end of the model turn.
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

/// Narrator and other prose: min_p does the trimming (top_p off), temperature runs last in
/// llama.cpp's chain, DRY catches looping phrases, every dash token is banned.
pub fn prose(slot: u32, prompt: &str, n_predict: u32, temperature: f32, bans: &[u32]) -> Value {
    let mut b = base(slot, prompt, n_predict);
    let o = b.as_object_mut().unwrap();
    o.insert("seed".into(), json!(seed()));
    o.insert("temperature".into(), json!(temperature));
    o.insert("top_k".into(), json!(64));
    o.insert("top_p".into(), json!(1.0));
    o.insert("min_p".into(), json!(0.1));
    // Default sequence breakers (\n : " *) stay as they are.
    o.insert("dry_multiplier".into(), json!(0.8));
    o.insert("dry_base".into(), json!(1.75));
    o.insert("dry_allowed_length".into(), json!(3));
    // The whole slot. (This server build rejects -1.)
    o.insert("dry_penalty_last_n".into(), json!(super::engine::SLOT_CTX));
    o.insert("logit_bias".into(), bans_json(bans));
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
    b
}

/// Creative structured output (choices): JSON schema plus the prose bans.
pub fn data_prose(slot: u32, prompt: &str, n_predict: u32, temperature: f32, schema: Value, bans: &[u32]) -> Value {
    let mut b = data(slot, prompt, n_predict, temperature, schema);
    b["min_p"] = json!(0.1);
    b["logit_bias"] = bans_json(bans);
    b
}

/// Replies per Response Length setting.
pub fn reply_tokens(length: &str) -> u32 {
    match length {
        "short" => 260,
        "long" => 900,
        _ => 520,
    }
}
