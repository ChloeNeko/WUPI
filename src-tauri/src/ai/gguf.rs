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
    /// The size of its per-layer embeddings: only Gemma's small models (E2B, E4B) have them.
    pub per_layer: u64,
}

impl Meta {
    pub fn family(&self) -> Family {
        if self.arch.to_lowercase().starts_with("qwen") { Family::Qwen } else { Family::Gemma }
    }

    /// Whether a reply with thinking off opens on an empty thought block. Google adds one for the
    /// 26B and 31B Gemma 4 models only. An E4B reads it as a thought still going: it drafted the
    /// reply, closed the thought and only then wrote it, in 26 of 41 replies (friend's log, Dec 2026).
    pub fn empty_thought(&self) -> bool {
        self.per_layer == 0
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
        if key.ends_with(".embedding_length_per_layer_input") && scalar_size(ty).is_some() && let Some(n) = read_int(&mut r, ty)? {
            meta.per_layer = n;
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
/// A byte-level vocab (Qwen's, GPT-2 style) writes every token as its bytes, one character per
/// byte, so an em dash is "âĢĶ" in it: the dash check never matched one, and Qwen 4 kept all 62
/// of its dash tokens (checked on its GGUF, Dec 2026). Those tokens are read back to their text
/// first. A token holding only part of a dash's bytes stays: the same bytes start other
/// characters too (’ and …), and the dash filter cleans whatever slips through that way.
pub fn banned_token_ids(tokens: &[String]) -> Vec<u32> {
    let special = |t: &str| t.len() > 2 && t.starts_with('<') && t.ends_with('>') && !t.contains(char::is_whitespace);
    let bytes = byte_level(tokens).then(byte_decoder);
    tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            let text = bytes.as_ref().and_then(|d| decode_bytes(t, d)).map(std::borrow::Cow::Owned).unwrap_or(std::borrow::Cow::Borrowed(t.as_str()));
            // A SentencePiece byte token reads as special, but <0x3C> writes a "<" all the same.
            text.contains(&BANNED_CHARS[..]) || text.contains("--") || (t.contains('<') && !special(t)) || (bytes.is_none() && t.as_str() == "<0x3C>") || foreign_token(t, bytes.as_ref())
        })
        .map(|(i, _)| i as u32)
        .collect()
}

/// UTF-8 lead bytes of the scripts sanitize::foreign keeps out (Greek, Cyrillic to N'Ko, the Indic
/// scripts, CJK and Hangul, private use and fullwidth forms), for a token that's only part of a
/// character: a byte-level vocab spells a rare character out byte by byte, and a SentencePiece
/// one falls back to <0xHH> tokens. Not 0xE1 or 0xE2: those also start Vietnamese letters and
/// the punctuation English uses (curly quotes, the ellipsis).
fn foreign_lead(b: u8) -> bool {
    matches!(b, 0xCE..=0xDF | 0xE0 | 0xE3..=0xEF)
}

/// A token's bytes: through the byte map for a byte-level vocab, the byte itself for a
/// SentencePiece <0xHH> fallback, else the text as written. None for a special token.
fn token_bytes(t: &str, bytes: Option<&std::collections::HashMap<char, u8>>) -> Option<Vec<u8>> {
    if let Some(map) = bytes {
        return t.chars().map(|c| map.get(&c).copied()).collect();
    }
    if t.len() == 6 && t.starts_with("<0x") && t.ends_with('>') {
        return u8::from_str_radix(&t[3..5], 16).ok().map(|b| vec![b]);
    }
    Some(t.as_bytes().to_vec())
}

/// Whether a token writes, or starts writing, a character of another script (sanitize::foreign).
fn foreign_token(t: &str, bytes: Option<&std::collections::HashMap<char, u8>>) -> bool {
    let Some(b) = token_bytes(t, bytes) else { return false };
    match std::str::from_utf8(&b) {
        Ok(s) => s.chars().any(super::sanitize::foreign),
        Err(_) => b.iter().any(|&x| foreign_lead(x)) || String::from_utf8_lossy(&b).chars().any(|c| c != '\u{FFFD}' && super::sanitize::foreign(c)),
    }
}

/// Whether a vocab is byte-level: most of its words start with Ġ, its space.
fn byte_level(tokens: &[String]) -> bool {
    tokens.iter().filter(|t| t.starts_with('\u{0120}')).take(1000).count() == 1000
}

/// GPT-2's map from the characters a byte-level vocab writes back to the bytes they stand for.
fn byte_decoder() -> std::collections::HashMap<char, u8> {
    let printable = |b: u32| (0x21..=0x7E).contains(&b) || (0xA1..=0xAC).contains(&b) || (0xAE..=0xFF).contains(&b);
    let mut map = std::collections::HashMap::with_capacity(256);
    let mut next = 0u32;
    for b in 0u32..256 {
        let c = if printable(b) {
            b
        } else {
            next += 1;
            255 + next
        };
        map.insert(char::from_u32(c).expect("a valid character"), b as u8);
    }
    map
}

/// A byte-level token as the text it writes, or None when it isn't one (a special token).
fn decode_bytes(token: &str, map: &std::collections::HashMap<char, u8>) -> Option<String> {
    let bytes: Option<Vec<u8>> = token.chars().map(|c| map.get(&c).copied()).collect();
    Some(String::from_utf8_lossy(&bytes?).into_owned())
}

/// Ids of every token that holds a line break or a tab. Structured jobs write JSON under a
/// grammar that keeps both out of every string, so the only place they fit is the layout
/// between keys: the model wrote its answers indented, one key per line, despite "compact
/// single-line JSON", and the padding alone (a newline and its indent before every key) ran
/// the Performer and the Cartographer's opening out of room again and again (friend's logs,
/// Dec 2026). Without these tokens the same answer is written on one line.
/// A byte-level vocab (Qwen's) spells those bytes as Ċ, č and ĉ; SentencePiece (Gemma's) as
/// the characters themselves, and as its byte tokens (<0x0A>, <0x0D>, <0x09>), which read as
/// special tokens and so aren't among the "<" bans.
pub fn layout_token_ids(tokens: &[String]) -> Vec<u32> {
    let byte = byte_level(tokens);
    let breaks: &[char] = if byte { &['\u{010A}', '\u{010D}', '\u{0109}'] } else { &['\n', '\r', '\t'] };
    tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| t.contains(breaks) || (!byte && matches!(t.as_str(), "<0x0A>" | "<0x0D>" | "<0x09>")))
        .map(|(i, _)| i as u32)
        .collect()
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn a_small_gemma_is_told_from_a_large_one_by_its_file() {
        let key = |out: &mut Vec<u8>, k: &str, ty: u32, value: &[u8]| {
            out.extend((k.len() as u64).to_le_bytes());
            out.extend(k.as_bytes());
            out.extend(ty.to_le_bytes());
            out.extend(value);
        };
        for (size, empty) in [(Some(256u32), false), (Some(0), true), (None, true)] {
            let mut f: Vec<u8> = b"GGUF".to_vec();
            f.extend(3u32.to_le_bytes());
            f.extend(0u64.to_le_bytes());
            f.extend((1 + u64::from(size.is_some())).to_le_bytes());
            let arch: Vec<u8> = 6u64.to_le_bytes().into_iter().chain(*b"gemma4").collect();
            key(&mut f, "general.architecture", 8, &arch);
            if let Some(n) = size {
                key(&mut f, "gemma4.embedding_length_per_layer_input", 4, &n.to_le_bytes());
            }
            let path = std::env::temp_dir().join(format!("wupi-meta-{}-{size:?}.gguf", std::process::id()));
            std::fs::write(&path, &f).unwrap();
            let meta = read_meta(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            assert_eq!((meta.arch.as_str(), meta.empty_thought()), ("gemma4", empty), "{size:?}");
        }
    }

    #[test]
    fn line_breaks_and_tabs_are_found_in_either_kind_of_vocab() {
        let gemma: Vec<String> = ["{", "\n", "\n  ", ",\n", "\"", "word", " the", "\t", "<0x0A>"].iter().map(|s| s.to_string()).collect();
        assert_eq!(layout_token_ids(&gemma), vec![1, 2, 3, 7, 8]);
        // A byte-level vocab: Ġ is a space, Ċ a newline. Its own letters are left alone.
        let mut qwen: Vec<String> = (0..1000).map(|i| format!("\u{0120}w{i}")).collect();
        qwen.extend(["\u{010A}", "\u{0120}\u{0120}\u{010A}", "}\u{010A}", "\u{0109}", "plain", "\n"].iter().map(|s| s.to_string()));
        assert_eq!(layout_token_ids(&qwen), vec![1000, 1001, 1002, 1003]);
    }

    #[test]
    fn a_byte_level_vocab_has_its_dashes_banned_too() {
        let d = byte_decoder();
        assert_eq!(d.len(), 256);
        assert_eq!(decode_bytes("\u{0120}the", &d).as_deref(), Some(" the"));
        assert_eq!(decode_bytes("\u{010A}", &d).as_deref(), Some("\n"));
        // Qwen 4's own spellings: " –", " —", "—the"; and "’", "…" share the dash's first bytes.
        let mut qwen: Vec<String> = (0..1000).map(|i| format!("\u{0120}w{i}")).collect();
        qwen.extend(["\u{0120}âĢĵ", "\u{0120}âĢĶ", "âĢĶthe", "âĢĻ", "âĢ¦", "âĢ", "<|im_end|>", "<", "--"].iter().map(|s| s.to_string()));
        assert_eq!(banned_token_ids(&qwen), vec![1000, 1001, 1002, 1007, 1008]);
        // A SentencePiece vocab is read as it is.
        let gemma: Vec<String> = ["\u{2581}\u{2014}", "word", "<turn|>", "a<b", "<0x3C>", "<0x41>"].iter().map(|s| s.to_string()).collect();
        assert_eq!(banned_token_ids(&gemma), vec![0, 3, 4], "its byte token for \"<\" too, and no other");
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_of_other_scripts_are_banned_and_english_ones_kept() {
        // SentencePiece (Gemma): whole pieces and <0xHH> byte fallbacks.
        let sp = |t: &str| foreign_token(t, None);
        assert!(sp("\u{2581}\u{4E2D}\u{6587}") && sp("\u{3068}") && sp("\u{2581}\u{041F}\u{0440}\u{0438}") && sp("\u{FF0C}"));
        assert!(sp("<0xE4>") && sp("<0xD0>") && sp("<0xEF>"), "the first byte of a CJK, Cyrillic or fullwidth character");
        assert!(!sp("\u{2581}caf\u{00E9}") && !sp("\u{2581}Zo\u{00EB}") && !sp("\u{201C}") && !sp("\u{2026}") && !sp("\u{2581}the"));
        assert!(!sp("<0xC3>") && !sp("<0xE2>") && !sp("<0xA9>") && !sp("<0xF0>"), "accents, curly quotes, emoji and every continuation byte stay");
        // Byte-level (Qwen): each character stands for a byte.
        let map = byte_decoder();
        let enc = |bytes: &[u8]| -> String {
            let back: std::collections::HashMap<u8, char> = map.iter().map(|(c, b)| (*b, *c)).collect();
            bytes.iter().map(|b| back[b]).collect()
        };
        let bl = |bytes: &[u8]| foreign_token(&enc(bytes), Some(&map));
        assert!(bl("\u{5203}".as_bytes()) && bl(&[0xE5, 0x88]) && bl(&[0xE5]), "a CJK character, whole or begun");
        assert!(bl(" \u{4F60}\u{597D}".as_bytes()));
        assert!(!bl(" caf\u{00E9}".as_bytes()) && !bl(&[0xC3]) && !bl(&[0xA9]) && !bl(" Hello".as_bytes()) && !bl("\u{201D}".as_bytes()));
    }

    /// How many of a real model's tokens the bans take, and a sample of them, so a change can be
    /// checked against the vocabs WUPI runs. WUPI_VOCABS=path;path cargo test --lib real_vocab -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_vocab_bans() {
        for path in std::env::var("WUPI_VOCABS").expect("set WUPI_VOCABS").split(';') {
            let tokens = read_tokens(Path::new(path)).unwrap();
            let t = std::time::Instant::now();
            let all = banned_token_ids(&tokens);
            let bytes = byte_level(&tokens).then(byte_decoder);
            let foreign: Vec<u32> = all.iter().copied().filter(|&i| foreign_token(&tokens[i as usize], bytes.as_ref())).collect();
            let show = |i: u32| bytes.as_ref().and_then(|d| decode_bytes(&tokens[i as usize], d)).unwrap_or_else(|| tokens[i as usize].clone());
            // English words must never be among them.
            for w in ["the", " the", "\u{2581}the", "Hello", " Mira", "caf\u{00E9}"] {
                if let Some(i) = tokens.iter().position(|t| t == w) {
                    assert!(!all.contains(&(i as u32)), "{w} is banned");
                }
            }
            let sample: Vec<String> = foreign.iter().step_by((foreign.len() / 12).max(1)).take(12).map(|&i| show(i)).collect();
            println!("{path}: {} tokens, {} banned ({} for other scripts) in {} ms; e.g. {sample:?}", tokens.len(), all.len(), foreign.len(), t.elapsed().as_millis());
        }
    }
}
