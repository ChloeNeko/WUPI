//! The WUPI folder: everything WUPI keeps lives in it, and nowhere else on the PC (no AppData,
//! no Documents). Only an update's installer passes through the system's temp folder.
//!
//! ```text
//! WUPI\
//!   WUPI.exe
//!   Backups\   library backups (Settings > Storage)
//!     Automatic\  the ones WUPI makes on its own (backup/auto.rs)
//!     Damaged\    a story that couldn't be read, once a good copy took its place
//!   Data\      everything WUPI keeps as it runs (store.rs):
//!     Cache\     story caches and the app's browser cache, all safe to lose
//!     Cards\     a file per card
//!     Codex\     a file per Codex
//!     Player\    a file per Player Card
//!     Saves\     a folder per story: its chat, its world and the engine's notes
//!     Restore\   only while a backup is being brought back (backup.rs)
//!     Settings\  preferences.json, setup.json, api.json
//!   Engine\    llama.cpp, a folder per build (cuda, vulkan, cpu)
//!   Logs\      one log per session
//!   Models\    the storyteller and memory models
//! ```
//!
//! The uninstaller sits beside WUPI.exe, hidden (windows/hooks.nsh): Windows runs it from there.
//!
//! The folder is the one WUPI.exe is in. A dev build runs from `<repo>\src-tauri\target\...`, so
//! there it's the repo (C:\WUPI), where these folders are gitignored. `WUPI_ROOT` overrides both.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tauri::{AppHandle, Manager};

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// The WUPI folder.
pub fn root() -> &'static Path {
    ROOT.get_or_init(find)
}

fn find() -> PathBuf {
    if let Ok(r) = std::env::var("WUPI_ROOT") && !r.trim().is_empty() {
        return PathBuf::from(r);
    }
    let exe = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    if let Some(dir) = &exe {
        // A dev build: the repo holding src-tauri.
        if let Some(repo) = dir.ancestors().find(|a| a.join("src-tauri").join("tauri.conf.json").is_file()) {
            return repo.to_path_buf();
        }
    }
    exe.or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| PathBuf::from("."))
}

pub fn data() -> PathBuf {
    root().join("Data")
}
pub fn engine() -> PathBuf {
    root().join("Engine")
}
pub fn models() -> PathBuf {
    root().join("Models")
}
pub fn backups() -> PathBuf {
    root().join("Backups")
}
/// The app's browser profile. Only a cache: the library is kept in Data's own folders.
pub fn webview() -> PathBuf {
    webview_in(&data())
}

/// Writes a file whole or not at all, and on the disk for good before it takes the old one's
/// place: Windows can put the rename down before the words, and a power cut between the two
/// leaves a file of the right size with nothing in it.
pub fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    let written = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// A path as it's written down: inside the WUPI folder, relative to it, so the whole folder can
/// be moved or copied to another PC and still work.
pub fn store(p: &Path) -> PathBuf {
    p.strip_prefix(root()).map(Path::to_path_buf).unwrap_or_else(|_| p.to_path_buf())
}

/// A path as it was written down, made whole again.
pub fn load(p: &Path) -> PathBuf {
    if p.is_relative() { root().join(p) } else { p.to_path_buf() }
}

/* Moving in: an older WUPI kept things in AppData and Documents. They're brought into the folder
   once, the first time this WUPI starts, before anything opens them. */

/// The same place, however it's spelled (Windows paths ignore case).
pub fn same(a: &Path, b: &Path) -> bool {
    // The old path no longer exists after a move. Normalize separators even then.
    let norm = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.components().collect()).to_string_lossy().to_lowercase().trim_end_matches(['\\', '/']).to_string();
    norm(a) == norm(b)
}

/// Whether `a` is `b` or somewhere inside it (Windows paths ignore case).
pub fn within(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let mut s = p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase().replace('/', "\\");
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            s = rest.to_string();
        }
        s.trim_end_matches('\\').to_string() + "\\"
    };
    norm(a).starts_with(&norm(b))
}

/// Copies a folder (or file) whole, for when moving it isn't possible (another drive). Never
/// into itself: that would copy what it just copied, forever.
fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    if within(to, from) {
        return Err(std::io::Error::other("can't copy a folder into itself"));
    }
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)?.flatten() {
            copy_all(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

/// Moves `from` to `to`. Into a folder that's already there, what it holds is moved in one by
/// one, and nothing already there is replaced. Returns how many things moved.
fn bring(from: &Path, to: &Path) -> usize {
    if !from.exists() || same(from, to) || within(to, from) {
        return 0;
    }
    if to.exists() {
        if !(from.is_dir() && to.is_dir()) {
            return 0;
        }
        let moved = fs::read_dir(from).map(|rd| rd.flatten().map(|e| bring(&e.path(), &to.join(e.file_name()))).sum()).unwrap_or(0);
        let _ = fs::remove_dir(from);
        return moved;
    }
    if let Some(parent) = to.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::rename(from, to).is_ok() {
        return 1;
    }
    // Another drive: copy, and only once that worked remove the original.
    if copy_all(from, to).is_ok() {
        let _ = if from.is_dir() { fs::remove_dir_all(from) } else { fs::remove_file(from) };
        return 1;
    }
    0
}

/// Brings an older WUPI's things into the folder. Returns what it did, for the session log
/// (which can only start once its own old folder has moved).
pub fn migrate(app: &AppHandle) -> Vec<String> {
    let mut notes = Vec::new();
    let paths = app.path();
    let roaming = paths.app_data_dir().ok();
    let local = paths.app_local_data_dir().ok();
    let documents = paths.document_dir().ok().map(|d| d.join("WUPI"));
    let data = data();

    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Some(r) = &roaming {
        let ai = r.join("ai");
        moves.push((r.join("setup.json"), data.join("Settings").join("setup.json")));
        moves.push((ai.join("api.json"), data.join("Settings").join("api.json")));
        moves.push((ai.join("kv"), data.join("Cache")));
        moves.push((ai.join("stories"), data.join("Stories")));
        moves.push((ai.join("logs"), root().join("Logs")));
        moves.push((r.join("saves"), data.join("Saves")));
        // What's left of the old data folder (cached token bans) is caches too.
        moves.push((ai.clone(), data.join("Cache")));
    }
    if let Some(l) = &local {
        moves.push((l.join("EBWebView"), webview().join("EBWebView")));
        moves.push((l.join("engine"), engine()));
        moves.push((l.join("models"), models()));
        moves.push((l.join("logs"), root().join("Logs")));
    }
    if let Some(d) = &documents {
        moves.push((d.clone(), backups()));
    }
    // The interpreter's bank of examples is gone with the feature that read it.
    if let Some(r) = &roaming && fs::remove_dir_all(r.join("ai").join("examples")).is_ok() {
        notes.push("[folder] removed the old interpreter examples".into());
    }
    // An old place that is the WUPI folder, holds it or is inside it (WUPI installed into
    // Documents\WUPI, say) is where WUPI already is: nothing comes from there.
    moves.retain(|(from, _)| !within(root(), from) && !within(from, root()));
    notes.extend(unloop());
    for (from, to) in &moves {
        let n = bring(from, to);
        if n > 0 {
            notes.push(format!("[folder] moved {} into {}", from.display(), to.display()));
        }
    }
    notes.extend(tidy(&data));

    // A setup from AppData points at an engine and models that just moved: point it at their new
    // places, written relative to the folder.
    if let Some(l) = &local {
        let file = data.join("Settings").join("setup.json");
        if let Ok(text) = fs::read_to_string(&file) {
            let old_engine = l.join("engine").display().to_string().replace('\\', "\\\\");
            let old_models = l.join("models").display().to_string().replace('\\', "\\\\");
            let fixed = text.replace(&old_engine, "Engine").replace(&old_models, "Models");
            if fixed != text && fs::write(&file, fixed).is_ok() {
                notes.push("[folder] the setup now points at the engine and models in the WUPI folder".into());
            }
        }
    }

    // The old folders go once they're empty; anything else left in them stays put.
    let ai = roaming.as_ref().map(|r| r.join("ai"));
    for dir in [ai, roaming, local, documents].into_iter().flatten() {
        if !within(root(), &dir) {
            let _ = fs::remove_dir(&dir);
        }
    }
    notes
}

/// 0.1.1, installed into Documents\WUPI, tried to bring Documents\WUPI (itself) into its own
/// Backups, which copied Backups into Backups without end and never opened. That copy is taken
/// away: a backup is a file, so a Backups folder inside Backups is only ever that copy.
fn unloop() -> Vec<String> {
    unloop_in(&backups())
}

fn unloop_in(backups: &Path) -> Vec<String> {
    let looped = backups.join("Backups");
    if !looped.is_dir() {
        return Vec::new();
    }
    let _ = fs::remove_dir_all(&looped);
    // Nothing else was ever in Backups then; it goes too when it's empty.
    let _ = fs::remove_dir(backups);
    vec!["[folder] removed the endless copy of Backups that 0.1.1 made".into()]
}

/// Brings the first WUPI folder's Data (Caches, Examples, Stories, WebView, a flat Saves and
/// the settings loose in Data) into the current layout.
fn tidy(data: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    let mut note = |n: usize, what: &str| {
        if n > 0 {
            notes.push(format!("[folder] {what}"));
        }
    };
    note(bring(&data.join("Caches"), &data.join("Cache")), "Caches is now Cache");
    note(bring(&data.join("WebView"), &webview_in(data)), "the browser profile moved into Cache");
    for f in ["setup.json", "api.json"] {
        note(bring(&data.join(f), &data.join("Settings").join(f)), &format!("{f} moved into Settings"));
    }
    note(usize::from(fs::remove_dir_all(data.join("Examples")).is_ok()), "removed the old interpreter examples");
    // A world per story, loose in Saves, goes into the story's own folder, with its notes.
    let saves = data.join("Saves");
    let mut stories = 0;
    if let Ok(rd) = fs::read_dir(&saves) {
        for e in rd.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Some((id, rest)) = name.split_once(".db") else { continue };
            if !path.is_file() || id.is_empty() {
                continue;
            }
            stories += bring(&path, &saves.join(id).join(format!("world.db{rest}")));
        }
    }
    if let Ok(rd) = fs::read_dir(data.join("Stories")) {
        for e in rd.flatten() {
            let path = e.path();
            let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            if path.extension().is_some_and(|x| x == "json") {
                stories += bring(&path, &saves.join(id).join("state.json"));
            }
        }
        let _ = fs::remove_dir(data.join("Stories"));
    }
    note(stories, "each story now has its own folder in Saves");
    notes
}

fn webview_in(data: &Path) -> PathBuf {
    data.join("Cache").join("WebView")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn things_are_brought_in_without_replacing_anything() {
        let base = std::env::temp_dir().join(format!("wupi-folder-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let old = base.join("old");
        let new = base.join("new");
        fs::create_dir_all(old.join("saves")).unwrap();
        fs::write(old.join("saves").join("a.db"), "old a").unwrap();
        fs::write(old.join("saves").join("b.db"), "old b").unwrap();
        fs::create_dir_all(new.join("Saves")).unwrap();
        fs::write(new.join("Saves").join("a.db"), "new a").unwrap();

        assert_eq!(bring(&old.join("saves"), &new.join("Saves")), 1, "only b moves");
        assert_eq!(fs::read_to_string(new.join("Saves").join("a.db")).unwrap(), "new a", "nothing replaced");
        assert_eq!(fs::read_to_string(new.join("Saves").join("b.db")).unwrap(), "old b");
        assert!(old.join("saves").join("a.db").exists(), "what couldn't move stays");

        fs::write(old.join("setup.json"), "{}").unwrap();
        assert_eq!(bring(&old.join("setup.json"), &new.join("Data").join("setup.json")), 1);
        assert!(new.join("Data").join("setup.json").is_file());
        assert_eq!(bring(&old.join("missing"), &new.join("x")), 0);
        assert_eq!(bring(&new.join("Saves"), &new.join("saves")), 0, "the same folder, spelled differently");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn nothing_is_ever_moved_into_itself() {
        let base = std::env::temp_dir().join(format!("wupi-loop-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("Data")).unwrap();
        fs::write(base.join("WUPI.exe"), "").unwrap();
        assert_eq!(bring(&base, &base.join("Backups")), 0);
        assert!(copy_all(&base, &base.join("Backups")).is_err());
        assert!(!base.join("Backups").exists());
        assert!(within(&base.join("Data"), &base));
        assert!(within(&base, &base));
        assert!(!within(&base, &base.join("Data")));
        assert!(!within(&PathBuf::from(r"C:\WUPI2"), &PathBuf::from(r"C:\WUPI")));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_endless_backups_copy_is_taken_away() {
        let base = std::env::temp_dir().join(format!("wupi-unloop-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut deep = base.join("Backups");
        for _ in 0..40 {
            deep = deep.join("Backups");
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(base.join("Backups").join("library.json"), "{}").unwrap();
        assert!(!unloop_in(&base.join("Backups")).is_empty());
        assert!(!base.join("Backups").join("Backups").exists());
        assert!(base.join("Backups").join("library.json").is_file(), "real backups stay");
        assert!(unloop_in(&base.join("Backups")).is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_first_layout_is_tidied() {
        let data = std::env::temp_dir().join(format!("wupi-tidy-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        for d in ["Caches", "Examples", "Saves", "Stories", "WebView/EBWebView"] {
            fs::create_dir_all(data.join(d)).unwrap();
        }
        fs::write(data.join("Caches/a.bin"), "kv").unwrap();
        fs::write(data.join("Examples/interpreter.jsonl"), "").unwrap();
        fs::write(data.join("Saves/s-1.db"), "world").unwrap();
        fs::write(data.join("Saves/s-1.db-wal"), "wal").unwrap();
        fs::write(data.join("Stories/s-1.json"), "{}").unwrap();
        fs::write(data.join("WebView/EBWebView/x"), "").unwrap();
        fs::write(data.join("setup.json"), "{}").unwrap();

        tidy(&data);
        assert!(data.join("Cache/a.bin").is_file());
        assert!(data.join("Cache/WebView/EBWebView/x").is_file());
        assert!(data.join("Saves/s-1/world.db").is_file());
        assert!(data.join("Saves/s-1/world.db-wal").is_file());
        assert!(data.join("Saves/s-1/state.json").is_file());
        assert!(data.join("Settings/setup.json").is_file());
        for gone in ["Caches", "Examples", "Stories", "WebView", "setup.json"] {
            assert!(!data.join(gone).exists(), "{gone}");
        }
        assert!(tidy(&data).is_empty(), "nothing to do the second time");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn paths_inside_the_folder_are_written_down_relative() {
        let inside = root().join("Models").join("m.gguf");
        assert_eq!(store(&inside), PathBuf::from("Models").join("m.gguf"));
        assert_eq!(load(&store(&inside)), inside);
        let outside = PathBuf::from(r"D:\elsewhere\m.gguf");
        assert_eq!(store(&outside), outside);
    }
}
