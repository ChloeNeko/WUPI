//! Settings > Storage: a backup of everything the player made, and bringing one back.
//!
//! A backup is one zip in the WUPI folder's Backups:
//!
//! ```text
//! Cards\, Codex\, Player\   each file as it is in Data
//! Saves\<story>\            each story's folder: its chat, its notes, and its world (a whole copy
//!                           of world.db taken with VACUUM INTO, so nothing half written)
//! ```
//!
//! Settings (the API key among them) and caches stay out. Bringing one back adds what it holds
//! and replaces only what has the same id: a card, Codex or Player Card by the id in its file, a
//! story by its chat's id, its world and memory with it. Older backups were the library as one
//! JSON file; those are handed to the page to read back as before.
//!
//! Nothing is taken away before what replaces it is written and checked, so a restore that fails
//! or is cut off anywhere leaves each story whole, as it was or as the backup has it (`recover`).
//!
//! WUPI makes backups on its own too (backup/auto.rs).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, State};

use crate::ai::AiState;
use crate::folder;

pub mod auto;

/// The library's folders in Data, as they're named in a backup too.
const LIBRARY: [&str; 3] = ["Cards", "Codex", "Player"];
/// The biggest file a backup may hold: well past any world, short of a zip that unpacks forever.
const MAX_FILE: u64 = 4 * 1024 * 1024 * 1024;

fn io(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// A story's own files, apart from its world and the database's side files.
fn story_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    !n.starts_with("world.db") && !n.ends_with(".tmp") && !n.ends_with(".next") && !n.starts_with("state.damaged")
}

// A new installation may have no library yet. Any other enumeration
// failure must abort the archive before its final name is published.
fn entries(dir: &Path, optional: bool, directories: bool) -> Result<Vec<PathBuf>, String> {
    let error = |e: std::io::Error| format!("couldn't read {}: {e}", dir.display());
    let rd = match fs::read_dir(dir) {
        Err(e) if optional && e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r.map_err(error)?,
    };
    let mut paths = Vec::new();
    for entry in rd {
        let entry = entry.map_err(error)?;
        let kind = entry.file_type().map_err(error)?;
        if if directories { kind.is_dir() } else { kind.is_file() } {
            paths.push(entry.path());
        }
    }
    Ok(paths)
}

fn json_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(entries(dir, true, false)?.into_iter().filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json"))).collect())
}

fn id_of(bytes: &[u8]) -> Option<String> {
    serde_json::from_slice::<Value>(bytes).ok()?.get("id")?.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

/* Backing up */

/// Writes a backup to the WUPI folder's Backups and shows it. Returns where it went.
#[tauri::command]
pub async fn app_backup(app: AppHandle) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    let (data, dir) = (folder::data(), folder::backups());
    let path = tauri::async_runtime::spawn_blocking(move || auto::ahead(|| crate::store::alone(|| write_backup(&data, &dir)))).await.map_err(io)??;
    crate::logs::line(&format!("[backup] written to {}", path.display()));
    let _ = app.opener().reveal_item_in_dir(&path);
    Ok(path.display().to_string())
}

fn write_backup(data: &Path, dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(io)?;
    let stamp = chrono::Local::now().format("%Y-%m-%d").to_string();
    let mut path = dir.join(format!("WUPI Backup {stamp}.zip"));
    for n in 2.. {
        if !path.exists() {
            break;
        }
        path = dir.join(format!("WUPI Backup {stamp} {n}.zip"));
    }
    // Written beside it under another name first, so a backup that fails halfway isn't one.
    let part = path.with_extension("zip.part");
    let written = write_zip(data, &part);
    if let Err(e) = written {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    fs::rename(&part, &path).map_err(io)?;
    Ok(path)
}

fn put(zip: &mut zip::ZipWriter<fs::File>, name: &str, bytes: &[u8]) -> Result<(), String> {
    put_from(zip, name, bytes.len() as u64, &mut &bytes[..])
}

fn put_from(zip: &mut zip::ZipWriter<fs::File>, name: &str, len: u64, from: &mut impl Read) -> Result<(), String> {
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(len >= u32::MAX as u64);
    zip.start_file(name, options).map_err(io)?;
    std::io::copy(from, zip).map(|_| ()).map_err(io)
}

/// A story's files as they go into a backup, read before any of them is written there.
struct Staged {
    files: Vec<(String, Vec<u8>)>,
    world: Option<Scratch>,
}

/// A copy of a world in the cache folder, gone once it's been used.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl Staged {
    fn write(&self, zip: &mut zip::ZipWriter<fs::File>, at: &str) -> Result<(), String> {
        for (name, bytes) in &self.files {
            put(zip, &format!("{at}/{name}"), bytes)?;
        }
        if let Some(world) = &self.world {
            let mut f = fs::File::open(&world.0).map_err(io)?;
            let len = f.metadata().map_err(io)?.len();
            put_from(zip, &format!("{at}/world.db"), len, &mut f)?;
        }
        Ok(())
    }
}

/// Reads a story for a backup. Its world is copied whole through SQLite, so one being written
/// right now still comes out complete. The copy waits in `scratch`, which is safe to lose.
fn stage(story: &Path, scratch: &Path) -> Result<Staged, String> {
    let mut files = Vec::new();
    for f in entries(story, false, false)? {
        let Some(name) = f.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if story_file(&name) {
            files.push((name, fs::read(&f).map_err(io)?));
        }
    }
    let db = story.join("world.db");
    if !db.try_exists().map_err(io)? {
        return Ok(Staged { files, world: None });
    }
    crate::world::memory::register_vec();
    let folder_name = story.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let copy = Scratch(scratch.join(format!("backup-{folder_name}.db")));
    let _ = fs::remove_file(&copy.0);
    (|| {
        let c = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(io)?;
        c.busy_timeout(Duration::from_secs(10)).map_err(io)?;
        c.execute("VACUUM INTO ?1", [copy.0.to_string_lossy().into_owned()]).map(|_| ()).map_err(io)
    })()
    .map_err(|e| format!("couldn't copy the world of the story in {folder_name}: {e}"))?;
    Ok(Staged { files, world: Some(copy) })
}

fn write_zip(data: &Path, to: &Path) -> Result<(), String> {
    let mut zip = zip::ZipWriter::new(fs::File::create(to).map_err(io)?);
    for kind in LIBRARY {
        for f in json_files(&data.join(kind))? {
            let Some(name) = f.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            put(&mut zip, &format!("{kind}/{name}"), &fs::read(&f).map_err(io)?)?;
        }
    }
    let stories = entries(&data.join("Saves"), true, true)?;
    let scratch = data.join("Cache");
    fs::create_dir_all(&scratch).map_err(io)?;
    for story in stories {
        let Some(folder_name) = story.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if story.join("chat.json").is_file() {
            stage(&story, &scratch)?.write(&mut zip, &format!("Saves/{folder_name}"))?;
        }
    }
    zip.finish().map_err(io)?.sync_all().map_err(io)
}

/* Bringing one back */

/// What was brought back.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Restored {
    /// An older backup, the library as one JSON file: the page reads it back itself.
    Json { text: String },
    /// `failed` names what couldn't be brought back and stays as it was.
    Zip { cards: usize, codex: usize, players: usize, stories: usize, failed: Vec<String> },
}

struct LibraryFile {
    kind: &'static str,
    name: String,
    id: String,
    bytes: Vec<u8>,
}

struct StoryFiles {
    folder: String,
    id: String,
    files: Vec<(String, Vec<u8>)>,
}

struct Backup {
    library: Vec<LibraryFile>,
    stories: Vec<StoryFiles>,
}

impl Backup {
    /// What to call a story: its card's name, when the backup has the card.
    fn title(&self, s: &StoryFiles) -> String {
        let field = |bytes: &[u8], key: &str| serde_json::from_slice::<Value>(bytes).ok()?.get(key)?.as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
        let card = s.files.iter().find(|(n, _)| n == "chat.json").and_then(|(_, b)| field(b, "cardId"));
        self.library.iter().find(|f| f.kind == "Cards" && Some(&f.id) == card.as_ref()).and_then(|f| field(&f.bytes, "name")).unwrap_or_else(|| s.id.clone())
    }
}

/// Asks for a backup and brings it back. Nothing when the player closes the picker.
#[tauri::command]
pub async fn app_restore(app: AppHandle, ai: State<'_, AiState>) -> Result<Option<Restored>, String> {
    use tauri_plugin_dialog::DialogExt;
    let a = app.clone();
    let start = folder::backups();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let mut d = a.dialog().file().set_title("Choose a WUPI Backup").add_filter("WUPI Backup", &["zip", "json"]);
        if start.is_dir() {
            d = d.set_directory(start);
        }
        d.blocking_pick_file()
    })
    .await
    .map_err(io)?;
    let Some(path) = picked.and_then(|f| f.into_path().ok()) else { return Ok(None) };
    if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")) {
        let text = fs::read_to_string(&path).map_err(io)?;
        return Ok(Some(Restored::Json { text }));
    }
    // The whole file is read and checked first, so one that isn't a backup changes nothing.
    let from = path.clone();
    let backup = tauri::async_runtime::spawn_blocking(move || read_backup(&from)).await.map_err(io)??;
    // Stories about to be replaced: the engine lets go of them first, and leaves them alone until
    // they're in place.
    let running = ai.get().ok();
    let ids: Vec<String> = backup.stories.iter().map(|s| s.id.clone()).collect();
    if let Some(running) = &running {
        for id in &ids {
            running.release_story(id).await;
        }
    }
    let data = folder::data();
    let restored = tauri::async_runtime::spawn_blocking(move || auto::ahead(|| crate::store::alone(|| apply(&data, backup)))).await;
    if let Some(running) = &running {
        for id in &ids {
            running.reopen_story(id);
        }
    }
    let restored = restored.map_err(io)?;
    if let Restored::Zip { cards, codex, players, stories, failed } = &restored {
        crate::logs::line(&format!(
            "[backup] brought back {} from {}: {cards} card(s), {codex} Codex, {players} Player Card(s), {stories} stor{}{}",
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
            if *stories == 1 { "y" } else { "ies" },
            if failed.is_empty() { String::new() } else { format!("; {} stayed as they were: {}", failed.len(), failed.join(", ")) }
        ));
    }
    Ok(Some(restored))
}

fn read_backup(path: &Path) -> Result<Backup, String> {
    const NOT_ONE: &str = "That file isn't a WUPI backup";
    let mut a = zip::ZipArchive::new(fs::File::open(path).map_err(io)?).map_err(|_| NOT_ONE.to_string())?;
    let mut library = Vec::new();
    let mut folders: BTreeMap<String, Vec<(String, Vec<u8>)>> = BTreeMap::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).map_err(io)?;
        if f.is_dir() {
            continue;
        }
        // Only names that stay inside where they're unpacked.
        let Some(name) = f.enclosed_name() else { continue };
        let parts: Vec<String> = name.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let size = f.size();
        let label = name.display().to_string();
        let mut take = || -> Result<Vec<u8>, String> {
            if size > MAX_FILE {
                return Err(format!("{label} is too big to be part of a backup"));
            }
            // The size is only what the zip claims: a wrong one mustn't reserve all of memory.
            let mut bytes = Vec::with_capacity(size.min(64 * 1024 * 1024) as usize);
            (&mut f).take(MAX_FILE).read_to_end(&mut bytes).map_err(io)?;
            Ok(bytes)
        };
        match parts.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            [kind, file] if file.to_ascii_lowercase().ends_with(".json") => {
                let Some(kind) = LIBRARY.iter().copied().find(|k| k == kind) else { continue };
                let bytes = take()?;
                if let Some(id) = id_of(&bytes) {
                    library.push(LibraryFile { kind, name: file.to_string(), id, bytes });
                }
            }
            ["Saves", folder, file] if crate::ai::engine::story_id(folder) == *folder && (story_file(file) || *file == "world.db") => {
                let bytes = take()?;
                folders.entry(folder.to_string()).or_default().push((file.to_string(), bytes));
            }
            _ => {}
        }
    }
    // A story counts only with its chat, whose id names its folder.
    let stories: Vec<StoryFiles> = folders
        .into_iter()
        .filter_map(|(folder, files)| {
            let id = files.iter().find(|(n, _)| n == "chat.json").and_then(|(_, b)| id_of(b))?;
            (crate::ai::engine::story_id(&id) == folder).then_some(StoryFiles { folder, id, files })
        })
        .collect();
    if library.is_empty() && stories.is_empty() {
        return Err(NOT_ONE.into());
    }
    Ok(Backup { library, stories })
}

/// Every place a restore could be cut off (a crash, the power going). Nothing outside tests; there
/// it stops dead at the step a test picks, with no chance to clean up.
#[inline]
fn step() {
    #[cfg(test)]
    tests::die_here();
}

/// Where a restore works, beside Saves on the same disk, so a story's whole folder moves between
/// them in one rename. Never inside Saves: a story waiting there would be listed as one.
///
/// ```text
/// Restore\<story>.new    the backup's story, being put together and checked
/// Restore\<story>.old    the save it replaces, until the new one is in its place
/// Restore\<story>.done   that save, once it isn't needed
/// ```
fn workshop(data: &Path) -> PathBuf {
    data.join("Restore")
}

/// Finishes or takes back a restore that was cut off. Runs before anything opens a story. A save
/// is only ever whole: the one from before, unless the backup's was already in its place.
pub fn recover(data: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    let shop = workshop(data);
    let Ok(rd) = fs::read_dir(&shop) else { return notes };
    let mut left: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    // Every .old is settled before any .new goes.
    left.sort_by_key(|p| p.extension().is_none_or(|x| x != "old"));
    for dir in left {
        let Some(story) = dir.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        let kind = dir.extension().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
        let live = data.join("Saves").join(&story);
        match kind.as_str() {
            "old" if !live.join("chat.json").is_file() => {
                // Something without a chat isn't a story, but it isn't this to throw away either.
                if live.exists() {
                    let aside = (1..).map(|n| shop.join(format!("{story}.stray{n}"))).find(|p| !p.exists()).expect("a free name");
                    if fs::rename(&live, &aside).is_err() {
                        notes.push(format!("[backup] the save of {story} from before a restore is still in {}: something is in its place", dir.display()));
                        continue;
                    }
                }
                notes.push(match fs::rename(&dir, &live) {
                    Ok(()) => format!("[backup] a restore was cut off: {story} is back as it was before it"),
                    Err(e) => format!("[backup] the save of {story} from before a restore is still in {}: {e}", dir.display()),
                });
            }
            "old" | "new" | "done" => {
                if let Err(e) = fs::remove_dir_all(&dir) {
                    notes.push(format!("[backup] couldn't clear {}: {e}", dir.display()));
                }
            }
            _ => {}
        }
    }
    let _ = fs::remove_dir(&shop);
    notes
}

/// Brings a backup's things back, each whole or not at all: whatever can't be stays as it was,
/// and is named in what this returns.
fn apply(data: &Path, backup: Backup) -> Restored {
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    let mut failed: Vec<String> = Vec::new();
    for kind in LIBRARY {
        let dir = data.join(kind);
        let files: Vec<&LibraryFile> = backup.library.iter().filter(|f| f.kind == kind).collect();
        if files.is_empty() {
            continue;
        }
        let made = fs::create_dir_all(&dir);
        // What's there now, by id.
        let mut here: HashMap<String, Vec<PathBuf>> = HashMap::new();
        let Ok(existing) = json_files(&dir) else {
            failed.extend(files.iter().map(|f| f.name.clone()));
            continue;
        };
        for p in existing {
            if let Some(id) = fs::read(&p).ok().and_then(|b| id_of(&b)) {
                here.entry(id).or_default().push(p);
            }
        }
        for f in files {
            let olds = here.remove(&f.id).unwrap_or_default();
            // Its own name, unless something else has it now: then "Name 2.json" and on.
            let stem = Path::new(&f.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Untitled".into());
            let mut target = dir.join(&f.name);
            for n in 2.. {
                if !target.exists() || olds.iter().any(|o| folder::same(o, &target)) {
                    break;
                }
                target = dir.join(format!("{stem} {n}.json"));
            }
            step();
            let written = made.as_ref().map_err(|e| e.to_string()).and_then(|_| folder::write_whole(&target, &f.bytes).map_err(io));
            if let Err(e) = written {
                crate::logs::line(&format!("[backup] couldn't bring back {kind}/{}: {e}", f.name));
                failed.push(stem);
                continue;
            }
            *counts.entry(kind).or_default() += 1;
            step();
            // Only now does the file it replaces go, when that had another name.
            for old in olds.iter().filter(|o| !folder::same(o, &target)) {
                if let Err(e) = fs::remove_file(old) {
                    crate::logs::line(&format!("[backup] couldn't remove {}, which {} replaces: {e}", old.display(), target.display()));
                }
            }
        }
    }
    recover(data).iter().for_each(|n| crate::logs::line(n));
    let mut stories = 0;
    for s in &backup.stories {
        match bring_back(data, s, None) {
            Ok(()) => stories += 1,
            Err(e) => {
                let name = backup.title(s);
                crate::logs::line(&format!("[backup] couldn't bring back the story \"{name}\" ({}): {e}", s.folder));
                failed.push(name);
            }
        }
    }
    let _ = fs::remove_dir(workshop(data));
    Restored::Zip {
        cards: counts.get("Cards").copied().unwrap_or(0),
        codex: counts.get("Codex").copied().unwrap_or(0),
        players: counts.get("Player").copied().unwrap_or(0),
        stories,
        failed,
    }
}

/// Puts one story in place of the save with its id. The backup's is written out and checked
/// first; then the two folders change places. Cut off anywhere, `recover` finds one whole save.
/// The one it replaces is moved to `aside`, or removed without one.
fn bring_back(data: &Path, s: &StoryFiles, aside: Option<&Path>) -> Result<(), String> {
    let shop = workshop(data);
    let at = |what: &str| shop.join(format!("{}.{what}", s.folder));
    let (new, old, done) = (at("new"), at("old"), at("done"));
    let live = data.join("Saves").join(&s.folder);
    step();
    let ready = (|| {
        if new.exists() {
            fs::remove_dir_all(&new).map_err(io)?;
        }
        fs::create_dir_all(&new).map_err(io)?;
        for (name, bytes) in &s.files {
            folder::write_whole(&new.join(name), bytes).map_err(|e| format!("{name}: {e}"))?;
            step();
        }
        check(&new, s)?;
        fs::create_dir_all(data.join("Saves")).map_err(io)
    })();
    if let Err(e) = ready {
        let _ = fs::remove_dir_all(&new);
        return Err(e);
    }
    step();
    let replaces = live.exists();
    if replaces && let Err(e) = move_folder(&live, &old) {
        let _ = fs::remove_dir_all(&new);
        return Err(format!("its files are still in use: {e}"));
    }
    step();
    if let Err(e) = move_folder(&new, &live) {
        if replaces && let Err(back) = move_folder(&old, &live) {
            return Err(format!("{e}; the save from before is in {} and goes back when WUPI next starts ({back})", old.display()));
        }
        let _ = fs::remove_dir_all(&new);
        return Err(e.to_string());
    }
    step();
    if replaces && let Some(aside) = aside {
        match fs::rename(&old, aside) {
            Ok(()) => return Ok(()),
            Err(e) => crate::logs::line(&format!("[backup] couldn't keep the save {} had before in {}: {e}", s.folder, aside.display())),
        }
        // `recover` leaves this name alone.
        let _ = fs::rename(&old, at("kept"));
        return Ok(());
    }
    // It's in. The old one is marked as spent before it's taken apart, so what a cut off
    // clean up leaves is never taken for a save.
    if replaces && fs::rename(&old, &done).is_ok() {
        step();
        let _ = fs::remove_dir_all(&done);
    }
    Ok(())
}

/// Moves a story's folder, whole or not at all: Windows refuses while anything in it is open. A
/// job that was mid call when the engine let go of the story can hold its world a few moments
/// longer, so this keeps trying briefly.
fn move_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    const TRIES: usize = if cfg!(test) { 3 } else { 40 };
    let mut last = Ok(());
    for n in 0..TRIES {
        if n > 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
        last = fs::rename(from, to);
        if last.is_ok() {
            break;
        }
    }
    last
}

/// A story put together from a backup, read back from the disk: its chat is its own, and its
/// world opens, is sound, and isn't from a newer WUPI than this one.
fn check(dir: &Path, s: &StoryFiles) -> Result<(), String> {
    if id_of(&fs::read(dir.join("chat.json")).map_err(io)?).as_deref() != Some(s.id.as_str()) {
        return Err("its chat can't be read".into());
    }
    let db = dir.join("world.db");
    if !db.is_file() {
        return Ok(());
    }
    crate::world::check_save(&db)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn temp() -> PathBuf {
        // Counted, not timed: two tests can start on the same tick of the clock.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("wupi-backup-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_bad_directory_cannot_publish_an_incomplete_archive() {
        for kind in ["Saves", "Cards"] {
            let (data, out) = (temp(), temp());
            fs::write(data.join(kind), "not a directory").unwrap();
            assert!(write_backup(&data, &out).is_err());
            assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
            fs::remove_dir_all(data).unwrap();
            fs::remove_dir_all(out).unwrap();
        }
    }

    #[test]
    fn a_backup_comes_back_and_replaces_only_what_has_the_same_id() {
        let (data, out) = (temp(), temp());
        fs::create_dir_all(data.join("Cards")).unwrap();
        fs::write(data.join("Cards/Harrowmere.json"), r#"{ "id": "c1", "name": "Harrowmere" }"#).unwrap();
        let story = data.join("Saves/s-1");
        fs::create_dir_all(&story).unwrap();
        fs::write(story.join("chat.json"), r#"{ "id": "s-1", "messages": [] }"#).unwrap();
        crate::world::World::open(&story.join("world.db")).unwrap();
        // One in the bin stays out of it.
        fs::create_dir_all(data.join("Saves/s-2")).unwrap();
        fs::write(data.join("Saves/s-2/deleted.json"), r#"{ "id": "s-2", "messages": [], "deletedAt": 1 }"#).unwrap();
        let path = write_backup(&data, &out).unwrap();
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("WUPI Backup "));

        // Meanwhile: the card is renamed, a new card made, and the story moves on.
        fs::remove_file(data.join("Cards/Harrowmere.json")).unwrap();
        fs::write(data.join("Cards/Salt Road.json"), r#"{ "id": "c1", "name": "Salt Road" }"#).unwrap();
        fs::write(data.join("Cards/Other.json"), r#"{ "id": "c2", "name": "Other" }"#).unwrap();
        fs::write(story.join("chat.json"), r#"{ "id": "s-1", "messages": [1] }"#).unwrap();

        let b = read_backup(&path).unwrap();
        assert_eq!((b.library.len(), b.stories.len()), (1, 1));
        let Restored::Zip { cards, stories, failed, .. } = apply(&data, b) else { panic!() };
        assert_eq!((cards, stories, failed.len()), (1, 1, 0));
        assert!(!data.join("Restore").exists(), "nothing is left behind");
        assert!(data.join("Cards/Harrowmere.json").is_file() && !data.join("Cards/Salt Road.json").exists(), "the same card, back as it was");
        assert!(data.join("Cards/Other.json").is_file(), "what the backup doesn't have stays");
        assert!(fs::read_to_string(story.join("chat.json")).unwrap().contains("[]"));
        assert!(story.join("world.db").is_file());
        let _ = (fs::remove_dir_all(&data), fs::remove_dir_all(&out));
    }

    thread_local! {
        /// How many more steps a restore on this thread gets before it's cut off.
        static LEFT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }

    /// The step a test cuts a restore off at: a panic, so nothing after it runs.
    pub(super) fn die_here() {
        LEFT.with(|l| match l.get() {
            Some(0) => std::panic::resume_unwind(Box::new("cut off")),
            Some(n) => l.set(Some(n - 1)),
            None => {}
        });
    }

    /// A story and a card, in a library of their own, as they stand in `era`.
    fn library(era: &str) -> PathBuf {
        let data = temp();
        let story = data.join("Saves/s-1");
        fs::create_dir_all(data.join("Cards")).unwrap();
        fs::create_dir_all(&story).unwrap();
        fs::write(data.join(format!("Cards/{era}.json")), format!(r#"{{ "id": "c1", "name": "{era}" }}"#)).unwrap();
        fs::write(story.join("chat.json"), format!(r#"{{ "id": "s-1", "cardId": "c1", "era": "{era}" }}"#)).unwrap();
        fs::write(story.join("state.json"), format!(r#"{{ "recap_text": "{era}" }}"#)).unwrap();
        crate::world::World::open(&story.join("world.db")).unwrap().set_meta("era", era).unwrap();
        data
    }

    /// Which era the story on disk is from: every one of its files has to agree.
    fn era(data: &Path) -> String {
        let story = data.join("Saves/s-1");
        let text = |f: &str| fs::read_to_string(story.join(f)).unwrap_or_else(|e| panic!("{f}: {e}"));
        let chat = serde_json::from_str::<Value>(&text("chat.json")).unwrap()["era"].as_str().unwrap().to_string();
        assert!(text("state.json").contains(&chat), "the notes are from another version");
        assert_eq!(crate::world::World::open(&story.join("world.db")).unwrap().meta("era").unwrap(), Some(chat.clone()), "the world is from another version");
        chat
    }

    #[test]
    fn a_restore_cut_off_anywhere_leaves_one_whole_story() {
        let (before, out) = (library("Then"), temp());
        let zip = write_backup(&before, &out).unwrap();
        let (mut kept, mut replaced) = (0, 0);
        for steps in 0.. {
            assert!(steps < 100, "the restore never finished");
            let data = library("Now");
            LEFT.set(Some(steps));
            let ended = std::panic::catch_unwind(|| apply(&data, read_backup(&zip).unwrap()));
            LEFT.set(None);
            // What WUPI does when it starts again, before anything opens a story.
            recover(&data);
            assert!(!data.join("Restore").exists(), "step {steps} left something behind");
            let cards = json_files(&data.join("Cards")).unwrap();
            assert!(!cards.is_empty() && cards.iter().all(|c| id_of(&fs::read(c).unwrap()).is_some()), "step {steps} lost the card");
            match era(&data).as_str() {
                "Now" => kept += 1,
                _ => replaced += 1,
            }
            let _ = fs::remove_dir_all(&data);
            if ended.is_ok() {
                break;
            }
        }
        // Both sides of the moment it changes over were tried.
        assert!(kept >= 5 && replaced >= 2, "kept {kept}, replaced {replaced}");
        let _ = (fs::remove_dir_all(&before), fs::remove_dir_all(&out));
    }

    #[test]
    fn a_story_in_use_stays_whole_and_is_named() {
        let (before, out) = (library("Then"), temp());
        let zip = write_backup(&before, &out).unwrap();
        let data = library("Now");
        let held = crate::world::World::open(&data.join("Saves/s-1/world.db")).unwrap();
        let Restored::Zip { cards, stories, failed, .. } = apply(&data, read_backup(&zip).unwrap()) else { panic!() };
        assert_eq!((cards, stories), (1, 0));
        assert_eq!(failed, ["Then"], "named by its card");
        drop(held);
        assert_eq!(era(&data), "Now");
        assert!(!data.join("Restore").exists());
        let _ = (fs::remove_dir_all(&before), fs::remove_dir_all(&out), fs::remove_dir_all(&data));
    }

    #[test]
    fn a_damaged_or_newer_world_never_replaces_a_good_one() {
        let data = library("Now");
        let story = |db: Vec<u8>| StoryFiles {
            folder: "s-1".into(),
            id: "s-1".into(),
            files: vec![("chat.json".into(), br#"{ "id": "s-1", "era": "Then" }"#.to_vec()), ("world.db".into(), db)],
        };
        let good = {
            let d = library("Then");
            crate::world::World::open(&d.join("Saves/s-1/world.db")).unwrap().db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA user_version = 9999;").unwrap();
            fs::read(d.join("Saves/s-1/world.db")).unwrap()
        };
        assert!(bring_back(&data, &story(good.clone()), None).unwrap_err().contains("newer"));
        assert!(bring_back(&data, &story(good[..good.len() / 2].to_vec()), None).is_err(), "cut short");
        assert!(bring_back(&data, &story(b"not a database at all".repeat(400)), None).is_err());
        assert_eq!(era(&data), "Now");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn a_zip_that_isnt_a_backup_changes_nothing() {
        let d = temp();
        let path = d.join("other.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        z.start_file("readme.txt", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(b"hi").unwrap();
        z.start_file("../Cards/evil.json", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(br#"{ "id": "x" }"#).unwrap();
        z.finish().unwrap();
        assert!(read_backup(&path).is_err());
        let _ = fs::remove_dir_all(&d);
    }
}
