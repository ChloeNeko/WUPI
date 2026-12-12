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

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, State};

use crate::ai::AiState;
use crate::folder;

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
    !n.starts_with("world.db") && !n.ends_with(".tmp")
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json"))).collect())
        .unwrap_or_default()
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
    let path = tauri::async_runtime::spawn_blocking(move || write_backup(&data, &dir)).await.map_err(io)??;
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

fn write_zip(data: &Path, to: &Path) -> Result<(), String> {
    let mut zip = zip::ZipWriter::new(fs::File::create(to).map_err(io)?);
    let add = |zip: &mut zip::ZipWriter<fs::File>, name: &str, bytes: &[u8]| -> Result<(), String> {
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(bytes.len() as u64 >= u32::MAX as u64);
        zip.start_file(name, options).map_err(io)?;
        zip.write_all(bytes).map_err(io)
    };
    for kind in LIBRARY {
        for f in json_files(&data.join(kind)) {
            let Some(name) = f.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            add(&mut zip, &format!("{kind}/{name}"), &fs::read(&f).map_err(io)?)?;
        }
    }
    let saves = data.join("Saves");
    let stories: Vec<PathBuf> = fs::read_dir(&saves).map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|d| d.is_dir()).collect()).unwrap_or_default();
    // Each world is copied whole through SQLite, so one being written right now still comes out
    // complete. The copy waits in the cache folder, which is safe to lose.
    let scratch = data.join("Cache");
    fs::create_dir_all(&scratch).map_err(io)?;
    crate::world::memory::register_vec();
    for story in stories {
        let Some(folder_name) = story.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if !story.join("chat.json").is_file() {
            continue;
        }
        let files: Vec<PathBuf> = fs::read_dir(&story).map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_file()).collect()).unwrap_or_default();
        for f in files {
            let Some(name) = f.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            if story_file(&name) {
                add(&mut zip, &format!("Saves/{folder_name}/{name}"), &fs::read(&f).map_err(io)?)?;
            }
        }
        let db = story.join("world.db");
        if db.is_file() {
            let copy = scratch.join(format!("backup-{folder_name}.db"));
            let _ = fs::remove_file(&copy);
            let made = (|| -> Result<Vec<u8>, String> {
                let c = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(io)?;
                c.busy_timeout(Duration::from_secs(10)).map_err(io)?;
                c.execute("VACUUM INTO ?1", [copy.to_string_lossy().into_owned()]).map_err(io)?;
                drop(c);
                fs::read(&copy).map_err(io)
            })();
            let _ = fs::remove_file(&copy);
            let bytes = made.map_err(|e| format!("couldn't copy the world of the story in {folder_name}: {e}"))?;
            add(&mut zip, &format!("Saves/{folder_name}/world.db"), &bytes)?;
        }
    }
    zip.finish().map_err(io)?;
    Ok(())
}

/* Bringing one back */

/// What was brought back.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Restored {
    /// An older backup, the library as one JSON file: the page reads it back itself.
    Json { text: String },
    Zip { cards: usize, codex: usize, players: usize, stories: usize, skipped: usize },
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
    // Stories about to be replaced: the engine lets go of them first.
    if let Ok(running) = ai.get() {
        for s in &backup.stories {
            running.release_story(&s.id).await;
        }
    }
    let data = folder::data();
    let restored = tauri::async_runtime::spawn_blocking(move || apply(&data, backup)).await.map_err(io)?;
    if let Restored::Zip { cards, codex, players, stories, skipped } = &restored {
        crate::logs::line(&format!(
            "[backup] brought back {} from {}: {cards} card(s), {codex} Codex, {players} Player Card(s), {stories} stor{}{}",
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
            if *stories == 1 { "y" } else { "ies" },
            if *skipped > 0 { format!(", {skipped} skipped (their files were in use)") } else { String::new() }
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
            let mut bytes = Vec::with_capacity(size as usize);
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

/// Writes a file whole or not at all.
fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("restore.tmp");
    fs::File::create(&tmp)?.write_all(bytes)?;
    fs::rename(&tmp, path)
}

fn apply(data: &Path, backup: Backup) -> Restored {
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    for kind in LIBRARY {
        let dir = data.join(kind);
        let files: Vec<&LibraryFile> = backup.library.iter().filter(|f| f.kind == kind).collect();
        if files.is_empty() || fs::create_dir_all(&dir).is_err() {
            continue;
        }
        // What's there now, by id: the file of each one the backup replaces goes first.
        let mut here: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for p in json_files(&dir) {
            if let Some(id) = fs::read(&p).ok().and_then(|b| id_of(&b)) {
                here.entry(id).or_default().push(p);
            }
        }
        for f in files {
            for old in here.remove(&f.id).unwrap_or_default() {
                let _ = fs::remove_file(old);
            }
            // Its own name, unless something else has it now: then "Name 2.json" and on.
            let stem = Path::new(&f.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Untitled".into());
            let mut target = dir.join(&f.name);
            for n in 2.. {
                if !target.exists() {
                    break;
                }
                target = dir.join(format!("{stem} {n}.json"));
            }
            if write(&target, &f.bytes).is_ok() {
                *counts.entry(kind).or_default() += 1;
            }
        }
    }
    let saves = data.join("Saves");
    let (mut stories, mut skipped) = (0, 0);
    for s in &backup.stories {
        let dir = saves.join(&s.folder);
        if clear_story(&dir) && fs::create_dir_all(&dir).is_ok() && s.files.iter().all(|(name, bytes)| write(&dir.join(name), bytes).is_ok()) {
            stories += 1;
        } else {
            skipped += 1;
        }
    }
    Restored::Zip {
        cards: counts.get("Cards").copied().unwrap_or(0),
        codex: counts.get("Codex").copied().unwrap_or(0),
        players: counts.get("Player").copied().unwrap_or(0),
        stories,
        skipped,
    }
}

/// Empties a story's folder for the files coming back. A job that was mid call when the engine
/// let go of the story can hold its world a few moments longer, so this keeps trying briefly.
/// False when something is still in use.
fn clear_story(dir: &Path) -> bool {
    if !dir.exists() {
        return true;
    }
    for _ in 0..20 {
        let left = fs::read_dir(dir)
            .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_file()).filter(|p| fs::remove_file(p).is_err()).count())
            .unwrap_or(0);
        if left == 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("wupi-backup-{}-{}", std::process::id(), chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)));
        fs::create_dir_all(&d).unwrap();
        d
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
        let path = write_backup(&data, &out).unwrap();
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("WUPI Backup "));

        // Meanwhile: the card is renamed, a new card made, and the story moves on.
        fs::remove_file(data.join("Cards/Harrowmere.json")).unwrap();
        fs::write(data.join("Cards/Salt Road.json"), r#"{ "id": "c1", "name": "Salt Road" }"#).unwrap();
        fs::write(data.join("Cards/Other.json"), r#"{ "id": "c2", "name": "Other" }"#).unwrap();
        fs::write(story.join("chat.json"), r#"{ "id": "s-1", "messages": [1] }"#).unwrap();

        let b = read_backup(&path).unwrap();
        assert_eq!((b.library.len(), b.stories.len()), (1, 1));
        let Restored::Zip { cards, stories, skipped, .. } = apply(&data, b) else { panic!() };
        assert_eq!((cards, stories, skipped), (1, 1, 0));
        assert!(data.join("Cards/Harrowmere.json").is_file() && !data.join("Cards/Salt Road.json").exists(), "the same card, back as it was");
        assert!(data.join("Cards/Other.json").is_file(), "what the backup doesn't have stays");
        assert!(fs::read_to_string(story.join("chat.json")).unwrap().contains("[]"));
        assert!(story.join("world.db").is_file());
        let _ = (fs::remove_dir_all(&data), fs::remove_dir_all(&out));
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
