//! The library as plain files in the WUPI folder's Data (folder.rs), one JSON file each:
//!
//! ```text
//! Data\
//!   Cards\Harrowmere.json      a card, named after it
//!   Codex\The Old Faith.json   a Codex
//!   Player\Wren.json           a Player Card
//!   Saves\<story>\chat.json    a story's chat, beside its world.db and state.json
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
        // The story's world and notes go with it (ai_story_delete); the folder goes once it's empty.
        let dir = kind.dir(data).join(story(id));
        gone(fs::remove_file(dir.join("chat.json")))?;
        let _ = fs::remove_dir(&dir);
        return Ok(());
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

    fn temp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("wupi-store-{}", std::process::id())).join(format!("{:?}", std::time::Instant::now()).replace(['{', '}', ' ', ':', '.'], ""));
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
        assert!(data.join("Saves/c-1/world.db").exists(), "the world is the engine's to remove");
        assert!(list_in(&data, Kind::Chats).is_empty());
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
