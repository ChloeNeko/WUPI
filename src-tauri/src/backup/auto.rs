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
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};

use super::{bring_back, entries, id_of, io, json_files, put, stage, story_file, workshop, StoryFiles, LIBRARY};
use crate::ai::AiState;
use crate::folder;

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
    !which.is_empty() && which.iter().all(|&i| zip.by_index(i).is_ok_and(|mut f| std::io::copy(&mut f, &mut std::io::sink()).is_ok()))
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
        && let Ok(c) = rusqlite::Connection::open_with_flags(dir.join("world.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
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
        Err(e) if e.contains("world is damaged") && !crate::world::is_busy(&e) && !e.contains("disk I/O error") && !e.contains("unable to open") => Health::Damaged(e),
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
        let mut f = zip.by_index(i).ok()?;
        let name = f.name().ok()?.strip_prefix(key)?.strip_prefix('/')?.to_string();
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes).ok()?;
        files.push((name, bytes));
    }
    let id = id_of(&files.iter().find(|(n, _)| n == "chat.json")?.1)?;
    let folder = crate::ai::engine::story_id(&id);
    (format!("Saves/{folder}") == key).then_some(StoryFiles { folder, id, files })
}

fn damaged(kept: &[Made], key: &str) -> Option<Damaged> {
    let (zip, copied) = copy_of(kept, key)?;
    let mut zip = Zip::new(fs::File::open(zip).ok()?).ok()?;
    let chat: Value = serde_json::from_reader(zip.by_name(&format!("{key}/chat.json")).ok()?).ok()?;
    let text = |k: &str| chat[k].as_str().map(str::to_string);
    Some(Damaged { id: text("id")?, card_id: text("cardId").unwrap_or_default(), player_id: text("playerId"), copied_at: copied.at })
}

/// What a pass goes by, apart from the folders: all of it given, so tests can say when it is.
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
                crate::logs::line(&format!("[backup] the story in {name} can't be read: {why}; {}", if copy.is_some() { "a backup has a good copy" } else { "no automatic backup has a copy" }));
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
    let path = (1..).map(|n| dir.join(if n == 1 { format!("WUPI {day}.zip") } else { format!("WUPI {day} {n}.zip") })).find(|p| !p.exists()).expect("a free name");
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
    folder::backups().join("Automatic")
}

/// Whether Settings leaves them on, as they are until they're switched off.
fn wanted(data: &Path) -> bool {
    let saved = fs::read(data.join("Settings").join("preferences.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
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
        let (data, dir) = (folder::data(), folder_of());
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
        free: crate::setup::free_space(folder::root()),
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
    let saves = folder::data().join("Saves");
    let hurt = HURT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // One put in the bin since is there on purpose.
    hurt.into_iter().filter(|d| saves.join(crate::ai::engine::story_id(&d.id)).join("chat.json").is_file()).collect()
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
    let done = tauri::async_runtime::spawn_blocking(move || ahead(|| crate::store::alone(|| swap(&folder::data(), &folder_of(), &folder::backups().join("Damaged"), &story)))).await;
    if let Some(running) = &running {
        running.reopen_story(&id);
    }
    done.map_err(io)??;
    HURT.lock().unwrap_or_else(|e| e.into_inner()).retain(|d| d.id != id);
    crate::logs::line(&format!("[backup] the story {id} is back from its last good copy"));
    Ok(())
}

fn swap(data: &Path, dir: &Path, aside: &Path, id: &str) -> Result<(), String> {
    let folder = crate::ai::engine::story_id(id);
    let key = format!("Saves/{folder}");
    let kept = made(dir);
    let story = copy_of(&kept, &key).and_then(|(zip, _)| take(zip, &key)).filter(|s| s.id == id).ok_or("no backup has a good copy of that story anymore")?;
    fs::create_dir_all(aside).map_err(io)?;
    let place = (1..).map(|n| aside.join(if n == 1 { folder.clone() } else { format!("{folder} {n}") })).find(|p| !p.exists()).expect("a free name");
    bring_back(data, &story, Some(&place))?;
    let _ = fs::remove_dir(workshop(data));
    Ok(())
}

#[cfg(test)]
mod tests;
