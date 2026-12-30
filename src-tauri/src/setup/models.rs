//! Downloads live directly in Models. The installed model has the short local
//! name(s). Keep its source filename in setup.json so switching can restore
//! the other download without guessing its identity from GGUF metadata.
use super::{Setup, is_whole, parts_of, split_name};
use crate::folder::same;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const LOW: &str = "Gemma-4-E4B-Uncensored-HauhauCS-Aggressive-Q6_K_P.gguf";
pub(super) const HIGH: &str = "gemma-4-26B-A4B-it-heretic-ara-v2-Q4_K_M.gguf";
pub(super) const MEMORY: &str = "memory.gguf";
pub(super) const OLD_MEMORY: &str = "embeddinggemma-2-Q8_0.gguf";
/// High up to 0.5.5. It stays on the PC of anyone who has it, as a model of their own.
const QWEN: &str = "Qwen4-35B-A3B-Uncensored-Heretic-v3-UD-Q4_K_XL-00001-of-00002.gguf";
/// The presets' exact sizes, which tell a local.gguf apart when setup.json no longer does.
const SIZES: [(&str, u64); 2] = [(LOW, 6_249_794_528), (HIGH, 17_724_664_928)];

fn local_names(source: &str) -> Vec<String> {
    match split_name(source) {
        Some((_, n)) => (1..=n).map(|i| format!("local-{i}-of-{n}.gguf")).collect(),
        None => vec!["local.gguf".into()],
    }
}

pub(super) fn valid_source(name: &str) -> bool {
    Path::new(name).file_name().is_some_and(|n| n == name)
        && !name.contains(['/', '\\', ':'])
        && name.to_ascii_lowercase().ends_with(".gguf")
        && ![MEMORY, OLD_MEMORY, "model.gguf", "embed.gguf"].iter().any(|reserved| name.eq_ignore_ascii_case(reserved))
        && !name.eq_ignore_ascii_case("local.gguf")
        && !split_name(name).is_some_and(|(stem, _)| stem.eq_ignore_ascii_case("local"))
}

/// Reserve the installed and memory names even for a custom URL ending in local.gguf.
pub(super) fn archive_name(name: &str) -> String {
    if valid_source(name) { name.to_string() } else { format!("linked-{name}") }
}

/// What an installed model nobody wrote down is: a preset by its size, else one of the player's own.
pub(super) fn recognize(name: &str, size: u64) -> String {
    SIZES.iter().find(|(_, n)| *n == size).map_or_else(|| archive_name(name), |(source, _)| source.to_string())
}

/// The installed model by its local name(s), whole.
fn installed_file(models: &Path) -> Option<PathBuf> {
    std::iter::once("local.gguf".to_string()).chain((1..=99).map(|n| format!("local-1-of-{n}.gguf"))).map(|n| models.join(n)).find(|p| is_whole(p))
}

fn size(p: &Path) -> u64 {
    fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn preset(source: &str) -> &'static str {
    if source.eq_ignore_ascii_case(LOW) {
        "low"
    } else if source.eq_ignore_ascii_case(HIGH) {
        "high"
    } else {
        "custom"
    }
}

impl Setup {
    fn installed(&self) -> Option<&str> {
        self.local_source.as_deref().filter(|s| valid_source(s))
    }

    pub(super) fn model_path(&self, models: &Path, source: &str) -> PathBuf {
        if self.installed().is_some_and(|s| s.eq_ignore_ascii_case(source)) {
            models.join(&local_names(source)[0])
        } else {
            models.join(source)
        }
    }

    pub(super) fn pick_of(&self, models: &Path, p: &Path) -> &'static str {
        if let Some(source) = self.installed() && same(p, &self.model_path(models, source)) {
            return preset(source);
        }
        preset(&p.file_name().unwrap_or_default().to_string_lossy())
    }

    pub(super) fn own_preset(&self, models: &Path, p: &Path) -> bool {
        [LOW, HIGH].iter().any(|source| same(p, &self.model_path(models, source)))
    }

    /// Transfer the local name to a completed download. A failed rename or save
    /// unwinds the entire swap, even if the two models have different part counts.
    pub(super) fn activate<T>(&mut self, models: &Path, source: &str, save: impl FnOnce(&Setup, bool) -> Result<T, String>) -> Result<T, String> {
        let current = self.model_path(models, source);
        let already_installed = current != models.join(source) && is_whole(&current);
        if !valid_source(source) || !(already_installed || is_whole(&models.join(source))) {
            return Err("that model isn't complete on this PC".into());
        }
        let mut next = self.clone();
        let mut moves = Vec::new();
        let local = models.join(&local_names(source)[0]);
        if !already_installed {
            if let Some(old) = self.installed().filter(|old| !old.eq_ignore_ascii_case(source)) {
                for (short, original) in local_names(old).iter().zip(parts_of(old)) {
                    let from = models.join(short);
                    if next.custom.as_ref().is_some_and(|p| same(p, &from)) {
                        next.custom = Some(models.join(&original));
                    }
                    if from.is_file() {
                        moves.push((from, models.join(original)));
                    }
                }
            }
            for (original, short) in parts_of(source).iter().zip(local_names(source)) {
                moves.push((models.join(original), models.join(short)));
            }
        }
        let changed = !moves.is_empty() || self.narrator.as_ref() != Some(&local);
        next.local_source = Some(source.into());
        next.narrator = Some(local.clone());
        if preset(source) == "custom" {
            next.custom = Some(local);
        }
        let result = relocate(&moves, || save(&next, changed))?;
        *self = next;
        Ok(result)
    }
}

fn relocate<T>(moves: &[(PathBuf, PathBuf)], finish: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    fn move_one(from: &Path, to: &Path) -> Result<(), String> {
        if to.symlink_metadata().is_ok() {
            return Err(format!("{} is already in use", to.display()));
        }
        fs::rename(from, to).map_err(|e| format!("couldn't move {} to {}: {e}", from.display(), to.display()))
    }
    let mut done = 0;
    let result = moves.iter().try_for_each(|(from, to)| {
        move_one(from, to)?;
        done += 1;
        Ok(())
    }).and_then(|_| finish());
    if result.is_err() {
        for (from, to) in moves[..done].iter().rev() {
            if let Err(e) = move_one(to, from) {
                crate::logs::line(&format!("[setup] couldn't undo a model move: {e}"));
            }
        }
    }
    result
}

/// Move each legacy group as a unit, including any resumable partial files.
/// Only exact model paths below Models are touched, never an external file picked by hand.
/// `can_link` says whether a model in several files can run under the short names (SplitLinks).
pub(super) fn migrate(models: &Path, setup: &mut Setup, save: impl Fn(&Setup) -> Result<(), String>, can_link: impl Fn(&Path) -> bool) -> Vec<String> {
    let mut notes = Vec::new();
    let custom = models.join("Custom");
    let mut groups = vec![
        (models.join(OLD_MEMORY), MEMORY.to_string()),
        (models.join("Low").join("model.gguf"), LOW.to_string()),
        (models.join("High").join("model.gguf"), HIGH.to_string()),
        (models.join("High").join("model-00001-of-00002.gguf"), QWEN.to_string()),
    ];
    let directory = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_dir() && !m.is_symlink());
    let entries = directory(&custom).then(|| fs::read_dir(&custom).ok()).flatten();
    for entry in entries.into_iter().flatten().flatten() {
        let file = entry.file_name();
        let Some(name) = file.to_str() else { continue };
        let name = name.strip_suffix(".part").unwrap_or(name);
        if !name.to_ascii_lowercase().ends_with(".gguf") {
            continue;
        }
        let first = parts_of(name).remove(0);
        let source = custom.join(&first);
        if !groups.iter().any(|(p, _)| *p == source) {
            groups.push((source, archive_name(&first)));
        }
    }
    let mut linked = Vec::new();
    for (old, target) in groups {
        if let Some(parent) = old.parent() && parent != models && !directory(parent) {
            continue;
        }
        let mut moves = Vec::new();
        let mut next = setup.clone();
        let old_names = parts_of(&old.file_name().unwrap().to_string_lossy());
        for (src, dest) in old_names.iter().zip(parts_of(&target)) {
            let from = old.with_file_name(src);
            let to = models.join(dest);
            if from.is_file() {
                moves.push((from.clone(), to.clone()));
            }
            if from.with_extension("gguf.part").is_file() {
                moves.push((from.with_extension("gguf.part"), to.with_extension("gguf.part")));
            }
            for p in [&mut next.narrator, &mut next.custom, &mut next.embed].into_iter().flatten() {
                if same(p, &from) && (from.is_file() || to.is_file()) {
                    *p = to.clone();
                }
            }
        }
        let changed = next.narrator != setup.narrator || next.custom != setup.custom || next.embed != setup.embed;
        if moves.is_empty() && !changed {
            continue;
        }
        match relocate(&moves, || if changed { save(&next) } else { Ok(()) }) {
            Ok(()) => {
                *setup = next;
                if old.parent() == Some(custom.as_path()) && is_whole(&models.join(&target)) {
                    linked.push(models.join(&target));
                }
                notes.push(format!("[setup] moved {} into Models", old.display()));
            }
            Err(e) => notes.push(format!("[setup] kept {}: {e}", old.display())),
        }
    }
    // Closed between a swap's moves and its save: the model setup.json calls installed is back under
    // its own name, and the local name is gone or already another model's.
    if let Some(source) = setup.installed() {
        let (local, kept) = (setup.model_path(models, source), models.join(source));
        if is_whole(&kept) && size(&kept) != size(&local) {
            setup.local_source = None;
            let gone = !is_whole(&local);
            if let Some(p) = setup.narrator.as_mut() && gone && same(p, &local) {
                *p = kept.clone();
            }
            if let Some(p) = setup.custom.as_mut() && same(p, &local) {
                *p = kept;
            }
        }
    }
    let unnamed = setup.installed().is_none();
    // An installed model with nothing written down about it (setup.json was lost, or Models came from
    // another PC). Left unknown, it would block its own name for every other model.
    if unnamed && let Some(p) = installed_file(models) {
        let mut next = setup.clone();
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let source = Some(recognize(&name, size(&p))).filter(|s| !models.join(s).exists()).unwrap_or_else(|| archive_name(&name));
        if !next.narrator.as_ref().is_some_and(|n| is_whole(n)) {
            next.narrator = Some(p.clone());
        }
        if preset(&source) == "custom" && !next.custom.as_ref().is_some_and(|c| is_whole(c)) {
            next.custom = Some(p.clone());
        }
        notes.push(format!("[setup] {} is taken for {source}", p.display()));
        next.local_source = Some(source);
        match save(&next) {
            Ok(()) => *setup = next,
            Err(e) => notes.push(format!("[setup] couldn't save that: {e}")),
        }
    }
    // Also cover downloads from before WUPI used subfolders. Leave arbitrary files
    // in Models alone unless they were explicitly selected in setup.json.
    if unnamed {
        let selected = setup.narrator.clone()
            .or_else(|| [HIGH, LOW, QWEN].into_iter().map(|n| models.join(n)).find(|p| is_whole(p)))
            .or_else(|| setup.custom.clone())
            .or_else(|| (linked.len() == 1).then(|| linked.remove(0)));
        if let Some(p) = selected && p.parent().is_some_and(|dir| same(dir, models)) && is_whole(&p)
            && let Some(name) = p.file_name().and_then(|n| n.to_str()) && valid_source(name)
            && (split_name(name).is_none() || can_link(&p))
        {
            match setup.activate(models, name, |next, _| save(next)) {
                Ok(()) => notes.push(format!("[setup] {} now uses the local model name", p.display())),
                Err(e) => notes.push(format!("[setup] kept {}: {e}", p.display())),
            }
        }
    }
    // The High from before, downloaded but not in use: Custom offers it, unless the player has one of
    // their own there.
    let old = models.join(QWEN);
    let mut next = setup.clone();
    next.settle(models);
    if next.custom.is_none() && is_whole(&old) {
        next.custom = Some(old);
        match save(&next) {
            Ok(()) => {
                *setup = next;
                notes.push("[setup] the High from before is kept under Custom".into());
            }
            Err(e) => notes.push(format!("[setup] couldn't save that: {e}")),
        }
    }
    for folder in ["Low", "High", "Custom"] {
        // Never remove unrelated files, or an old download that couldn't be moved.
        let dir = models.join(folder);
        if directory(&dir) {
            let _ = fs::remove_dir(dir);
        }
    }
    notes
}
