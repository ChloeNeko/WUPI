//! Just enough of a GGUF reader to pull the token list out of a model file, so we can find
//! every token that contains a dash and hard ban it. Gemma has a 262K vocab with lots of
//! merged tokens like " —" or ".—", so banning the lone "—" token is not enough.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

/// Characters the narrator must never write.
const BANNED_CHARS: [char; 6] = ['\u{2014}', '\u{2013}', '\u{2012}', '\u{2015}', '\u{2E3A}', '\u{2E3B}'];

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn u32le(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn u64le(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn string(r: &mut impl Read) -> io::Result<String> {
    let n = u64le(r)? as usize;
    if n > 64 * 1024 * 1024 {
        return Err(bad("gguf string too long"));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn skip(r: &mut BufReader<File>, n: u64) -> io::Result<()> {
    r.seek_relative(n as i64)
}

/// Fixed size in bytes of a scalar GGUF value type, or None for strings and arrays.
fn scalar_size(ty: u32) -> Option<u64> {
    match ty {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

fn skip_value(r: &mut BufReader<File>, ty: u32) -> io::Result<()> {
    if let Some(n) = scalar_size(ty) {
        return skip(r, n);
    }
    match ty {
        8 => {
            let n = u64le(r)?;
            skip(r, n)
        }
        9 => {
            let et = u32le(r)?;
            let count = u64le(r)?;
            if let Some(n) = scalar_size(et) {
                return skip(r, n * count);
            }
            for _ in 0..count {
                skip_value(r, et)?;
            }
            Ok(())
        }
        _ => Err(bad("unknown gguf value type")),
    }
}

/// Reads `tokenizer.ggml.tokens` from a GGUF file.
pub fn read_tokens(path: &Path) -> io::Result<Vec<String>> {
    let mut r = BufReader::with_capacity(1 << 20, File::open(path)?);
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(bad("not a gguf file"));
    }
    let version = u32le(&mut r)?;
    if version < 2 {
        return Err(bad("gguf version too old"));
    }
    let _tensors = u64le(&mut r)?;
    let kv_count = u64le(&mut r)?;
    for _ in 0..kv_count {
        let key = string(&mut r)?;
        let ty = u32le(&mut r)?;
        if key == "tokenizer.ggml.tokens" {
            if ty != 9 || u32le(&mut r)? != 8 {
                return Err(bad("tokenizer.ggml.tokens is not a string array"));
            }
            let count = u64le(&mut r)? as usize;
            let mut tokens = Vec::with_capacity(count);
            for _ in 0..count {
                tokens.push(string(&mut r)?);
            }
            return Ok(tokens);
        }
        skip_value(&mut r, ty)?;
    }
    Err(bad("tokenizer.ggml.tokens not found"))
}

/// The model's own name (`general.name`), for Settings. It sits near the top of the file, long
/// before the vocab, so this reads a few hundred bytes.
pub fn read_name(path: &Path) -> io::Result<String> {
    let mut r = BufReader::with_capacity(1 << 16, File::open(path)?);
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(bad("not a gguf file"));
    }
    if u32le(&mut r)? < 2 {
        return Err(bad("gguf version too old"));
    }
    let _tensors = u64le(&mut r)?;
    let kv_count = u64le(&mut r)?;
    for _ in 0..kv_count.min(64) {
        let key = string(&mut r)?;
        let ty = u32le(&mut r)?;
        if key == "general.name" && ty == 8 {
            return string(&mut r);
        }
        // The vocab is hundreds of thousands of strings; the name is never past it.
        if key.starts_with("tokenizer.") {
            break;
        }
        skip_value(&mut r, ty)?;
    }
    Err(bad("general.name not found"))
}

/// Which prompt format a model reads. WUPI writes every prompt in Gemma 4's (compose.rs); a Qwen
/// model gets it turned into ChatML on the way to the server (format.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Gemma,
    Qwen,
}

/// What WUPI needs to know about a model before running it: its architecture (which prompt
/// format it reads) and how many experts it has (a mixture of experts gets llama.cpp's MoE cache).
#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub arch: String,
    pub experts: u64,
}

impl Meta {
    pub fn family(&self) -> Family {
        if self.arch.to_lowercase().starts_with("qwen") { Family::Qwen } else { Family::Gemma }
    }

    pub fn moe(&self) -> bool {
        self.experts > 1
    }
}

/// An unsigned or signed integer value, of any width.
fn read_int(r: &mut impl Read, ty: u32) -> io::Result<Option<u64>> {
    Ok(match ty {
        0 | 1 => {
            let mut b = [0u8; 1];
            r.read_exact(&mut b)?;
            Some(b[0] as u64)
        }
        2 | 3 => {
            let mut b = [0u8; 2];
            r.read_exact(&mut b)?;
            Some(u16::from_le_bytes(b) as u64)
        }
        4 | 5 => Some(u32le(r)? as u64),
        10 | 11 => Some(u64le(r)?),
        _ => None,
    })
}

/// The architecture and expert count. Both sit among the first keys, long before the vocab, so
/// this reads a few kilobytes even of a split model's first file.
pub fn read_meta(path: &Path) -> io::Result<Meta> {
    let mut r = BufReader::with_capacity(1 << 16, File::open(path)?);
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(bad("not a gguf file"));
    }
    if u32le(&mut r)? < 2 {
        return Err(bad("gguf version too old"));
    }
    let _tensors = u64le(&mut r)?;
    let kv_count = u64le(&mut r)?;
    let mut meta = Meta::default();
    for _ in 0..kv_count.min(512) {
        let key = string(&mut r)?;
        let ty = u32le(&mut r)?;
        if key.starts_with("tokenizer.") {
            break;
        }
        if key == "general.architecture" && ty == 8 {
            meta.arch = string(&mut r)?;
            continue;
        }
        if key.ends_with(".expert_count") && scalar_size(ty).is_some() && let Some(n) = read_int(&mut r, ty)? {
            meta.experts = n;
            continue;
        }
        skip_value(&mut r, ty)?;
    }
    if meta.arch.is_empty() {
        return Err(bad("general.architecture not found"));
    }
    Ok(meta)
}

/// Ids of every token prose must never contain: a banned dash or a double hyphen, and any "<",
/// so the narrator can't write tags (it sometimes imitates the <gm> notes it reads). Whole
/// special tokens like <turn|> and <eos> are left alone: the model needs them to end its turn.
pub fn banned_token_ids(tokens: &[String]) -> Vec<u32> {
    let special = |t: &str| t.len() > 2 && t.starts_with('<') && t.ends_with('>') && !t.contains(char::is_whitespace);
    tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| t.contains(&BANNED_CHARS[..]) || t.contains("--") || (t.contains('<') && !special(t)))
        .map(|(i, _)| i as u32)
        .collect()
}

#[cfg(test)]
mod meta_tests {
    use super::*;

    /// A dev checkout's own model, when there is one (models/model.gguf beside src-tauri).
    #[test]
    fn a_real_model_says_what_it_is() {
        let p = Path::new("../models/model.gguf");
        if !p.is_file() {
            return;
        }
        let m = read_meta(p).expect("the model's keys");
        eprintln!("{m:?} family {:?} moe {}", m.family(), m.moe());
        assert!(!m.arch.is_empty());
    }
}
