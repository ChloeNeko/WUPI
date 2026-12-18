//! Thin HTTP client for llama-server: completions (streamed or whole), tokenize, slot save/restore,
//! and embeddings.

use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::engine::Server;

/// How a streamed completion ended.
pub struct StreamEnd {
    pub timings: Option<Value>,
}

/// How long to wait for the first streamed token (a long prompt being processed).
const FIRST: Duration = Duration::from_secs(300);
/// How long a stream may go quiet between tokens before it counts as stuck.
const QUIET: Duration = Duration::from_secs(60);
/// How long a whole (unstreamed) answer may take. The longest, a place's people at 1600
/// tokens beside another background job, is about a minute; a call that hasn't answered in
/// four is stuck, and the caller's retries take over instead of everything behind it waiting.
const WHOLE: Duration = Duration::from_secs(240);
/// Tokenizing, embedding and slot files: quick calls.
const QUICK: Duration = Duration::from_secs(120);

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Servers (by port) known to put the model's BOS token in front of every prompt themselves.
static ADDS_BOS: std::sync::Mutex<Vec<(u16, bool)>> = std::sync::Mutex::new(Vec::new());

/// Whether this llama-server adds the BOS token to a prompt on its own, as it does for Gemma:
/// tokenizing with special tokens gives one more token than without. Asked once per server; a
/// server that can't be asked counts as not adding it, so the prompt keeps its own.
async fn adds_bos(http: &reqwest::Client, s: &Server) -> bool {
    if let Some(b) = ADDS_BOS.lock().ok().and_then(|l| l.iter().find(|(p, _)| *p == s.port).map(|&(_, b)| b)) {
        return b;
    }
    let count = |special: bool| {
        let body = json!({ "content": "a", "add_special": special });
        async move { post(http, s.url("/tokenize"), &body, QUICK).await.ok().and_then(|v| v.get("tokens").and_then(Value::as_array).map(Vec::len)) }
    };
    let (Some(with), Some(without)) = (count(true).await, count(false).await) else { return false };
    let adds = with > without;
    if let Ok(mut l) = ADDS_BOS.lock() {
        l.retain(|(p, _)| *p != s.port);
        l.push((s.port, adds));
    }
    adds
}

/// The request as the local server should get it. Every prompt opens with a literal <bos>
/// (compose::BOS), so it reads the same to the online API's converter and to a server that
/// doesn't add one; a server that adds its own gets the prompt without it, or the model reads
/// two BOS tokens in a row on every call (the session logs' "Added a BOS token to the prompt as
/// specified by the model but the prompt also starts with a BOS token").
async fn for_local(http: &reqwest::Client, s: &Server, body: &Value) -> Value {
    let mut body = body.clone();
    // A Qwen model reads ChatML (format.rs): its prompt has no literal <bos> to take off.
    if super::format::qwen() {
        super::format::local_body(&mut body);
        return body;
    }
    let starts = body.get("prompt").and_then(Value::as_str).is_some_and(|p| p.starts_with(super::compose::BOS));
    if starts && adds_bos(http, s).await {
        let p = body["prompt"].as_str().unwrap_or("")[super::compose::BOS.len()..].to_string();
        body["prompt"] = json!(p);
    }
    body
}

async fn post(http: &reqwest::Client, url: String, body: &Value, limit: Duration) -> Result<Value, String> {
    let r = http.post(url).json(body).timeout(limit).send().await.map_err(err)?;
    let status = r.status();
    let v: Value = r.json().await.map_err(err)?;
    if !status.is_success() {
        let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("request failed");
        return Err(format!("llama-server {status}: {msg}"));
    }
    Ok(v)
}

/// Why narration meant for the online storyteller wasn't written, with Local Backup off.
fn unwritten(e: &str) -> String {
    format!("{} Local Backup is off, so the local model didn't write it instead.", super::api::plain(e))
}

/// Every whole completion goes through here, so each one is in the session log (logs.rs). A
/// job the online API takes (api.rs) goes there first; if that fails, the local model answers,
/// unless Local Backup is off. Narration that doesn't reach the API is told to the player.
async fn completion(http: &reqwest::Client, s: &Server, body: &Value) -> Result<Value, String> {
    let mut api_error = None;
    let wanted = super::api::wanted(body);
    let backup = !wanted || super::api::config().local_backup;
    let routed = super::api::route(body);
    if routed.is_none() && wanted {
        let why = super::api::why_not();
        super::api::notify("turn", &why, backup);
        if !backup {
            return Err(unwritten(&why));
        }
        crate::logs::line(&format!("[api] the local model takes this call ({why})"));
    }
    if let Some(c) = routed {
        let started = std::time::Instant::now();
        let r = super::api::complete(&c, body).await;
        let ms = started.elapsed().as_millis();
        match r {
            Ok(v) => {
                crate::logs::call(body, v["content"].as_str().unwrap_or(""), v.get("timings"), ms, false, None, Some(&c.model));
                return Ok(v);
            }
            Err(e) => {
                crate::logs::call(body, "", None, ms, false, Some(&e), Some(&c.model));
                if wanted {
                    super::api::notify("turn", &e, backup);
                    if !backup {
                        return Err(unwritten(&e));
                    }
                }
                if !s.is_offline() {
                    crate::logs::line("[api] the local model takes this call");
                }
                api_error = Some(e);
            }
        }
    }
    if s.is_offline() {
        // Online Only: the API's own reason is the one worth showing and retrying on.
        return Err(api_error.unwrap_or_else(|| super::engine::OFFLINE.into()));
    }
    let started = std::time::Instant::now();
    let local = for_local(http, s, body).await;
    let r = post(http, s.url("/completion"), &local, WHOLE).await;
    let ms = started.elapsed().as_millis();
    match &r {
        Ok(v) => {
            crate::logs::call(body, v.get("content").and_then(Value::as_str).unwrap_or(""), v.get("timings"), ms, false, None, None);
            note_speed(body, v.get("timings"));
        }
        Err(e) => crate::logs::call(body, "", None, ms, false, Some(e), None),
    }
    r
}

/// How fast the local model wrote an answer, for the queue's busy GPU guard (queue.rs).
fn note_speed(body: &Value, timings: Option<&Value>) {
    let Some(t) = timings else { return };
    let slot = body.get("id_slot").and_then(Value::as_u64).unwrap_or(u64::MAX);
    let tokens = t.get("predicted_n").and_then(Value::as_u64).unwrap_or(0);
    let speed = t.get("predicted_per_second").and_then(Value::as_f64).unwrap_or(0.0);
    super::queue::global().note(slot, tokens, speed);
}

/// One whole completion. Returns the generated text.
pub async fn complete(http: &reqwest::Client, s: &Server, body: Value) -> Result<String, String> {
    let v = completion(http, s, &body).await?;
    Ok(v.get("content").and_then(Value::as_str).unwrap_or("").to_string())
}

/// One whole completion, and whether it stopped because it ran out of tokens rather than
/// finishing. A structured answer cut off that way is never valid JSON, so the caller can ask
/// again with more room instead of repeating the same doomed call.
pub async fn complete_full(http: &reqwest::Client, s: &Server, body: Value) -> Result<(String, bool), String> {
    let v = completion(http, s, &body).await?;
    let text = v.get("content").and_then(Value::as_str).unwrap_or("").to_string();
    let cut = v.get("stop_type").and_then(Value::as_str) == Some("limit") || v.get("stopped_limit").and_then(Value::as_bool) == Some(true);
    Ok((text, cut))
}

/// One whole completion, whether it was cut off, and each token it wrote with the probability
/// the model gave it (before any sampler or the grammar narrowed the choice: how sure the model
/// itself was). The tokens are empty when the answer came without them (the online API, an
/// older llama-server): then nothing is known about how sure it was.
pub async fn complete_scored(http: &reqwest::Client, s: &Server, mut body: Value) -> Result<(String, bool, Vec<(String, f64)>), String> {
    body["n_probs"] = json!(1);
    let v = completion(http, s, &body).await?;
    let text = v.get("content").and_then(Value::as_str).unwrap_or("").to_string();
    let cut = v.get("stop_type").and_then(Value::as_str) == Some("limit") || v.get("stopped_limit").and_then(Value::as_bool) == Some(true);
    Ok((text, cut, token_probs(&v)))
}

/// The written tokens and their probabilities from a completion, in either shape llama-server
/// has used: `{token, logprob}` (current) or `{content, probs: [{tok_str, prob}]}` (older).
pub fn token_probs(v: &Value) -> Vec<(String, f64)> {
    let Some(list) = v.get("completion_probabilities").and_then(Value::as_array) else { return Vec::new() };
    let mut out = Vec::with_capacity(list.len());
    for t in list {
        if let (Some(tok), Some(lp)) = (t.get("token").and_then(Value::as_str), t.get("logprob").and_then(Value::as_f64)) {
            out.push((tok.to_string(), lp.exp()));
        } else if let Some(tok) = t.get("content").and_then(Value::as_str) {
            let p = t
                .get("probs")
                .and_then(Value::as_array)
                .and_then(|ps| ps.iter().find(|p| p.get("tok_str").and_then(Value::as_str) == Some(tok)))
                .and_then(|p| p.get("prob").and_then(Value::as_f64));
            match p {
                Some(p) => out.push((tok.to_string(), p)),
                // The chosen token isn't among those listed: its probability is unknown.
                None => return Vec::new(),
            }
        } else {
            return Vec::new();
        }
    }
    out
}

/// One whole completion with the ids of the tokens it wrote.
pub async fn complete_tokens(http: &reqwest::Client, s: &Server, mut body: Value) -> Result<(String, Vec<u32>), String> {
    body["return_tokens"] = json!(true);
    body["stream"] = json!(false);
    let v = completion(http, s, &body).await?;
    let text = v.get("content").and_then(Value::as_str).unwrap_or("").to_string();
    let ids = v.get("tokens").and_then(Value::as_array).map(|a| a.iter().filter_map(|t| t.as_u64().map(|n| n as u32)).collect()).unwrap_or_default();
    Ok((text, ids))
}

/// Token ids of a piece of text, without special tokens.
pub async fn tokenize(http: &reqwest::Client, s: &Server, text: &str) -> Result<Vec<u32>, String> {
    if s.is_offline() {
        return Err(super::engine::OFFLINE.into());
    }
    let v = post(http, s.url("/tokenize"), &json!({ "content": text, "add_special": false }), QUICK).await?;
    Ok(v.get("tokens").and_then(Value::as_array).map(|a| a.iter().filter_map(|t| t.as_u64().map(|n| n as u32)).collect()).unwrap_or_default())
}

/// Streams a completion, calling `piece` with each chunk of text; `piece` returns false to stop
/// it early. Dropping the request (cancel, or an early stop) makes llama-server stop generating.
/// The whole answer, however it ended, goes in the session log.
pub async fn stream(
    http: &reqwest::Client,
    s: &Server,
    mut body: Value,
    cancel: &mut oneshot::Receiver<()>,
    mut piece: impl FnMut(&str) -> bool,
) -> Result<StreamEnd, String> {
    body["stream"] = json!(true);
    let wanted = super::api::wanted(&body);
    let backup = !wanted || super::api::config().local_backup;
    let routed = super::api::route(&body);
    if routed.is_none() && wanted {
        let why = super::api::why_not();
        super::api::notify("turn", &why, backup);
        if !backup {
            return Err(unwritten(&why));
        }
        crate::logs::line(&format!("[api] the local model takes this call ({why})"));
    }
    // The online API first, when it takes this job. If it fails before writing anything, the
    // local model answers instead; if it fails partway, the local model carries on from the
    // words already shown (the prompt ends inside the model's turn, so they continue it). The
    // opening is held back until it's clear it isn't a refusal (refusal.rs): a reply that is one
    // is dropped unseen and the local model writes the turn.
    if let Some(c) = routed {
        use super::refusal::{Gate, Step};
        let started = std::time::Instant::now();
        // Everything the API wrote, for the log, and what of it reached the player.
        let mut text = String::new();
        let mut shown = String::new();
        let mut gate = Gate::default();
        let mut refused = false;
        let mut stopped = false;
        let r = super::api::stream(&c, &body, cancel, |t| {
            text.push_str(t);
            match gate.push(t) {
                Step::Hold => true,
                Step::Pass(p) => {
                    if p.is_empty() {
                        return true;
                    }
                    shown.push_str(&p);
                    let go = piece(&p);
                    stopped |= !go;
                    go
                }
                Step::Refused => {
                    refused = true;
                    false
                }
            }
        })
        .await;
        let ms = started.elapsed().as_millis();
        // Whatever is still held back once the API is done (or broke off) is shown now, unless
        // it's a refusal. Not after a cancel: the player stopped the reply.
        let ended = match &r {
            Ok(end) => end.timings.is_some(),
            Err(_) => true,
        };
        if ended && !refused && !stopped {
            match gate.finish() {
                Step::Refused => refused = true,
                Step::Pass(p) if !p.is_empty() => {
                    shown.push_str(&p);
                    let _ = piece(&p);
                }
                _ => {}
            }
        }
        let partial = match r {
            Ok(end) if !refused => {
                let note = if end.timings.is_none() { "\n[stopped early or cancelled]" } else { "" };
                crate::logs::call(&body, &format!("{text}{note}"), end.timings.as_ref(), ms, true, None, Some(&c.model));
                return Ok(end);
            }
            Ok(_) => {
                crate::logs::call(&body, &format!("{text}\n[refused in its reply, dropped unseen]"), None, ms, true, None, Some(&c.model));
                if s.is_offline() || !backup {
                    return Err("the online model refused to write this turn".into());
                }
                crate::logs::line("[api] the online model refused this turn in its reply; the local model writes it");
                String::new()
            }
            Err((_, e)) => {
                crate::logs::call(&body, &text, None, ms, true, Some(&e), Some(&c.model));
                // Online Only: there is no local model to carry on, so the API's reason stands.
                if s.is_offline() {
                    return Err(if refused { "the online model refused to write this turn".into() } else { e });
                }
                if wanted && !refused {
                    super::api::notify("turn", &e, backup);
                }
                if !backup {
                    return Err(if refused { "the online model refused to write this turn".into() } else { unwritten(&e) });
                }
                if refused { String::new() } else { shown }
            }
        };
        if !partial.is_empty() {
            crate::logs::line("[api] the local model carries on from where the API stopped");
            let prompt = body["prompt"].as_str().unwrap_or("").to_string();
            body["prompt"] = json!(format!("{prompt}{partial}"));
            let left = body["n_predict"].as_u64().unwrap_or(512).saturating_sub((partial.chars().count() / 4) as u64).max(32);
            body["n_predict"] = json!(left);
        } else if !refused {
            crate::logs::line("[api] the local model takes this call");
        }
    }
    if s.is_offline() {
        return Err(super::engine::OFFLINE.into());
    }
    let started = std::time::Instant::now();
    let mut text = String::new();
    let mut how = "";
    let r = stream_inner(http, s, &body, cancel, |t| {
        text.push_str(t);
        let go = piece(t);
        if !go {
            how = "\n[stopped early]";
        }
        go
    })
    .await;
    let ms = started.elapsed().as_millis();
    match &r {
        Ok(end) => {
            let note = if end.timings.is_none() && how.is_empty() { "\n[cancelled]" } else { how };
            crate::logs::call(&body, &format!("{text}{note}"), end.timings.as_ref(), ms, true, None, None);
            note_speed(&body, end.timings.as_ref());
        }
        Err(e) => crate::logs::call(&body, &text, None, ms, true, Some(e), None),
    }
    r
}

async fn stream_inner(
    http: &reqwest::Client,
    s: &Server,
    body: &Value,
    cancel: &mut oneshot::Receiver<()>,
    mut piece: impl FnMut(&str) -> bool,
) -> Result<StreamEnd, String> {
    let body = for_local(http, s, body).await;
    let send = http.post(s.url("/completion")).json(&body).send();
    let r = tokio::select! {
        r = tokio::time::timeout(FIRST, send) => r.map_err(|_| "the model took too long to start".to_string())?.map_err(err)?,
        _ = &mut *cancel => return Ok(StreamEnd { timings: None }),
    };
    if !r.status().is_success() {
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        return Err(format!("llama-server {status}: {text}"));
    }
    let mut bytes = r.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    let mut timings = None;
    let mut wait = FIRST;
    loop {
        let chunk = tokio::select! {
            c = tokio::time::timeout(wait, bytes.next()) => c.map_err(|_| "the model stopped responding".to_string())?,
            _ = &mut *cancel => return Ok(StreamEnd { timings: None }),
        };
        let Some(chunk) = chunk else { break };
        wait = QUIET;
        buf.extend_from_slice(&chunk.map_err(err)?);
        // Server-sent events: one `data: {json}` per line.
        while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(data) = line.trim().strip_prefix("data:") else { continue };
            let Ok(v) = serde_json::from_str::<Value>(data.trim()) else { continue };
            if let Some(e) = v.get("error") {
                return Err(format!("llama-server: {e}"));
            }
            if let Some(t) = v.get("content").and_then(Value::as_str) && !t.is_empty() && !piece(t) {
                return Ok(StreamEnd { timings: None });
            }
            if v.get("stop").and_then(Value::as_bool) == Some(true) {
                timings = v.get("timings").cloned();
            }
        }
    }
    Ok(StreamEnd { timings })
}

/// Token count of a piece of prompt text, special tokens included.
pub async fn count_tokens(http: &reqwest::Client, s: &Server, text: &str) -> Result<usize, String> {
    if s.is_offline() {
        return Err(super::engine::OFFLINE.into());
    }
    let text = super::format::local_text(text);
    let v = post(http, s.url("/tokenize"), &json!({ "content": text, "add_special": false, "parse_special": true }), QUICK).await?;
    Ok(v.get("tokens").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0))
}

/// Saves or restores a slot's KV cache to `--slot-save-path/<file>`.
pub async fn slot_file(http: &reqwest::Client, s: &Server, slot: u32, action: &str, file: &str) -> Result<(), String> {
    if s.is_offline() {
        return Err(super::engine::OFFLINE.into());
    }
    let started = std::time::Instant::now();
    let r = post(http, s.url(&format!("/slots/{slot}?action={action}")), &json!({ "filename": file }), QUICK).await.map(|_| ());
    crate::logs::line(&format!(
        "[cache] {action} {} slot ({file}): {} in {} ms",
        crate::logs::job(Some(slot as u64)),
        if r.is_ok() { "done" } else { "failed" },
        started.elapsed().as_millis()
    ));
    r
}

/// Embeds a batch of already prefixed texts. Vectors come back L2 normalized.
pub async fn embed(http: &reqwest::Client, s: &Server, input: &[String]) -> Result<Vec<Vec<f32>>, String> {
    if s.is_offline() {
        return Err(super::engine::OFFLINE.into());
    }
    let started = std::time::Instant::now();
    let r = post(http, s.url("/v1/embeddings"), &json!({ "input": input }), QUICK).await;
    let chars: usize = input.iter().map(String::len).sum();
    crate::logs::line(&format!(
        "[embed] {} text(s), {chars} characters: {} in {} ms",
        input.len(),
        if r.is_ok() { "done" } else { "failed" },
        started.elapsed().as_millis()
    ));
    let v = r?;
    let data = v.get("data").and_then(Value::as_array).ok_or("no embeddings returned")?;
    let mut out = vec![Vec::new(); input.len()];
    for d in data {
        let i = d.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        let e: Vec<f32> = d
            .get("embedding")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|x| x.as_f64().unwrap_or(f64::NAN) as f32).collect())
            .unwrap_or_default();
        if i < out.len() {
            out[i] = e;
        }
    }
    Ok(out)
}
