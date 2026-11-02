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

/// How long to wait for a whole answer, or for the first token (a long prompt being processed).
const FIRST: Duration = Duration::from_secs(600);
/// How long a stream may go quiet between tokens before it counts as stuck.
const QUIET: Duration = Duration::from_secs(120);

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

async fn post(http: &reqwest::Client, url: String, body: &Value) -> Result<Value, String> {
    let r = http.post(url).json(body).timeout(FIRST).send().await.map_err(err)?;
    let status = r.status();
    let v: Value = r.json().await.map_err(err)?;
    if !status.is_success() {
        let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("request failed");
        return Err(format!("llama-server {status}: {msg}"));
    }
    Ok(v)
}

/// One whole completion. Returns the generated text.
pub async fn complete(http: &reqwest::Client, s: &Server, body: Value) -> Result<String, String> {
    let v = post(http, s.url("/completion"), &body).await?;
    Ok(v.get("content").and_then(Value::as_str).unwrap_or("").to_string())
}

/// Streams a completion, calling `piece` with each chunk of text. Dropping the request (cancel) makes
/// llama-server stop generating.
pub async fn stream(
    http: &reqwest::Client,
    s: &Server,
    mut body: Value,
    cancel: &mut oneshot::Receiver<()>,
    mut piece: impl FnMut(&str),
) -> Result<StreamEnd, String> {
    body["stream"] = json!(true);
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
            if let Some(t) = v.get("content").and_then(Value::as_str) {
                if !t.is_empty() {
                    piece(t);
                }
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
    let v = post(http, s.url("/tokenize"), &json!({ "content": text, "add_special": false, "parse_special": true })).await?;
    Ok(v.get("tokens").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0))
}

/// Saves or restores a slot's KV cache to `--slot-save-path/<file>`.
pub async fn slot_file(http: &reqwest::Client, s: &Server, slot: u32, action: &str, file: &str) -> Result<(), String> {
    post(http, s.url(&format!("/slots/{slot}?action={action}")), &json!({ "filename": file })).await.map(|_| ())
}

/// Embeds a batch of already prefixed texts. Vectors come back L2 normalized.
pub async fn embed(http: &reqwest::Client, s: &Server, input: &[String]) -> Result<Vec<Vec<f32>>, String> {
    let v = post(http, s.url("/v1/embeddings"), &json!({ "input": input })).await?;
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
