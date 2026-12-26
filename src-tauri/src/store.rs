//! The library as plain files in the WUPI folder's Data (folder.rs), one JSON file each:
//!
//! ```text
//! Data\
//!   Cards\Harrowmere.json      a card, named after it
//!   Codex\The Old Faith.json   a Codex
//!   Player\Wren.json           a Player Card
//!   Saves\<story>\chat.json    a story's chat, beside its world.db and state.json
//!                              (deleted.json instead while the story is in the bin)
//!   Settings\preferences.json  Settings, as the app keeps them
//! ```
//!
//! Every file carries its own id, so a file can be renamed or copied by hand. A card that is
//! renamed in the app moves to its new name; two with one name become "Name.json" and
//! "Name 2.json". Writes go to a temporary file first, so a file is never left half written.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use serde_json::Value;

use crate::folder;

/// What the frontend keeps: "cards", "codex", "players" or "chats".
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Cards,
    Codex,
    Players,
    Chats,
}

impl Kind {
    fn parse(s: &str) -> Result<Kind, String> {
        Ok(match s {
            "cards" => Kind::Cards,
            "codex" => Kind::Codex,
            "players" => Kind::Players,
            "chats" => Kind::Chats,
            _ => return Err(format!("unknown kind {s}")),
        })
    }
    fn dir(self, data: &Path) -> PathBuf {
        data.join(match self {
            Kind::Cards => "Cards",
            Kind::Codex => "Codex",
            Kind::Players => "Player",
            Kind::Chats => "Saves",
        })
    }
}

/// Where each item's file is, learned when the kind is listed: a renamed item's old file is
/// found and removed without reading the folder again.
static PLACES: Mutex<Option<HashMap<(Kind, String), PathBuf>>> = Mutex::new(None);

fn places<R>(f: impl FnOnce(&mut HashMap<(Kind, String), PathBuf>) -> R) -> R {
    let mut g = PLACES.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// A story's folder name (engine.rs story_id).
fn story(id: &str) -> String {
    crate::ai::engine::story_id(id)
}

/// A name made safe for a file: no characters Windows refuses, no dots or spaces at the ends,
/// not a reserved device name, and not too long.
fn file_name(name: &str) -> String {
    let mut s: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s = s.trim_matches(|c: char| c == '.' || c == ' ').chars().take(80).collect::<String>().trim_end().to_string();
    let upper = s.to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&upper.as_str())
        || ((upper.starts_with("COM") || upper.starts_with("LPT")) && upper.len() == 4 && upper.as_bytes()[3].is_ascii_digit());
    if s.is_empty() || reserved {
        s = "Untitled".into();
    }
    s
}

/// Saves a story's words (lib/storyText.ts) as a text file where the player picks. False when they
/// closed the window.
#[tauri::command]
pub async fn story_save_text(app: tauri::AppHandle, title: String, text: String) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let to = app.dialog().file().set_title("Save as Text File").add_filter("Text File", &["txt"]).set_file_name(format!("{}.txt", file_name(&title))).blocking_save_file();
        let Some(mut to) = to.and_then(|f| f.into_path().ok()) else { return Ok(false) };
        if to.extension().is_none() {
            to.set_extension("txt");
        }
        fs::write(&to, text.replace('\n', "\r\n")).map(|_| true)
    });
    picked.await.map_err(|e| e.to_string())?.map_err(|e| format!("The file couldn't be written: {e}"))
}

fn write(path: &Path, item: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(item).map_err(|e| e.to_string())?;
    folder::write_whole(path, text.as_bytes()).map_err(|e| e.to_string())
}

/// Held by whatever is changing the library's files: the page's saves wait while a backup is
/// being brought back, so none lands in a folder that's being swapped.
static CHANGING: Mutex<()> = Mutex::new(());

/// Runs `f` with nothing else changing the library.
pub fn alone<R>(f: impl FnOnce() -> R) -> R {
    let _g = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

fn read(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn id_of(v: &Value) -> Option<String> {
    v.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Every item of a kind, in no particular order. Files that aren't an item are left alone.
fn list_in(data: &Path, kind: Kind) -> Vec<Value> {
    let dir = kind.dir(data);
    let Ok(rd) = fs::read_dir(&dir) else { return Vec::new() };
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    for e in rd.filter_map(Result::ok) {
        let path = if kind == Kind::Chats { e.path().join("chat.json") } else { e.path() };
        if kind != Kind::Chats && path.extension().is_none_or(|x| !x.eq_ignore_ascii_case("json")) {
            continue;
        }
        let Some(v) = read(&path) else { continue };
        let Some(id) = id_of(&v) else { continue };
        // A file copied by hand carries the same id as the one it was copied from: one is kept.
        if seen.insert(id.clone(), ()).is_some() {
            continue;
        }
        places(|p| p.insert((kind, id), path));
        out.push(v);
    }
    out
}

/// Where an item goes: its story's folder for a chat, its name (made unique) for the rest.
fn target(data: &Path, kind: Kind, id: &str, item: &Value) -> PathBuf {
    let dir = kind.dir(data);
    if kind == Kind::Chats {
        return dir.join(story(id)).join("chat.json");
    }
    let current = places(|p| p.get(&(kind, id.to_string())).cloned());
    let base = file_name(item.get("name").and_then(Value::as_str).unwrap_or(""));
    for n in 1.. {
        let name = if n == 1 { format!("{base}.json") } else { format!("{base} {n}.json") };
        let path = dir.join(&name);
        // Free, or already this item's own file (the same name in another case counts too).
        let mine = current.as_ref().is_some_and(|c| folder::same(c, &path));
        let also_mine = || read(&path).and_then(|v| id_of(&v)).as_deref() == Some(id);
        if mine || !path.exists() || also_mine() {
            return path;
        }
    }
    unreachable!()
}

fn put_in(data: &Path, kind: Kind, item: &Value) -> Result<(), String> {
    let id = id_of(item).ok_or("the item has no id")?;
    let path = target(data, kind, &id, item);
    write(&path, item)?;
    let old = places(|p| p.insert((kind, id), path.clone()));
    if let Some(old) = old.filter(|o| !folder::same(o, &path)) {
        let _ = fs::remove_file(old);
    }
    Ok(())
}

fn delete_in(data: &Path, kind: Kind, id: &str) -> Result<(), String> {
    let path = places(|p| p.remove(&(kind, id.to_string())));
    if kind == Kind::Chats {
        return bin_in(data, id, chrono::Utc::now().timestamp_millis());
    }
    if let Some(p) = path && let Err(e) = gone(fs::remove_file(&p)) {
        // Still there: remembered, so the page's next try finds it again.
        places(|m| m.insert((kind, id.to_string()), p));
        return Err(e);
    }
    Ok(())
}

/// A file that's already gone counts as removed.
fn gone(r: std::io::Result<()>) -> Result<(), String> {
    match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/* The bin. A deleted story stays in its folder with its world and notes, its chat kept as
   deleted.json: without a chat.json nothing lists, opens or backs up the story. A folder with
   both is a story that never finished going in or coming out, and counts as not deleted. */

const CHAT: &str = "chat.json";
const DELETED: &str = "deleted.json";
/// How long a deleted story can be brought back, in days. Saves says it too (chats.tsx, BIN_DAYS).
const BIN_DAYS: i64 = 30;

/// A story in the bin, as Saves lists it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Binned {
    id: String,
    card_id: String,
    player_id: Option<String>,
    deleted_at: i64,
}

/// Whether the story in this folder is in the bin.
pub fn binned(dir: &Path) -> bool {
    dir.join(DELETED).is_file() && !dir.join(CHAT).is_file()
}

fn bin_in(data: &Path, id: &str, now: i64) -> Result<(), String> {
    let dir = Kind::Chats.dir(data).join(story(id));
    let chat = dir.join(CHAT);
    match read(&chat) {
        Some(mut v) if v.is_object() => {
            v["deletedAt"] = now.into();
            write(&dir.join(DELETED), &v)?;
            gone(fs::remove_file(&chat))
        }
        // Gone already. One that's there and can't be read now is never thrown away for it.
        _ if !chat.exists() => Ok(()),
        _ => Err(format!("{} can't be read", chat.display())),
    }
}

/// The stories in the bin, newest first. One that's been there past its time goes for good.
fn bin_list_in(data: &Path, now: i64) -> Vec<Binned> {
    let Ok(rd) = fs::read_dir(Kind::Chats.dir(data)) else { return Vec::new() };
    let mut out = Vec::new();
    for dir in rd.filter_map(Result::ok).map(|e| e.path()).filter(|d| binned(d)) {
        let Some(v) = read(&dir.join(DELETED)) else { continue };
        let (Some(id), Some(deleted_at)) = (id_of(&v), v["deletedAt"].as_i64()) else { continue };
        if now - deleted_at > BIN_DAYS * 86_400_000 {
            crate::logs::line(&format!("[saves] a story deleted over {BIN_DAYS} days ago is gone for good ({id})"));
            let _ = erase_dir(&dir);
            continue;
        }
        let text = |key: &str| v[key].as_str().map(str::to_string);
        out.push(Binned { id, card_id: text("cardId").unwrap_or_default(), player_id: text("playerId"), deleted_at });
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.deleted_at));
    out
}

/// Takes a story out of the bin. Returns its chat.
fn unbin_in(data: &Path, id: &str) -> Result<Value, String> {
    let dir = Kind::Chats.dir(data).join(story(id));
    if !binned(&dir) {
        return Err("That story isn't in the bin anymore.".into());
    }
    let mut chat = read(&dir.join(DELETED)).filter(|v| id_of(v).as_deref() == Some(id)).ok_or("That story's chat can't be read.")?;
    if let Some(o) = chat.as_object_mut() {
        o.remove("deletedAt");
    }
    write(&dir.join(CHAT), &chat)?;
    let _ = fs::remove_file(dir.join(DELETED));
    Ok(chat)
}

/// Removes a story's folder with everything in it. Its world goes first, so while something
/// still has that open nothing is removed; what marks the story as deleted goes last, so one that
/// couldn't be removed whole is still in the bin to try again.
fn erase_dir(dir: &Path) -> std::io::Result<()> {
    if let Err(e) = fs::remove_file(dir.join("world.db")) && e.kind() != std::io::ErrorKind::NotFound {
        return Err(e);
    }
    for e in fs::read_dir(dir)? {
        let path = e?.path();
        if path.file_name().is_some_and(|n| n == DELETED) {
            continue;
        }
        if path.is_dir() { fs::remove_dir_all(&path)? } else { fs::remove_file(&path)? }
    }
    fs::remove_dir_all(dir)
}

/// Removes a story in the bin for good. False while something still has its files open.
pub fn erase(dir: &Path) -> bool {
    alone(|| !dir.exists() || (binned(dir) && erase_dir(dir).is_ok()))
}

#[tauri::command]
pub async fn store_bin() -> Result<Vec<Binned>, String> {
    tauri::async_runtime::spawn_blocking(|| alone(|| bin_list_in(&folder::data(), chrono::Utc::now().timestamp_millis()))).await.map_err(|e| e.to_string())
}

/// Brings a deleted story back as it was, and lets the engine open it again.
#[tauri::command]
pub async fn store_restore(ai: tauri::State<'_, crate::ai::AiState>, id: String) -> Result<Value, String> {
    let chat = id.clone();
    let back = tauri::async_runtime::spawn_blocking(move || alone(|| unbin_in(&folder::data(), &id))).await.map_err(|e| e.to_string())??;
    if let Ok(ai) = ai.get() {
        ai.reopen_story(&chat);
    }
    Ok(back)
}

fn prefs_file(data: &Path) -> PathBuf {
    data.join("Settings").join("preferences.json")
}

#[tauri::command]
pub async fn store_list(kind: String) -> Result<Vec<Value>, String> {
    let kind = Kind::parse(&kind)?;
    tauri::async_runtime::spawn_blocking(move || list_in(&folder::data(), kind)).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn store_put(kind: String, item: Value) -> Result<(), String> {
    let kind = Kind::parse(&kind)?;
    tauri::async_runtime::spawn_blocking(move || alone(|| put_in(&folder::data(), kind, &item))).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn store_delete(kind: String, id: String) -> Result<(), String> {
    let kind = Kind::parse(&kind)?;
    tauri::async_runtime::spawn_blocking(move || alone(|| delete_in(&folder::data(), kind, &id))).await.map_err(|e| e.to_string())?
}

/// Settings as last saved, or nothing before they ever were.
#[tauri::command]
pub async fn store_prefs() -> Option<Value> {
    tauri::async_runtime::spawn_blocking(|| read(&prefs_file(&folder::data()))).await.ok().flatten()
}

/// Off the window's thread: Settings save on every change (a name as it's typed), and a disk
/// write there would stall the page. The frontend sends them one at a time, in order.
#[tauri::command]
pub async fn store_set_prefs(prefs: Value) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || write(&prefs_file(&folder::data()), &prefs)).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Each test's stories have ids of their own: where a file is kept is remembered by id.
    fn temp() -> PathBuf {
        // Counted, not timed: two tests can start on the same tick of the clock.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("wupi-store-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn cards_are_files_named_after_them() {
        let data = temp();
        let a = json!({ "id": "a", "name": "Harrowmere" });
        let b = json!({ "id": "b", "name": "Harrowmere" });
        put_in(&data, Kind::Cards, &a).unwrap();
        put_in(&data, Kind::Cards, &b).unwrap();
        assert!(data.join("Cards/Harrowmere.json").is_file());
        assert!(data.join("Cards/Harrowmere 2.json").is_file());
        // Saving again keeps its file; renaming moves it.
        put_in(&data, Kind::Cards, &a).unwrap();
        assert!(!data.join("Cards/Harrowmere 3.json").exists());
        put_in(&data, Kind::Cards, &json!({ "id": "a", "name": "The Salt Road?" })).unwrap();
        assert!(data.join("Cards/The Salt Road.json").is_file());
        assert!(!data.join("Cards/Harrowmere.json").exists());
        let mut ids: Vec<String> = list_in(&data, Kind::Cards).iter().filter_map(id_of).collect();
        ids.sort();
        assert_eq!(ids, ["a", "b"]);
        delete_in(&data, Kind::Cards, "b").unwrap();
        assert!(!data.join("Cards/Harrowmere 2.json").exists());
        assert_eq!(list_in(&data, Kind::Cards).len(), 1);
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn chats_live_in_their_story_folder() {
        let data = temp();
        put_in(&data, Kind::Chats, &json!({ "id": "c-1", "messages": [] })).unwrap();
        fs::write(data.join("Saves/c-1/world.db"), b"x").unwrap();
        assert!(data.join("Saves/c-1/chat.json").is_file());
        assert_eq!(list_in(&data, Kind::Chats).len(), 1);
        delete_in(&data, Kind::Chats, "c-1").unwrap();
        assert!(!data.join("Saves/c-1/chat.json").exists());
        assert!(data.join("Saves/c-1/world.db").exists(), "the world waits in the bin with it");
        assert!(list_in(&data, Kind::Chats).is_empty());
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn a_deleted_story_comes_back_as_it_was() {
        let data = temp();
        let chat = json!({ "id": "c-back", "cardId": "k", "playerId": null, "messages": [{ "id": "m", "versions": ["Hello."] }] });
        put_in(&data, Kind::Chats, &chat).unwrap();
        let dir = data.join("Saves/c-back");
        fs::write(dir.join("world.db"), b"x").unwrap();
        bin_in(&data, "c-back", 1000).unwrap();
        assert!(binned(&dir));
        // Deleting it again changes nothing.
        bin_in(&data, "c-back", 2000).unwrap();
        let bin = bin_list_in(&data, 3000);
        assert_eq!((bin.len(), bin[0].id.as_str(), bin[0].card_id.as_str(), bin[0].deleted_at), (1, "c-back", "k", 1000));
        assert_eq!(unbin_in(&data, "c-back").unwrap(), chat);
        assert_eq!(list_in(&data, Kind::Chats), [chat]);
        assert!(!binned(&dir) && dir.join("world.db").is_file() && bin_list_in(&data, 3000).is_empty());
        assert!(unbin_in(&data, "c-back").is_err(), "it's out already");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn a_story_cut_off_between_the_two_isnt_deleted() {
        let data = temp();
        put_in(&data, Kind::Chats, &json!({ "id": "c-cut", "messages": [1] })).unwrap();
        let dir = data.join("Saves/c-cut");
        fs::write(dir.join(DELETED), r#"{ "id": "c-cut", "messages": [], "deletedAt": 1 }"#).unwrap();
        // Long past its time, but the story is still being played.
        assert!(bin_list_in(&data, i64::MAX).is_empty());
        assert!(!erase(&dir), "only what's in the bin can be removed");
        assert_eq!(list_in(&data, Kind::Chats)[0]["messages"], json!([1]));
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn the_bin_empties_itself_after_its_days() {
        let data = temp();
        const DAY: i64 = 86_400_000;
        for (id, at) in [("old", 0), ("new", 10 * DAY)] {
            put_in(&data, Kind::Chats, &json!({ "id": id, "messages": [] })).unwrap();
            fs::write(data.join("Saves").join(id).join("world.db"), b"x").unwrap();
            bin_in(&data, id, at).unwrap();
        }
        assert_eq!(bin_list_in(&data, BIN_DAYS * DAY).len(), 2);
        let left = bin_list_in(&data, BIN_DAYS * DAY + 1);
        assert_eq!((left.len(), left[0].id.as_str()), (1, "new"));
        assert!(!data.join("Saves/old").exists());
        assert!(erase(&data.join("Saves/new")) && !data.join("Saves/new").exists());
        assert!(erase(&data.join("Saves/new")), "gone already");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn names_windows_refuses_are_made_safe() {
        assert_eq!(file_name("a/b:c?"), "a b c");
        assert_eq!(file_name("  ...  "), "Untitled");
        assert_eq!(file_name("con"), "Untitled");
        assert_eq!(file_name("COM1"), "Untitled");
        assert_eq!(file_name("Comet"), "Comet");
    }
}
