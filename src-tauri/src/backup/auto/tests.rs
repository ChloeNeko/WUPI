use super::super::{apply, read_backup, Restored};
use super::*;

fn temp() -> PathBuf {
    // Counted, not timed: two tests can start on the same tick of the clock.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("wupi-auto-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

const DAY: i64 = 86_400_000;
const START: i64 = 1_800_000_000_000;

fn write_story(data: &Path, id: &str, era: &str) {
    let story = data.join("Saves").join(id);
    fs::create_dir_all(&story).unwrap();
    fs::write(story.join("chat.json"), format!(r#"{{ "id": "{id}", "cardId": "c1", "playerId": null, "era": "{era}" }}"#)).unwrap();
    crate::world::World::open(&story.join("world.db")).unwrap().set_meta("era", era).unwrap();
}

/// Two stories and a card, and an empty folder for the backups.
fn library() -> (PathBuf, PathBuf) {
    let (data, dir) = (temp(), temp());
    fs::create_dir_all(data.join("Cards")).unwrap();
    fs::write(data.join("Cards/Wren.json"), r#"{ "id": "c1", "name": "Wren" }"#).unwrap();
    write_story(&data, "s-1", "one");
    write_story(&data, "s-2", "one");
    (data, dir)
}

fn at(day: i64) -> Now<'static> {
    Now { at: START + day * DAY, version: "1", make: true, free: 0, stop: &|| false }
}

fn run(data: &Path, dir: &Path, day: i64) -> (Option<PathBuf>, Vec<Damaged>) {
    pass(data, dir, &at(day)).unwrap()
}

/// What a story says it is, in its chat and its world alike.
fn era(data: &Path, id: &str) -> String {
    let story = data.join("Saves").join(id);
    let chat: Value = serde_json::from_slice(&fs::read(story.join("chat.json")).unwrap()).unwrap();
    let era = chat["era"].as_str().unwrap().to_string();
    assert_eq!(crate::world::World::open(&story.join("world.db")).unwrap().meta("era").unwrap(), Some(era.clone()));
    era
}

fn clean(dirs: [&Path; 2]) {
    dirs.iter().for_each(|d| {
        let _ = fs::remove_dir_all(d);
    });
}

fn break_world(data: &Path, id: &str) {
    let db = data.join("Saves").join(id).join("world.db");
    fs::write(db, b"not a database at all".repeat(400)).unwrap();
}

#[test]
fn a_backup_is_made_only_when_something_changed_and_a_day_has_passed() {
    let (data, dir) = library();
    let first = run(&data, &dir, 0).0.expect("the first one");
    assert!(run(&data, &dir, 1).0.is_none(), "nothing changed, and making one isn't a change");
    write_story(&data, "s-1", "two");
    assert!(pass(&data, &dir, &Now { at: START + 3_600_000, ..at(0) }).unwrap().0.is_none(), "an hour later is too soon");
    assert!(pass(&data, &dir, &Now { version: "2", ..at(0) }).unwrap().0.is_some(), "a new WUPI doesn't wait");
    write_story(&data, "s-1", "three");
    assert!(pass(&data, &dir, &Now { make: false, ..at(9) }).unwrap().0.is_none(), "switched off");
    let third = run(&data, &dir, 9).0.unwrap();
    assert!(first.is_file() && third.is_file());
    assert_eq!(fs::read_dir(data.join("Cache")).unwrap().count(), 0, "no copies left in the cache");
    clean([&data, &dir]);
}

#[test]
fn what_didnt_change_is_taken_over_and_import_reads_it_all() {
    let (data, dir) = library();
    run(&data, &dir, 0);
    write_story(&data, "s-1", "two");
    let zip = run(&data, &dir, 1).0.unwrap();
    let kept = made(&dir);
    let note = &kept[1].note;
    assert_eq!((note.n, note.things["Saves/s-1"].at, note.things["Saves/s-2"].at), (2, START + DAY, START));
    assert_eq!(note.things["Cards/Wren.json"].at, START);
    // Everything lost since comes back through Import Backup.
    write_story(&data, "s-1", "three");
    fs::remove_dir_all(data.join("Saves/s-2")).unwrap();
    fs::remove_file(data.join("Cards/Wren.json")).unwrap();
    let Restored::Zip { cards, stories, failed, .. } = apply(&data, read_backup(&zip).unwrap()) else { panic!() };
    assert_eq!((cards, stories, failed.len()), (1, 2, 0));
    assert_eq!((era(&data, "s-1"), era(&data, "s-2")), ("two".into(), "one".into()));
    clean([&data, &dir]);
}

#[test]
fn turns_still_in_the_worlds_log_are_copied_and_seen() {
    let (data, dir) = library();
    // Open, as while it's played: what's written stays in world.db-wal.
    let world = crate::world::World::open(&data.join("Saves/s-1/world.db")).unwrap();
    world.set_meta("era", "one").unwrap();
    run(&data, &dir, 0);
    assert!(run(&data, &dir, 1).0.is_none());
    world.set_meta("later", "yes").unwrap();
    let zip = run(&data, &dir, 2).0.expect("the world alone changed");
    let copy = take(&zip, "Saves/s-1").unwrap();
    let db = data.join("copy.db");
    fs::write(&db, &copy.files.iter().find(|(n, _)| n == "world.db").unwrap().1).unwrap();
    assert_eq!(crate::world::World::open(&db).unwrap().meta("later").unwrap(), Some("yes".into()));
    drop(world);
    clean([&data, &dir]);
}

#[test]
fn only_the_newest_few_are_kept_and_other_files_stay() {
    let (data, dir) = library();
    fs::write(dir.join("mine.zip"), "not one of these").unwrap();
    let mut paths = Vec::new();
    for day in 0..KEEP as i64 + 2 {
        write_story(&data, "s-1", &format!("day {day}"));
        paths.push(run(&data, &dir, day).0.unwrap());
    }
    assert!(!paths[0].exists() && !paths[1].exists() && paths[2..].iter().all(|p| p.is_file()));
    assert!(dir.join("mine.zip").is_file());
    // The clock set back: still one a day, and the newest by order is the newest.
    write_story(&data, "s-1", "back");
    let back = run(&data, &dir, -30).0.unwrap();
    write_story(&data, "s-1", "again");
    assert!(run(&data, &dir, -30).0.is_none());
    assert_eq!(made(&dir).last().unwrap().path, back);
    assert_eq!(made(&dir).len(), KEEP);
    clean([&data, &dir]);
}

#[test]
fn a_damaged_story_never_replaces_its_good_copy_and_comes_back() {
    let (data, dir) = library();
    run(&data, &dir, 0);
    break_world(&data, "s-1");
    fs::write(data.join("Saves/s-2/chat.json"), "").unwrap();
    let (made_one, hurt) = run(&data, &dir, 1);
    assert!(made_one.is_none(), "nothing sound changed");
    let mut ids: Vec<&str> = hurt.iter().map(|d| d.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["s-1", "s-2"]);
    assert_eq!((hurt[0].card_id.as_str(), hurt[0].copied_at), ("c1", START));
    // Many backups later the good copies are still there.
    for day in 1..KEEP as i64 + 3 {
        write_story(&data, "s-3", &format!("day {day}"));
        let (made_one, hurt) = run(&data, &dir, day);
        assert!(made_one.is_some() && hurt.len() == 2 && hurt.iter().all(|d| d.copied_at == START));
    }
    let aside = dir.join("Damaged");
    swap(&data, &dir, &aside, "s-1").unwrap();
    swap(&data, &dir, &aside, "s-2").unwrap();
    assert_eq!((era(&data, "s-1"), era(&data, "s-2")), ("one".into(), "one".into()));
    assert!(fs::read(aside.join("s-1/world.db")).unwrap().starts_with(b"not a database"), "the damaged one is kept");
    assert!(!data.join("Restore").exists());
    assert!(run(&data, &dir, 20).1.is_empty(), "sound again");
    assert!(swap(&data, &dir, &aside, "s-9").is_err());
    clean([&data, &dir]);
}

#[test]
fn a_copy_gone_bad_in_its_zip_isnt_taken_over() {
    let (data, dir) = library();
    let first = run(&data, &dir, 0).0.unwrap();
    write_story(&data, "s-1", "two");
    let second = run(&data, &dir, 1).0.unwrap();
    // One byte of s-2's world in the newest backup goes wrong.
    let place = {
        let mut zip = Zip::new(fs::File::open(&second).unwrap()).unwrap();
        let f = zip.by_name("Saves/s-2/world.db").unwrap();
        f.data_start().unwrap() as usize + f.compressed_size() as usize / 2
    };
    let mut bytes = fs::read(&second).unwrap();
    bytes[place] ^= 0xff;
    fs::write(&second, bytes).unwrap();
    assert_eq!(copy_of(&made(&dir), "Saves/s-2").unwrap().0, first);
    write_story(&data, "s-1", "three");
    let third = run(&data, &dir, 2).0.unwrap();
    assert_eq!(copy_of(&made(&dir), "Saves/s-2").unwrap().0, third, "taken over from the one before");
    clean([&data, &dir]);
}

#[test]
fn one_put_off_or_without_room_leaves_nothing_behind() {
    let (data, dir) = library();
    // Told to stop at each point in turn, up to the one where it gets to finish.
    let mut finished = false;
    for steps in 0..50 {
        let left = std::cell::Cell::new(steps);
        let stop = || {
            if left.get() == 0 {
                return true;
            }
            left.set(left.get() - 1);
            false
        };
        match pass(&data, &dir, &Now { stop: &stop, ..at(0) }) {
            Err(e) => {
                assert_eq!(e, STOPPED);
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "step {steps}");
            }
            Ok((made, _)) => {
                assert!(made.is_some() && steps > 3);
                finished = true;
                break;
            }
        }
    }
    assert!(finished);
    write_story(&data, "s-1", "two");
    assert!(pass(&data, &dir, &Now { free: 1000, ..at(3) }).unwrap_err().contains("disk space"));
    assert_eq!(made(&dir).len(), 1);
    // Cut off by WUPI closing.
    fs::write(dir.join("WUPI 2026-12-26.zip.part"), "half").unwrap();
    fs::write(data.join("Cache/backup-s-1.db"), "half").unwrap();
    sweep(&data, &dir);
    assert_eq!((fs::read_dir(&dir).unwrap().count(), fs::read_dir(data.join("Cache")).unwrap().count()), (1, 0));
    clean([&data, &dir]);
}
