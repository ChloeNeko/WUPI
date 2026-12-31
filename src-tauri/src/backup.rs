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
//! WUPI makes backups on its own too (backup.rs).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, State};

use crate::narration::AiState;
use crate::paths;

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
    let (data, dir) = (paths::data(), paths::backups());
    let path =
        tauri::async_runtime::spawn_blocking(move || auto::ahead(|| crate::library::alone(|| write_backup(&data, &dir)))).await.map_err(io)??;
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
    copy_entry(from, zip, len, name)
}

/// Manual and automatic backups must agree on what can be restored. Read one
/// byte past the declared size to detect a mismatch without buffering the rest.
fn copy_entry(from: impl Read, to: &mut impl std::io::Write, size: u64, label: &str) -> Result<(), String> {
    if size > MAX_FILE {
        return Err(format!("{label} is too big to be part of a backup"));
    }
    if std::io::copy(&mut from.take(size + 1), to).map_err(io)? != size {
        return Err(format!("{label} doesn't match its size in the backup"));
    }
    Ok(())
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
        let c = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map_err(io)?;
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
        let field = |bytes: &[u8], key: &str| {
            serde_json::from_slice::<Value>(bytes).ok()?.get(key)?.as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string)
        };
        let card = s.files.iter().find(|(n, _)| n == "chat.json").and_then(|(_, b)| field(b, "cardId"));
        self.library
            .iter()
            .find(|f| f.kind == "Cards" && Some(&f.id) == card.as_ref())
            .and_then(|f| field(&f.bytes, "name"))
            .unwrap_or_else(|| s.id.clone())
    }
}

/// Asks for a backup and brings it back. Nothing when the player closes the picker.
#[tauri::command]
pub async fn app_restore(app: AppHandle, ai: State<'_, AiState>) -> Result<Option<Restored>, String> {
    use tauri_plugin_dialog::DialogExt;
    let a = app.clone();
    let start = paths::backups();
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
    let data = paths::data();
    let restored = tauri::async_runtime::spawn_blocking(move || auto::ahead(|| crate::library::alone(|| apply(&data, backup)))).await;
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
            let mut bytes = Vec::new();
            copy_entry(&mut f, &mut bytes, size, &label)?;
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
            ["Saves", folder, file] if crate::narration::engine::story_id(folder) == *folder && (story_file(file) || *file == "world.db") => {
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
            (crate::narration::engine::story_id(&id) == folder).then_some(StoryFiles { folder, id, files })
        })
        .collect();
    if library.is_empty() && stories.is_empty() {
        return Err(NOT_ONE.into());
    }
    Ok(Backup { library, stories })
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
                        notes.push(format!(
                            "[backup] the save of {story} from before a restore is still in {}: something is in its place",
                            dir.display()
                        ));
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
                if !target.exists() || olds.iter().any(|o| paths::same(o, &target)) {
                    break;
                }
                target = dir.join(format!("{stem} {n}.json"));
            }
            let written = made.as_ref().map_err(|e| e.to_string()).and_then(|_| paths::write_whole(&target, &f.bytes).map_err(io));
            if let Err(e) = written {
                crate::logs::line(&format!("[backup] couldn't bring back {kind}/{}: {e}", f.name));
                failed.push(stem);
                continue;
            }
            *counts.entry(kind).or_default() += 1;
            // Only now does the file it replaces go, when that had another name.
            for old in olds.iter().filter(|o| !paths::same(o, &target)) {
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
    let ready = (|| {
        if new.exists() {
            fs::remove_dir_all(&new).map_err(io)?;
        }
        fs::create_dir_all(&new).map_err(io)?;
        for (name, bytes) in &s.files {
            paths::write_whole(&new.join(name), bytes).map_err(|e| format!("{name}: {e}"))?;
        }
        check(&new, s)?;
        fs::create_dir_all(data.join("Saves")).map_err(io)
    })();
    if let Err(e) = ready {
        let _ = fs::remove_dir_all(&new);
        return Err(e);
    }
    let replaces = live.exists();
    if replaces && let Err(e) = move_folder(&live, &old) {
        let _ = fs::remove_dir_all(&new);
        return Err(format!("its files are still in use: {e}"));
    }
    if let Err(e) = move_folder(&new, &live) {
        if replaces && let Err(back) = move_folder(&old, &live) {
            return Err(format!("{e}; the save from before is in {} and goes back when WUPI next starts ({back})", old.display()));
        }
        let _ = fs::remove_dir_all(&new);
        return Err(e.to_string());
    }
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
        let _ = fs::remove_dir_all(&done);
    }
    Ok(())
}

/// Moves a story's folder, whole or not at all: Windows refuses while anything in it is open. A
/// job that was mid call when the engine let go of the story can hold its world a few moments
/// longer, so this keeps trying briefly.
fn move_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    const TRIES: usize = 40;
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

pub(crate) mod auto {
    //! Backups WUPI makes on its own, in Backups\Automatic: the same zip Create Backup writes, so
    //! Import Backup reads it, with a note in it of what each thing was copied from (`Note`).
    //!
    //! At launch every story that changed since the newest one is checked, on a thread Windows only
    //! runs when nothing else wants the disk or the processor. If anything changed and the newest is
    //! about a day old (or from another version of WUPI), a new one is made: only what changed is
    //! copied, the rest is taken over from the last as it is. The newest few are kept.
    //!
    //! A story that can't be read never takes the place of its good copy: that one is carried on from
    //! backup to backup, and Saves offers it (`app_backup_damaged`, `app_backup_story`).

    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, UNIX_EPOCH};

    use serde::{Deserialize, Serialize};
    use serde_json::Value;
    use tauri::{AppHandle, Emitter, Manager, State};

    use super::{LIBRARY, StoryFiles, bring_back, copy_entry, entries, id_of, io, json_files, put, stage, story_file, workshop};
    use crate::narration::AiState;
    use crate::paths;

    /// How many automatic backups are kept.
    const KEEP: usize = 5;
    /// The least time between two: under a day, so playing at the same hour each day makes one a day.
    const APART: i64 = 20 * 3_600_000;
    /// Disk space never used up for a backup.
    const SPARE: u64 = 1024 * 1024 * 1024;
    const NOTE: &str = "backup.json";

    type Zip = zip::ZipArchive<fs::File>;

    /// What one thing in a backup was copied from, and when.
    #[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
    struct Copied {
        /// Its files' sizes and times (`stamp`): the same means it hasn't changed.
        stamp: String,
        at: i64,
    }

    /// Kept in each automatic backup, by "Cards/Name.json" and "Saves/<story>".
    #[derive(Serialize, Deserialize, Default)]
    struct Note {
        /// One more than the backup before it, so their order doesn't hang on the clock.
        n: u64,
        at: i64,
        version: String,
        things: BTreeMap<String, Copied>,
    }

    struct Made {
        path: PathBuf,
        note: Note,
        bytes: u64,
    }

    /// The automatic backups there are, oldest first. Any other file in the folder is left alone.
    fn made(dir: &Path) -> Vec<Made> {
        let Ok(files) = entries(dir, true, false) else { return Vec::new() };
        let read = |path: PathBuf| -> Option<Made> {
            if path.extension().is_none_or(|x| !x.eq_ignore_ascii_case("zip")) {
                return None;
            }
            let bytes = fs::metadata(&path).ok()?.len();
            let mut zip = Zip::new(fs::File::open(&path).ok()?).ok()?;
            let note = serde_json::from_reader(zip.by_name(NOTE).ok()?).ok()?;
            Some(Made { path, note, bytes })
        };
        let mut all: Vec<Made> = files.into_iter().filter_map(read).collect();
        all.sort_by_key(|m| m.note.n);
        all
    }

    /// The entries of one thing in a backup, by their place in the zip.
    fn inside(zip: &Zip, key: &str) -> Vec<usize> {
        let folder = format!("{key}/");
        (0..zip.len()).filter(|&i| zip.name_for_index(i).and_then(Result::ok).is_some_and(|n| n == key || n.starts_with(&folder))).collect()
    }

    /// Whether every one of these reads back as it was written (the zip keeps a checksum of each).
    fn reads(zip: &mut Zip, which: &[usize]) -> bool {
        !which.is_empty()
            && which.iter().all(|&i| {
                zip.by_index(i).is_ok_and(|f| {
                    let size = f.size();
                    copy_entry(f, &mut std::io::sink(), size, "backup entry").is_ok()
                })
            })
    }

    /// The newest good copy of a thing: the backup it's in and what it was copied from. One gone bad
    /// inside its zip is looked for in the backups before it.
    fn copy_of<'a>(kept: &'a [Made], key: &str) -> Option<(&'a Path, Copied)> {
        kept.iter().rev().find_map(|m| {
            let c = m.note.things.get(key)?;
            let mut zip = Zip::new(fs::File::open(&m.path).ok()?).ok()?;
            let which = inside(&zip, key);
            reads(&mut zip, &which).then(|| (m.path.as_path(), c.clone()))
        })
    }

    /// Takes a thing over into a new backup from the newest one that has a good copy of it, as it's
    /// packed there. Nothing when none does.
    fn carry(kept: &[Made], key: &str, zip: &mut zip::ZipWriter<fs::File>, note: &mut Note) -> Result<(), String> {
        let Some((from, copied)) = copy_of(kept, key) else { return Ok(()) };
        let mut old = Zip::new(fs::File::open(from).map_err(io)?).map_err(io)?;
        for i in inside(&old, key) {
            zip.raw_copy_file(old.by_index_raw(i).map_err(io)?).map_err(io)?;
        }
        note.things.insert(key.to_string(), copied);
        Ok(())
    }

    fn stamp_file(path: &Path) -> Option<String> {
        let m = fs::metadata(path).ok()?;
        let at = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis();
        Some(format!("{}:{at}", m.len()))
    }

    /// A story's files as they are now. What's written to its world waits in world.db-wal, so that
    /// counts too while it holds anything.
    fn stamp_story(dir: &Path) -> String {
        let mut parts: Vec<String> = entries(dir, true, false)
            .unwrap_or_default()
            .iter()
            .filter_map(|p| {
                let name = p.file_name()?.to_string_lossy().into_owned();
                let counts = story_file(&name) || name == "world.db" || (name == "world.db-wal" && fs::metadata(p).is_ok_and(|m| m.len() > 0));
                counts.then(|| format!("{name}={}", stamp_file(p).unwrap_or_default()))
            })
            .collect();
        parts.sort();
        parts.join(" ")
    }

    /// Closing WUPI leaves the last turns in world.db-wal, and whoever opens the world next moves
    /// them in. Done before a story is stamped, or a backup would itself change what it copied.
    fn settle(dir: &Path) {
        if fs::metadata(dir.join("world.db-wal")).is_ok_and(|m| m.len() > 0)
            && let Ok(c) = rusqlite::Connection::open_with_flags(
                dir.join("world.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
        {
            let _ = c.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get::<_, i64>(0));
        }
    }

    enum Health {
        Sound,
        /// It can't be read, and won't be on another try.
        Damaged(String),
        /// It can't be read right now (another program has it open).
        Busy(String),
    }

    fn health(dir: &Path) -> Health {
        match fs::read(dir.join("chat.json")) {
            Err(e) => return Health::Busy(e.to_string()),
            Ok(b) if id_of(&b).is_none() => return Health::Damaged("its chat is damaged".into()),
            Ok(_) => {}
        }
        let db = dir.join("world.db");
        if !db.is_file() {
            return Health::Sound;
        }
        match crate::world::check_save(&db) {
            Ok(()) => Health::Sound,
            // Whole, only not for this WUPI.
            Err(e) if e.contains("newer WUPI") => Health::Sound,
            Err(e)
                if e.contains("world is damaged") && !crate::world::is_busy(&e) && !e.contains("disk I/O error") && !e.contains("unable to open") =>
            {
                Health::Damaged(e)
            }
            Err(e) => Health::Busy(e),
        }
    }

    /// A story that can't be read and has a good copy in a backup, as Saves lists it.
    #[derive(Serialize, Clone, PartialEq, Debug)]
    #[serde(rename_all = "camelCase")]
    pub struct Damaged {
        id: String,
        card_id: String,
        player_id: Option<String>,
        /// When the copy was made.
        copied_at: i64,
    }

    /// A story's files out of a backup.
    fn take(zip: &Path, key: &str) -> Option<StoryFiles> {
        let mut zip = Zip::new(fs::File::open(zip).ok()?).ok()?;
        let mut files = Vec::new();
        for i in inside(&zip, key) {
            let f = zip.by_index(i).ok()?;
            let name = f.name().ok()?.strip_prefix(key)?.strip_prefix('/')?.to_string();
            if Path::new(&name).file_name()?.to_str()? != name || (!story_file(&name) && name != "world.db") {
                return None;
            }
            let mut bytes = Vec::new();
            let size = f.size();
            copy_entry(f, &mut bytes, size, &name).ok()?;
            files.push((name, bytes));
        }
        let id = id_of(&files.iter().find(|(n, _)| n == "chat.json")?.1)?;
        let folder = crate::narration::engine::story_id(&id);
        (format!("Saves/{folder}") == key).then_some(StoryFiles { folder, id, files })
    }

    fn damaged(kept: &[Made], key: &str) -> Option<Damaged> {
        let (zip, copied) = copy_of(kept, key)?;
        let mut zip = Zip::new(fs::File::open(zip).ok()?).ok()?;
        let chat: Value = serde_json::from_reader(zip.by_name(&format!("{key}/chat.json")).ok()?).ok()?;
        let text = |k: &str| chat[k].as_str().map(str::to_string);
        Some(Damaged { id: text("id")?, card_id: text("cardId").unwrap_or_default(), player_id: text("playerId"), copied_at: copied.at })
    }

    /// Inputs for a scheduled backup pass.
    struct Now<'a> {
        at: i64,
        version: &'a str,
        /// Whether a new backup may be made. Without it stories are only checked.
        make: bool,
        /// Free space on the disk; 0 when it isn't known.
        free: u64,
        /// The player asked for something that needs the backups: this gives way.
        stop: &'a dyn Fn() -> bool,
    }

    const STOPPED: &str = "put off";

    /// Whether a new backup is due, going by the ones there are.
    fn due(kept: &[Made], now: &Now) -> bool {
        kept.last().is_none_or(|m| m.note.version != now.version) || !kept.iter().any(|m| (0..APART).contains(&(now.at - m.note.at)))
    }

    /// Checks what changed since the newest backup and, when one is due, makes the next. Returns the
    /// new backup, and the stories that can't be read but have a good copy.
    fn pass(data: &Path, dir: &Path, now: &Now) -> Result<(Option<PathBuf>, Vec<Damaged>), String> {
        let kept = made(dir);
        let last = kept.last();
        let was = |key: &str| last.and_then(|m| m.note.things.get(key));
        let halt = || if (now.stop)() { Err(STOPPED.to_string()) } else { Ok(()) };

        // What to copy, with its stamp, and what to take over from an earlier backup.
        let mut fresh: Vec<(String, PathBuf, String)> = Vec::new();
        let mut same: Vec<String> = Vec::new();
        let mut hurt = Vec::new();
        let mut size = 0;
        for kind in LIBRARY {
            for f in json_files(&data.join(kind))? {
                let Some(name) = f.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
                let key = format!("{kind}/{name}");
                let stamp = stamp_file(&f).unwrap_or_default();
                if was(&key).is_some_and(|c| c.stamp == stamp) || fs::read(&f).ok().and_then(|b| id_of(&b)).is_none() {
                    same.push(key);
                } else {
                    size += fs::metadata(&f).map_or(0, |m| m.len());
                    fresh.push((key, f, stamp));
                }
            }
        }
        for story in entries(&data.join("Saves"), true, true)? {
            halt()?;
            let Some(name) = story.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            if !story.join("chat.json").is_file() {
                continue;
            }
            let key = format!("Saves/{name}");
            settle(&story);
            let stamp = stamp_story(&story);
            if was(&key).is_some_and(|c| c.stamp == stamp) {
                same.push(key);
                continue;
            }
            match health(&story) {
                Health::Sound => {
                    size += entries(&story, true, false)?.iter().filter_map(|f| fs::metadata(f).ok()).map(|m| m.len()).sum::<u64>();
                    fresh.push((key, story, stamp));
                }
                Health::Damaged(why) => {
                    let copy = damaged(&kept, &key);
                    crate::logs::line(&format!(
                        "[backup] the story in {name} can't be read: {why}; {}",
                        if copy.is_some() { "a backup has a good copy" } else { "no automatic backup has a copy" }
                    ));
                    hurt.extend(copy);
                    same.push(key);
                }
                Health::Busy(why) => {
                    crate::logs::line(&format!("[backup] the story in {name} can't be read right now: {why}"));
                    same.push(key);
                }
            }
        }
        if fresh.is_empty() || !now.make || !due(&kept, now) {
            return Ok((None, hurt));
        }
        // The copy of each world, the zip they go in, and what the last one holds already.
        let needs = size * 2 + last.map_or(0, |m| m.bytes) + SPARE;
        if now.free > 0 && now.free < needs {
            return Err(format!("not enough free disk space ({} MB needed)", needs / 1_048_576));
        }

        fs::create_dir_all(dir).map_err(io)?;
        let day = chrono::DateTime::from_timestamp_millis(now.at).unwrap_or_default().with_timezone(&chrono::Local).format("%Y-%m-%d").to_string();
        let path = (1..)
            .map(|n| dir.join(if n == 1 { format!("WUPI {day}.zip") } else { format!("WUPI {day} {n}.zip") }))
            .find(|p| !p.exists())
            .expect("a free name");
        let part = path.with_extension("zip.part");
        let written = (|| {
            let mut zip = zip::ZipWriter::new(fs::File::create(&part).map_err(io)?);
            let mut note = Note { n: last.map_or(1, |m| m.note.n + 1), at: now.at, version: now.version.into(), things: BTreeMap::new() };
            for key in &same {
                halt()?;
                carry(&kept, key, &mut zip, &mut note)?;
            }
            let scratch = data.join("Cache");
            fs::create_dir_all(&scratch).map_err(io)?;
            for (key, from, stamp) in &fresh {
                halt()?;
                if from.is_file() {
                    put(&mut zip, key, &fs::read(from).map_err(io)?)?;
                    note.things.insert(key.clone(), Copied { stamp: stamp.clone(), at: now.at });
                    continue;
                }
                // Played while it was being copied: once more, so its chat and its world agree.
                let mut stamp = stamp.clone();
                let mut staged = stage(from, &scratch);
                for _ in 0..2 {
                    let after = stamp_story(from);
                    if after == stamp {
                        break;
                    }
                    stamp = after;
                    staged = stage(from, &scratch);
                }
                let staged = match staged {
                    Ok(s) => s,
                    // Deleted a moment ago.
                    Err(_) if !from.join("chat.json").is_file() => continue,
                    // In use: its last copy stands until the next backup.
                    Err(e) => {
                        crate::logs::line(&format!("[backup] {key} wasn't copied this time: {e}"));
                        carry(&kept, key, &mut zip, &mut note)?;
                        continue;
                    }
                };
                staged.write(&mut zip, key)?;
                note.things.insert(key.clone(), Copied { stamp, at: now.at });
            }
            put(&mut zip, NOTE, &serde_json::to_vec(&note).map_err(io)?)?;
            let file = zip.finish().map_err(io)?;
            file.sync_all().map_err(io)?;
            drop(file);
            halt()?;
            // Read back whole before it counts, and before any other goes.
            let mut zip = Zip::new(fs::File::open(&part).map_err(io)?).map_err(io)?;
            let all: Vec<usize> = (0..zip.len()).collect();
            if !reads(&mut zip, &all) {
                return Err("the new backup didn't read back as it was written".into());
            }
            drop(zip);
            fs::rename(&part, &path).map_err(io)
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        for old in &kept[..(kept.len() + 1).saturating_sub(KEEP)] {
            if let Err(e) = fs::remove_file(&old.path) {
                crate::logs::line(&format!("[backup] couldn't remove {}: {e}", old.path.display()));
            }
        }
        Ok((Some(path), hurt))
    }

    /// What a backup cut off by WUPI closing left behind.
    fn sweep(data: &Path, dir: &Path) {
        let left = |dir: &Path, is: &dyn Fn(&str) -> bool| {
            for f in entries(dir, true, false).unwrap_or_default() {
                if f.file_name().is_some_and(|n| is(&n.to_string_lossy())) {
                    let _ = fs::remove_file(f);
                }
            }
        };
        left(dir, &|n| n.starts_with("WUPI ") && n.ends_with(".zip.part"));
        left(&data.join("Cache"), &|n| n.starts_with("backup-") && n.contains(".db"));
    }

    /// Held by whatever is making or bringing back a backup.
    static WORKING: Mutex<()> = Mutex::new(());
    /// How many things the player asked for are waiting on it.
    static WAITING: AtomicUsize = AtomicUsize::new(0);
    /// The stories the last pass couldn't read.
    static HURT: Mutex<Vec<Damaged>> = Mutex::new(Vec::new());

    /// Runs what the player asked for with no automatic backup going on: one under way gives way.
    pub(super) fn ahead<R>(f: impl FnOnce() -> R) -> R {
        WAITING.fetch_add(1, Ordering::SeqCst);
        let _g = WORKING.lock().unwrap_or_else(|e| e.into_inner());
        WAITING.fetch_sub(1, Ordering::SeqCst);
        f()
    }

    fn folder_of() -> PathBuf {
        paths::backups().join("Automatic")
    }

    /// Whether Settings leaves them on, as they are until they're switched off.
    fn wanted(data: &Path) -> bool {
        let saved = crate::storage::settings::APP.read(data);
        saved.and_then(|v| v["autoBackup"].as_bool()).unwrap_or(true)
    }

    /// Windows gives this thread the disk and the processor only when nothing else wants them, so
    /// neither the AI loading nor a turn waits for a backup.
    #[cfg(windows)]
    fn out_of_the_way() {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
        // SAFETY: the handle is this thread's own, and needs no closing.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    }
    #[cfg(not(windows))]
    fn out_of_the_way() {}

    /// Keeps the automatic backups for as long as WUPI runs: a look at launch, then one now and then
    /// for a WUPI left open for days.
    pub fn keep(app: AppHandle) {
        let started = std::thread::Builder::new().name("backups".into()).spawn(move || {
            out_of_the_way();
            let (data, dir) = (paths::data(), folder_of());
            {
                let _g = WORKING.lock().unwrap_or_else(|e| e.into_inner());
                sweep(&data, &dir);
            }
            let mut first = true;
            loop {
                let minutes = match look(&app, &data, &dir, first) {
                    true => {
                        first = false;
                        60
                    }
                    false => 5,
                };
                std::thread::sleep(Duration::from_secs(minutes * 60));
            }
        });
        if let Err(e) = started {
            crate::logs::line(&format!("[backup] no automatic backups this time: {e}"));
        }
    }

    /// One pass. False when it was put off: a turn is being written, or the player wants the backups.
    fn look(app: &AppHandle, data: &Path, dir: &Path, first: bool) -> bool {
        let playing = || app.try_state::<AiState>().and_then(|s| s.get().ok()).is_some_and(|ai| ai.writing());
        let Ok(_g) = WORKING.try_lock() else { return false };
        let now = Now {
            at: chrono::Utc::now().timestamp_millis(),
            version: env!("CARGO_PKG_VERSION"),
            make: wanted(data),
            free: crate::setup::free_space(paths::root()),
            stop: &|| WAITING.load(Ordering::SeqCst) > 0 || playing(),
        };
        // After the first look, stories are only read again when a backup of them is due.
        if !first && (!now.make || !due(&made(dir), &now)) {
            return true;
        }
        let began = std::time::Instant::now();
        match pass(data, dir, &now) {
            Ok((made, hurt)) => {
                if let Some(path) = made {
                    crate::logs::line(&format!("[backup] made {} on its own in {} ms", path.display(), began.elapsed().as_millis()));
                }
                *HURT.lock().unwrap_or_else(|e| e.into_inner()) = hurt;
                let _ = app.emit("backup-checked", ());
                true
            }
            Err(e) if e == STOPPED => false,
            Err(e) => {
                crate::logs::line(&format!("[backup] no automatic backup: {e}"));
                true
            }
        }
    }

    /// The automatic backups, for Settings > Storage.
    #[derive(Serialize)]
    pub struct Status {
        /// When the newest was made.
        last: Option<i64>,
        bytes: u64,
    }

    #[tauri::command]
    pub async fn app_backup_status() -> Result<Status, String> {
        tauri::async_runtime::spawn_blocking(|| {
            let kept = made(&folder_of());
            Status { last: kept.last().map(|m| m.note.at), bytes: kept.iter().map(|m| m.bytes).sum() }
        })
        .await
        .map_err(io)
    }

    /// The stories that can't be read and have a good copy.
    #[tauri::command]
    pub async fn app_backup_damaged() -> Vec<Damaged> {
        let saves = paths::data().join("Saves");
        let hurt = HURT.lock().unwrap_or_else(|e| e.into_inner()).clone();
        // One put in the bin since is there on purpose.
        hurt.into_iter().filter(|d| saves.join(crate::narration::engine::story_id(&d.id)).join("chat.json").is_file()).collect()
    }

    /// Puts a story's newest good copy in place of the one that can't be read, which is kept in
    /// Backups\Damaged.
    #[tauri::command]
    pub async fn app_backup_story(ai: State<'_, AiState>, id: String) -> Result<(), String> {
        let running = ai.get().ok();
        if let Some(running) = &running {
            running.release_story(&id).await;
        }
        let story = id.clone();
        let done = tauri::async_runtime::spawn_blocking(move || {
            ahead(|| crate::library::alone(|| swap(&paths::data(), &folder_of(), &paths::backups().join("Damaged"), &story)))
        })
        .await;
        if let Some(running) = &running {
            running.reopen_story(&id);
        }
        done.map_err(io)??;
        HURT.lock().unwrap_or_else(|e| e.into_inner()).retain(|d| d.id != id);
        crate::logs::line(&format!("[backup] the story {id} is back from its last good copy"));
        Ok(())
    }

    fn swap(data: &Path, dir: &Path, aside: &Path, id: &str) -> Result<(), String> {
        let folder = crate::narration::engine::story_id(id);
        let key = format!("Saves/{folder}");
        let kept = made(dir);
        let story = copy_of(&kept, &key)
            .and_then(|(zip, _)| take(zip, &key))
            .filter(|s| s.id == id)
            .ok_or("no backup has a good copy of that story anymore")?;
        fs::create_dir_all(aside).map_err(io)?;
        let place =
            (1..).map(|n| aside.join(if n == 1 { folder.clone() } else { format!("{folder} {n}") })).find(|p| !p.exists()).expect("a free name");
        bring_back(data, &story, Some(&place))?;
        let _ = fs::remove_dir(workshop(data));
        Ok(())
    }
}
