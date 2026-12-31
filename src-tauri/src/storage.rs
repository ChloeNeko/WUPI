//! Data paths, library entries, preferences and the recycle bin.

pub(crate) mod paths {
    //! The WUPI folder: everything WUPI keeps lives in it, and nowhere else on the PC (no AppData,
    //! no Documents). Only an update's installer passes through the system's temp folder.
    //!
    //! ```text
    //! WUPI\
    //!   WUPI.exe
    //!   Backups\   library backups (Settings > Storage)
    //!     Automatic\  the ones WUPI makes on its own (backup.rs)
    //!     Damaged\    a story that couldn't be read, once a good copy took its place
    //!   Data\      everything WUPI keeps as it runs (storage.rs):
    //!     Cache\     story caches and the app's browser cache, all safe to lose
    //!     Cards\     a file per card
    //!     Codex\     a file per Codex
    //!     Player\    a file per Player Card
    //!     Saves\     a folder per story: its chat, its world and the engine's notes
    //!     Restore\   only while a backup is being brought back (backup.rs)
    //!     Settings\  config.json, api.json and learned phrases when present
    //!   Engine\    llama.cpp (cuda, vulkan, cpu) and stable for image generation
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
        if let Ok(r) = std::env::var("WUPI_ROOT")
            && !r.trim().is_empty()
        {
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
        // Never truncate a pending save, even if two writers target the same file.
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (tmp, mut f) = loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let tmp = path.with_extension(format!("{}.{n}.tmp", std::process::id()));
            match fs::File::create_new(&tmp) {
                Ok(file) => break (tmp, file),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let written = (|| {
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
        let norm = |p: &Path| {
            p.canonicalize().unwrap_or_else(|_| p.components().collect()).to_string_lossy().to_lowercase().trim_end_matches(['\\', '/']).to_string()
        };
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
        // A separate install in Documents is not the old backups folder.
        let documents = paths
            .document_dir()
            .ok()
            .map(|d| d.join("WUPI"))
            .filter(|d| !d.join("WUPI.exe").exists() && !d.join("Data").is_dir() && !d.join("Engine").is_dir());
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
            moves.push((ai, data.join("Cache")));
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
        if let Some(r) = &roaming
            && fs::remove_dir_all(r.join("ai").join("examples")).is_ok()
        {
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
                if fixed != text && write_whole(&file, fixed.as_bytes()).is_ok() {
                    notes.push("[folder] the setup now points at the engine and models in the WUPI folder".into());
                }
            }
        }

        notes.extend(super::settings::migrate(&data));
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
}

/// App, engine and sampler settings share one document. API credentials stay separate.
pub(crate) mod settings {
    use serde_json::{Value, json};
    use std::{fs, io, path::Path, sync::Mutex};

    static WRITING: Mutex<()> = Mutex::new(());

    #[derive(Clone, Copy)]
    pub struct Section {
        key: &'static str,
        old: &'static str,
    }

    pub const APP: Section = Section { key: "app", old: "preferences.json" };
    pub const ENGINE: Section = Section { key: "engine", old: "setup.json" };
    pub const SAMPLER: Section = Section { key: "sampler", old: "local.json" };

    fn object(path: &Path) -> Result<Option<Value>, String> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) if v.is_object() => Ok(Some(v)),
            _ => Err(format!("{} is not a valid settings object", path.display())),
        }
    }

    fn write(path: &Path, config: &Value) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(config).map_err(|e| e.to_string())?;
        super::paths::write_whole(path, &bytes).map_err(|e| e.to_string())
    }

    impl Section {
        pub fn read(self, data: &Path) -> Option<Value> {
            let dir = data.join("Settings");
            if let Ok(Some(mut config)) = object(&dir.join("config.json"))
                && let Some(section) = config.get_mut(self.key)
            {
                return Some(section.take());
            }
            object(&dir.join(self.old)).ok().flatten()
        }

        pub fn save(self, data: &Path, value: Value) -> Result<(), String> {
            if !value.is_object() {
                return Err(format!("invalid {} settings", self.key));
            }
            // Preferences autosave while model downloads and sampler edits can finish.
            let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
            let path = data.join("Settings").join("config.json");
            let mut config = object(&path)?.unwrap_or_else(|| json!({}));
            config[self.key] = value;
            write(&path, &config)
        }
    }

    /// Runs before any readers start. Retire an old file only after its exact
    /// contents are in the committed config. Interrupted moves can be retried.
    pub fn migrate(data: &Path) -> Vec<String> {
        let dir = data.join("Settings");
        let path = dir.join("config.json");
        let mut config = match object(&path) {
            Ok(v) => v.unwrap_or_else(|| json!({})),
            Err(e) => return vec![format!("[settings] {e}, keeping the older files")],
        };
        let mut notes = Vec::new();
        let mut merged = Vec::new();
        let mut changed = false;
        for section in [APP, ENGINE, SAMPLER] {
            let old = dir.join(section.old);
            match object(&old) {
                Ok(Some(value)) => {
                    if let Some(current) = config.get(section.key) {
                        if *current != value {
                            notes.push(format!("[settings] kept conflicting {} alongside config.json", section.old));
                            continue;
                        }
                    } else {
                        config[section.key] = value;
                        changed = true;
                    }
                    merged.push(old);
                }
                Ok(None) => {}
                Err(e) => notes.push(format!("[settings] {e}")),
            }
        }
        if changed && let Err(e) = write(&path, &config) {
            notes.push(format!("[settings] couldn't merge settings: {e}"));
            return notes;
        }
        for old in merged {
            if let Err(e) = fs::remove_file(&old) {
                notes.push(format!("[settings] couldn't retire {}: {e}", old.display()));
            }
        }
        notes
    }
}

pub(crate) mod library {
    //! The library as plain files in the WUPI folder's Data (storage.rs), one JSON file each:
    //!
    //! ```text
    //! Data\
    //!   Cards\Harrowmere.json      a card, named after it
    //!   Codex\The Old Faith.json   a Codex
    //!   Player\Wren.json           a Player Card
    //!   Saves\<story>\chat.json    a story's chat, beside its world.db and state.json
    //!                              (deleted.json instead while the story is in the bin)
    //!   Settings\config.json  The app section stores the player's preferences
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

    use crate::paths;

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

    /// An empty folder name would point at the whole Saves directory.
    pub(crate) fn story_dir(data: &Path, id: &str) -> Result<PathBuf, String> {
        let folder = crate::narration::engine::story_id(id);
        if folder.is_empty() {
            return Err("the story has no usable id".into());
        }
        Ok(Kind::Chats.dir(data).join(folder))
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

    /// Saves a story's words (lib/story/storyText.ts) as a text file where the player picks. False when they
    /// closed the window.
    #[tauri::command]
    pub async fn story_save_text(app: tauri::AppHandle, title: String, text: String) -> Result<bool, String> {
        use tauri_plugin_dialog::DialogExt;
        let picked = tauri::async_runtime::spawn_blocking(move || {
            let to = app
                .dialog()
                .file()
                .set_title("Save as Text File")
                .add_filter("Text File", &["txt"])
                .set_file_name(format!("{}.txt", file_name(&title)))
                .blocking_save_file();
            let Some(mut to) = to.and_then(|f| f.into_path().ok()) else { return Ok(false) };
            if to.extension().is_none() {
                to.set_extension("txt");
            }
            fs::write(&to, text.replace('\n', "\r\n")).map(|_| true)
        });
        picked.await.map_err(|e| e.to_string())?.map_err(|e| format!("The file couldn't be written: {e}"))
    }

    fn write(path: &Path, item: &Value) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(item).map_err(|e| e.to_string())?;
        paths::write_whole(path, &bytes).map_err(|e| e.to_string())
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
        let mut seen = std::collections::HashSet::new();
        for e in rd.filter_map(Result::ok) {
            let path = if kind == Kind::Chats { e.path().join("chat.json") } else { e.path() };
            if kind != Kind::Chats && path.extension().is_none_or(|x| !x.eq_ignore_ascii_case("json")) {
                continue;
            }
            let Some(v) = read(&path) else { continue };
            let Some(id) = id_of(&v) else { continue };
            // A file copied by hand carries the same id as the one it was copied from: one is kept.
            if !seen.insert(id.clone()) {
                continue;
            }
            places(|p| p.insert((kind, id), path));
            out.push(v);
        }
        out
    }

    /// Where an item goes: its story's folder for a chat, its name (made unique) for the rest.
    fn target(data: &Path, kind: Kind, id: &str, item: &Value) -> Result<PathBuf, String> {
        if kind == Kind::Chats {
            return Ok(story_dir(data, id)?.join(CHAT));
        }
        let dir = kind.dir(data);
        let current = places(|p| p.get(&(kind, id.to_string())).cloned());
        let base = file_name(item.get("name").and_then(Value::as_str).unwrap_or(""));
        for n in 1.. {
            let name = if n == 1 { format!("{base}.json") } else { format!("{base} {n}.json") };
            let path = dir.join(&name);
            // Free, or already this item's own file (the same name in another case counts too).
            let mine = current.as_ref().is_some_and(|c| paths::same(c, &path));
            let also_mine = || read(&path).and_then(|v| id_of(&v)).as_deref() == Some(id);
            if mine || !path.exists() || also_mine() {
                return Ok(path);
            }
        }
        unreachable!()
    }

    fn put_in(data: &Path, kind: Kind, item: &Value) -> Result<(), String> {
        let id = id_of(item).ok_or("the item has no id")?;
        let path = target(data, kind, &id, item)?;
        write(&path, item)?;
        let old = places(|p| p.insert((kind, id), path.clone()));
        if let Some(old) = old.filter(|o| !paths::same(o, &path)) {
            let _ = fs::remove_file(old);
        }
        Ok(())
    }

    fn delete_in(data: &Path, kind: Kind, id: &str) -> Result<(), String> {
        let path = places(|p| p.remove(&(kind, id.to_string())));
        if kind == Kind::Chats {
            return bin_in(data, id, chrono::Utc::now().timestamp_millis());
        }
        if let Some(p) = path
            && let Err(e) = gone(fs::remove_file(&p))
        {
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
        let dir = story_dir(data, id)?;
        let chat = dir.join(CHAT);
        match read(&chat) {
            Some(mut v) if id_of(&v).as_deref() == Some(id) => {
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
            if now.saturating_sub(deleted_at) > BIN_DAYS * 86_400_000 {
                match erase_dir(&dir) {
                    Ok(()) => {
                        crate::logs::line(&format!("[saves] a story deleted over {BIN_DAYS} days ago is gone for good ({id})"));
                        continue;
                    }
                    Err(e) => crate::logs::line(&format!("[saves] still in the bin ({id}): {e}")),
                }
            }
            let text = |key: &str| v[key].as_str().map(str::to_string);
            out.push(Binned { id, card_id: text("cardId").unwrap_or_default(), player_id: text("playerId"), deleted_at });
        }
        out.sort_by_key(|b| std::cmp::Reverse(b.deleted_at));
        out
    }

    /// Takes a story out of the bin. Returns its chat.
    fn unbin_in(data: &Path, id: &str) -> Result<Value, String> {
        let dir = story_dir(data, id)?;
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
        if let Err(e) = fs::remove_file(dir.join("world.db"))
            && e.kind() != std::io::ErrorKind::NotFound
        {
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
    pub fn erase(dir: &Path, id: &str) -> Result<bool, String> {
        alone(|| {
            if !dir.try_exists().map_err(|e| e.to_string())? {
                return Ok(true);
            }
            if !binned(dir) || read(&dir.join(DELETED)).and_then(|v| id_of(&v)).as_deref() != Some(id) {
                return Err("the deleted story could not be verified".into());
            }
            Ok(erase_dir(dir).is_ok())
        })
    }

    #[tauri::command]
    pub async fn store_bin() -> Result<Vec<Binned>, String> {
        tauri::async_runtime::spawn_blocking(|| alone(|| bin_list_in(&paths::data(), chrono::Utc::now().timestamp_millis())))
            .await
            .map_err(|e| e.to_string())
    }

    /// Brings a deleted story back as it was, and lets the engine open it again.
    #[tauri::command]
    pub async fn store_restore(ai: tauri::State<'_, crate::narration::AiState>, id: String) -> Result<Value, String> {
        let chat = id.clone();
        let back = tauri::async_runtime::spawn_blocking(move || alone(|| unbin_in(&paths::data(), &id))).await.map_err(|e| e.to_string())??;
        if let Ok(ai) = ai.get() {
            ai.reopen_story(&chat);
        }
        Ok(back)
    }

    #[tauri::command]
    pub async fn store_list(kind: String) -> Result<Vec<Value>, String> {
        let kind = Kind::parse(&kind)?;
        tauri::async_runtime::spawn_blocking(move || list_in(&paths::data(), kind)).await.map_err(|e| e.to_string())
    }

    #[tauri::command]
    pub async fn store_put(kind: String, item: Value) -> Result<(), String> {
        let kind = Kind::parse(&kind)?;
        tauri::async_runtime::spawn_blocking(move || alone(|| put_in(&paths::data(), kind, &item))).await.map_err(|e| e.to_string())?
    }

    #[tauri::command]
    pub async fn store_delete(kind: String, id: String) -> Result<(), String> {
        let kind = Kind::parse(&kind)?;
        tauri::async_runtime::spawn_blocking(move || alone(|| delete_in(&paths::data(), kind, &id))).await.map_err(|e| e.to_string())?
    }

    /// Settings as last saved, or nothing before they ever were.
    #[tauri::command]
    pub async fn store_prefs() -> Option<Value> {
        tauri::async_runtime::spawn_blocking(|| super::settings::APP.read(&paths::data())).await.ok().flatten()
    }

    /// Off the window's thread: Settings save on every change (a name as it's typed), and a disk
    /// write there would stall the page. The frontend sends them one at a time, in order.
    #[tauri::command]
    pub async fn store_set_prefs(prefs: Value) -> Result<(), String> {
        tauri::async_runtime::spawn_blocking(move || super::settings::APP.save(&paths::data(), prefs)).await.map_err(|e| e.to_string())?
    }
}
