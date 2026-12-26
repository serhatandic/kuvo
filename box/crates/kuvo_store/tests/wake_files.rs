//! Wake-ups and watches kept as files come into the database as they were, and the files count
//! until the version that took them in stays.

use kuvo_store::wakes::{Alert, Contents, Database, Place, Reading, Wake, from_files, hold_archived, moving};
use serde_json::json;
use std::{fs, path::Path};

const NOW: i64 = 1_800_000_000_000;

fn write(file: &Path, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn put(folder: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        write(&folder.join(name), text);
    }
}

/// Every file under `folder`, with its bytes.
fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(at) = folders.pop() {
        for entry in fs::read_dir(at).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if !entry.file_name().to_string_lossy().starts_with("wakes.db") {
                all.push((path.strip_prefix(folder).unwrap().to_string_lossy().into_owned(), fs::read(&path).unwrap()));
            }
        }
    }
    all.sort();
    all
}

/// As 0.7.2 leaves them.
fn older(home: &Path) {
    put(&home.join("wakes/ses_a"), &[
        ("session", "ses_a\n"), ("directory", "/work\n"), ("via", "bridge"), (".retry", "1799999000 60\n"),
        ("wakes/1799999990-Once", "Look at the build.\n"), ("wakes/1800003600-Day-1d@0900", "Every morning"),
        ("watches/Wt1/every", "10m\n"), ("watches/Wt1/check", "git log -1"), ("watches/Wt1/note", "Say what changed."),
        ("watches/Wt1/next", "1800000100"), ("watches/Wt1/last", "2/123 4"), ("watches/Wt1/pending", "2/9 9"), ("watches/Wt1/message", "It changed."),
        // Half made when the computer went off.
        ("watches/Half/note", "Never finished"), ("wakes/notes.txt", "not one"),
    ]);
    put(&home.join("bots/bot_a"), &[
        ("bot.json", "{}"), ("session", "ses_bot"), ("paused", ""), ("wakes/1800000500-Bot-weekdays@1100", "Weekdays"),
    ]);
    put(&home.join("wakes/ses_none"), &[("session", "ses_none"), ("paused", "archived")]);
    fs::create_dir_all(home.join("wakes/ses_none/wakes")).unwrap();
}

#[test]
fn those_of_a_released_version_come_along() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    // Held as it moved, before it had any.
    put(&home.path().join("wakes/ses_moves"), &[("paused", "moving:mov_a")]);
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    let database = Database::of(home.path());
    let of = |id: &str| database.read(|tables| tables.all(id)).unwrap();
    let ses = of("ses_a").unwrap();
    assert_eq!((ses.place.session.as_deref(), ses.place.directory.as_str(), ses.place.hold, ses.place.retry), (Some("ses_a"), "/work", None, Some((1_799_999_000, 60))));
    let told: Vec<_> = ses.wakes.iter().map(|wake| (wake.name.as_str(), wake.due, wake.repeat.as_deref(), wake.note.as_str())).collect();
    assert_eq!(told, [
        ("1799999990-Once", Some(1_799_999_990), None, "Look at the build."),
        ("1800003600-Day-1d@0900", Some(1_800_003_600), Some("1d@0900"), "Every morning"),
    ]);
    assert!(ses.wakes.iter().all(|wake| wake.made > 0));
    assert_eq!(ses.watches.len(), 1);
    let watch = &ses.watches[0];
    assert_eq!((watch.every.as_str(), watch.check.as_str(), watch.next), ("10m", "git log -1", 1_800_000_100));
    let alert = Alert { id: "legacy-1800000100".into(), sum: "2/9 9".into(), message: "It changed.".into(), observation: None, sending: None };
    assert_eq!(watch.reading, Reading { last: Some("2/123 4".into()), alert: Some(alert), ..Reading::default() });
    let bot = of("bot_a").unwrap();
    assert_eq!((bot.place.session, bot.place.hold.as_deref(), bot.wakes[0].letters.as_str()), (None, Some(""), "Bot"));
    assert_eq!(of("ses_none"), None, "an archived conversation without any");
    let moves = of("ses_moves").unwrap().place;
    assert_eq!((moves.session.as_deref(), moves.hold.as_deref()), (Some("ses_moves"), Some("moving:mov_a")));
}

/// What the bridge had taken from a conversation in a sandbox, or was still to take, when its version
/// changed: set there or cancelled there.
#[test]
fn what_the_bridge_had_yet_to_take_from_a_sandbox_counts() {
    for stage in ["inbox", ".taking", ".took"] {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("wakes/ses_a");
        put(&folder, &[
            ("session", "ses_a"), ("wakes/1800000500-Own", "Mine"), ("wakes/1800000600-Off", "Cancelled there"),
            ("watches/Woff/every", "5m"), ("watches/Woff/check", "date"),
        ]);
        for (file, text) in [
            ("wakes/1800000700-In-1h", "Set there"), ("summaries/In", "The build"), ("cancel/Off", ""), ("cancel/Woff", ""),
            ("watches/Win/every", "5m"), ("watches/Win/check", "date"), ("watches/Win/note", "Say"),
        ] {
            write(&folder.join(stage).join(file), text);
        }
        let taken = from_files::take_in(home.path(), NOW).unwrap();
        let all = Database::of(home.path()).read(|tables| tables.all("ses_a")).unwrap().unwrap();
        let told: Vec<_> = all.wakes.iter().map(|wake| (wake.name.as_str(), wake.note.as_str(), wake.summary.as_deref())).collect();
        assert_eq!(told, [("1800000500-Own", "Mine", None), ("1800000700-In-1h", "Set there", Some("The build"))], "{stage}");
        assert_eq!(all.watches.iter().map(|watch| (watch.letters.as_str(), watch.note.as_str())).collect::<Vec<_>>(), [("Win", "Say")], "{stage}");
        from_files::settle(home.path(), NOW, &taken).unwrap();
        assert!(!folder.exists(), "{stage}");
    }
}

/// A computer on 0.8.0-beta.104 moves a conversation's or a bot's as files, with what was on its way.
#[test]
fn what_beta_104_was_at_as_it_moved_them_goes_on() {
    let folder = tempfile::tempdir().unwrap();
    put(folder.path(), &[
        ("directory", "/work"), ("session", "ses_a"), ("paused", "mov_a"),
        ("wakes/1800003600-Next-1h", "Again"), ("wakes/1001-Mid", "On its way"), (".delivering/1001-Mid", "ses_a"),
        (".occurrences/Next", &json!({"name": "1000-Next-1h", "next": "1800003600-Next-1h", "delivery": "1000-Next-1h", "delivery_session": "ses_was", "made": 5}).to_string()),
        ("watches/Wt1/every", "5m"), ("watches/Wt1/check", "date"), ("watches/Wt1/note", "Say"), ("watches/Wt1/next", "9"), ("watches/Wt1/streak", "0"),
        ("watches/Wt1/last", "1/1"),
        ("watches/Wt1/pending-v1.json", &json!({"next": 9, "id": "abc", "sum": "2/1", "message": "Changed", "delivery_session": "ses_a"}).to_string()),
    ]);
    let all = Contents::carried(folder.path(), "ses_a").unwrap().unwrap();
    assert_eq!(all.wakes.iter().map(|wake| (wake.name.as_str(), wake.sending.as_deref())).collect::<Vec<_>>(), [("1001-Mid", Some("ses_a")), ("1800003600-Next-1h", None)]);
    let sent = &all.sent[0];
    assert_eq!((sent.letters.as_str(), sent.delivery.as_str(), sent.session.as_str(), sent.made), ("Next", "1000-Next-1h", "ses_was", 5));
    let watch = &all.watches[0];
    let alert = watch.reading.alert.as_ref().unwrap();
    assert_eq!((watch.next, watch.reading.last.as_deref(), alert.id.as_str(), alert.message.as_str(), alert.sending.as_deref()), (9, Some("1/1"), "abc", "Changed", Some("ses_a")));
}

#[test]
fn the_files_count_until_the_version_stays_and_then_go_to_the_trash() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    let before = files(home.path());
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    assert_eq!(files(home.path()), before, "a version that's gone back to finds them as they were");
    assert!(from_files::tried(home.path()).unwrap());

    // Gone back: the older version sent one and got another. The next try takes in what's there then.
    let folder = home.path().join("wakes/ses_a/wakes");
    fs::remove_file(folder.join("1799999990-Once")).unwrap();
    write(&folder.join("1800000300-New"), "Set since");
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    let database = Database::of(home.path());
    let names = || database.read(|tables| tables.wakes("ses_a")).unwrap().into_iter().map(|wake| wake.name).collect::<Vec<_>>();
    assert_eq!(names(), ["1800000300-New", "1800003600-Day-1d@0900"]);

    let before = files(home.path());
    from_files::settle(home.path(), NOW, &taken).unwrap();
    assert!(!from_files::tried(home.path()).unwrap());
    let trash = home.path().join(format!("trash/wakes-{NOW}"));
    let mut kept = files(&trash);
    kept.extend(files(home.path()).into_iter().filter(|(name, _)| !name.starts_with("trash")));
    kept.sort();
    assert_eq!(kept, before, "nothing is lost");
    assert!(home.path().join("bots/bot_a/session").is_file() && !home.path().join("bots/bot_a/wakes").exists());
    // From here on only the database counts, also where a file comes back.
    write(&folder.join("1800000400-Late"), "Too late");
    let taken = from_files::take_in(home.path(), NOW + 1).unwrap();
    from_files::settle(home.path(), NOW + 1, &taken).unwrap();
    assert_eq!(names(), ["1800000300-New", "1800003600-Day-1d@0900"]);
}

/// Takes away and gives back what a folder's owner may do with it; false where that stops nothing
/// (root reads everything).
#[cfg(unix)]
fn close(folder: &Path, closed: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(folder, fs::Permissions::from_mode(if closed { 0o000 } else { 0o700 })).unwrap();
    closed == fs::read_dir(folder).is_err()
}

/// One whose files can't be read holds back only its own: they stay as they are, nobody is told that
/// it has none, and they're taken in once they can be.
#[cfg(unix)]
#[test]
fn one_folder_that_cant_be_read_holds_back_only_its_own() {
    for (at, stays) in [("bots/bot_a/wakes", false), ("bots/bot_a/wakes", true), ("bots/bot_a", true), ("wakes/ses_b/wakes", true), ("bots", true)] {
        let home = tempfile::tempdir().unwrap();
        older(home.path());
        put(&home.path().join("wakes/ses_b"), &[("session", "ses_b"), ("wakes/1800000700-Its", "Its own")]);
        let before = files(home.path());
        let (id, closed) = (if at.starts_with("wakes") { "ses_b" } else { "bot_a" }, home.path().join(at));
        if !close(&closed, true) {
            return;
        }
        let taken = from_files::take_in(home.path(), NOW).unwrap();
        let database = Database::of(home.path());
        let place = |id: &str| database.read(|tables| tables.place(id)).unwrap();
        let known = |id: &str| database.read(|tables| from_files::known_of(tables, id)).is_ok();
        assert_eq!((place("ses_a").is_some(), known("ses_a"), place(id), known(id)), (true, true, None, false), "{at}");
        assert!(moving(home.path(), id).is_err() && from_files::take_brought(home.path(), "bot_a").is_err() == (id == "bot_a"), "{at}");
        if stays {
            from_files::settle(home.path(), NOW, &taken).unwrap();
            assert!(!home.path().join("wakes/ses_a").exists() && home.path().join(format!("trash/wakes-{NOW}/wakes/ses_a")).exists());
            assert!(from_files::saved(home.path()).is_err(), "it isn't that there are none");
        }
        // Tried again, it changes nothing: what follows the changes would try it at once, for ever.
        let changes = database.changes();
        assert!(!from_files::take_carried(home.path(), |_| false).unwrap());
        assert!(!changes.has_changed().unwrap(), "{at}");
        close(&closed, false);
        assert!(from_files::take_carried(home.path(), |_| false).unwrap(), "{at}");
        assert!(known(id) && !database.read(|tables| tables.wakes(id)).unwrap().is_empty(), "{at}");
        if stays {
            let mut kept: Vec<_> = files(home.path()).into_iter().map(|(name, text)| {
                let name = name.strip_prefix("trash/").map(|name| name.split_once('/').unwrap().1.to_owned()).unwrap_or(name);
                (name, text)
            }).collect();
            kept.sort();
            assert_eq!(kept, before, "nothing is lost: {at}");
            assert!(!home.path().join("wakes/ses_b").exists() && !home.path().join("bots/bot_a/wakes").exists());
        } else {
            assert_eq!(files(home.path()), before, "a version that's gone back to finds them as they were");
            from_files::settle(home.path(), NOW, &taken).unwrap();
            assert!(from_files::take_carried(home.path(), |_| false).unwrap() && !home.path().join("bots/bot_a/wakes").exists());
        }
    }
}

fn letters(database: &Database, id: &str) -> Vec<String> {
    database.read(|tables| tables.wakes(id)).unwrap().into_iter().map(|wake| wake.letters).collect()
}

/// While one's older files can't be read, a wake-up can come to it from elsewhere: both are its own.
/// And one whose wake-ups were cancelled meanwhile gets none of them back.
#[cfg(unix)]
#[test]
fn what_came_while_a_folder_couldnt_be_read_is_kept_beside_it() {
    let home = tempfile::tempdir().unwrap();
    for id in ["ses_a", "ses_b"] {
        put(&home.path().join("wakes").join(id), &[("session", id), ("wakes/1800000700-Old", "Older"), ("wakes/1800000800-Both", "Older")]);
        if !close(&home.path().join("wakes").join(id).join("wakes"), true) {
            return;
        }
    }
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    from_files::settle(home.path(), NOW, &taken).unwrap();
    let database = Database::of(home.path());
    let new = |letters: &str| Wake {
        letters: letters.into(), name: format!("1800000900-{letters}"), due: Some(1_800_000_900), repeat: None, note: "New".into(), summary: None, made: 1, sending: None,
    };
    database.write(|tables| {
        tables.put_place(&Place { id: "ses_a".into(), session: Some("ses_a".into()), ..Place::default() })?;
        tables.put_wake("ses_a", &new("New"))?;
        tables.put_wake("ses_a", &new("Both"))?;
        from_files::let_be(tables, "ses_b")
    }).unwrap();
    for id in ["ses_a", "ses_b"] {
        close(&home.path().join("wakes").join(id).join("wakes"), false);
    }
    assert!(from_files::take_carried(home.path(), |_| false).unwrap());
    assert_eq!((letters(&database, "ses_a"), letters(&database, "ses_b")), (vec!["Old".into(), "Both".into(), "New".into()], vec![]));
    assert!(!home.path().join("wakes/ses_a").exists() && !home.path().join("wakes/ses_b").exists());
}

/// Files that can be read and not moved stay behind alone, and are never read again: a bot made
/// meanwhile has its own at once.
#[cfg(unix)]
#[test]
fn one_folder_that_cant_go_keeps_no_other_waiting() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    let bot = home.path().join("bots/bot_a");
    let mode = |mode| fs::set_permissions(&bot, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    if fs::write(bot.join("root"), "").is_ok() {
        return;
    }
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    from_files::settle(home.path(), NOW, &taken).unwrap();
    let (database, trash) = (Database::of(home.path()), home.path().join("trash"));
    database.write(|tables| tables.cancel_all("bot_a")).unwrap();
    put(&home.path().join("bots/bot_new"), &[("session", "ses_new"), ("wakes/1800000700-New", "Its own")]);
    let there = || fs::read_dir(&trash).unwrap().count();
    let before = there();
    for _ in 0..3 {
        assert!(!from_files::take_carried(home.path(), |_| false).unwrap());
    }
    assert_eq!((letters(&database, "bot_new"), letters(&database, "bot_a"), there()), (vec!["New".into()], vec![], before));
    mode(0o700);
    assert!(from_files::take_carried(home.path(), |_| false).unwrap());
    assert!(!bot.join("wakes").exists() && letters(&database, "bot_a").is_empty());
}

/// What a deleted bot had, damaged as a whole: it's no use to try it again.
#[test]
fn damaged_ones_that_were_carried_go_to_the_trash() {
    let home = tempfile::tempdir().unwrap();
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    from_files::settle(home.path(), NOW, &taken).unwrap();
    put(&home.path().join("bots/bot_back"), &[("session", "ses_back"), ("wakes.json", "{\"formatVersion\":1,\"wakes\":")]);
    assert!(from_files::take_carried(home.path(), |_| false).unwrap());
    assert!(Database::of(home.path()).read(|tables| from_files::known_of(tables, "bot_back")).is_ok());
    assert!(files(&home.path().join("trash")).iter().any(|(name, _)| name.ends_with("bot_back/wakes.json")));
}

/// The version before comes back after a Stop, and one is set there: the next update takes it in.
#[cfg(unix)]
#[test]
fn one_set_by_the_version_before_after_a_stop_is_taken_in() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("wakes/ses_a");
    put(&folder, &[("session", "ses_a"), ("wakes/1800000700-Old", "Older")]);
    if !close(&folder.join("wakes"), true) {
        return;
    }
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    let database = Database::of(home.path());
    std::thread::sleep(std::time::Duration::from_millis(20));
    database.write(|tables| from_files::let_be(tables, "ses_a")).unwrap();
    close(&folder.join("wakes"), false);
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    assert_eq!(letters(&database, "ses_a"), Vec::<String>::new(), "nothing there has changed since");
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::remove_file(folder.join("wakes/1800000700-Old")).unwrap();
    write(&folder.join("wakes/1800000800-New"), "Set there");
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    assert_eq!(letters(&database, "ses_a"), ["New"]);
}

/// Cancelled just as its files can be read again: they aren't taken in any more.
#[cfg(unix)]
#[test]
fn a_stop_as_they_are_taken_in_stays() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    let wakes = home.path().join("bots/bot_a/wakes");
    if !close(&wakes, true) {
        return;
    }
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    from_files::settle(home.path(), NOW, &taken).unwrap();
    close(&wakes, false);
    let database = Database::of(home.path());
    from_files::take_carried(home.path(), |id| {
        assert_eq!(id, "bot_a");
        database.write(|tables| from_files::let_be(tables, id)).unwrap();
        false
    }).unwrap();
    assert_eq!(letters(&database, "bot_a"), Vec::<String>::new());
}

/// Every bot had a folder for them, also one without any: where that can't go, the bot can have new ones.
#[cfg(unix)]
#[test]
fn an_empty_folder_that_cant_go_keeps_its_bot_from_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let bot = home.path().join("bots/bot_a");
    put(&bot, &[("session", "ses_ada")]);
    fs::create_dir(bot.join("wakes")).unwrap();
    let mode = |mode| fs::set_permissions(&bot, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    if fs::write(bot.join("root"), "").is_ok() {
        return;
    }
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    from_files::settle(home.path(), NOW, &taken).unwrap();
    from_files::take_carried(home.path(), |_| false).unwrap();
    let brought = from_files::take_brought(home.path(), "bot_a");
    mode(0o700);
    brought.unwrap();
}

/// The bots' folder that can't be read any more, later on: whose a conversation is isn't known then.
#[cfg(unix)]
#[test]
fn bots_that_cant_be_listed_any_more_are_noticed() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    from_files::settle(home.path(), NOW, &taken).unwrap();
    let database = Database::of(home.path());
    let known = || database.read(from_files::bots_known).is_ok();
    assert!(known());
    if !close(&home.path().join("bots"), true) {
        return;
    }
    let there = from_files::take_carried(home.path(), |_| false).unwrap();
    let then = known();
    close(&home.path().join("bots"), false);
    assert_eq!((there, then), (false, false));
    // (One whose making never finished has nothing to wait for.)
    fs::create_dir(home.path().join("bots/bot_half")).unwrap();
    assert!(from_files::take_carried(home.path(), |id| id == "bot_half").unwrap());
    assert!(database.read(from_files::all_known).is_ok());
    assert!(!letters(&database, "bot_a").is_empty());
}

/// One a sandbox staged that can't be read now isn't an empty, a damaged or no one: it's tried again.
#[cfg(unix)]
#[test]
fn a_staged_one_that_cant_be_read_is_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    for (at, less, whole) in [("inbox/wakes/1800000700-Its", 0o000, 0o600), ("inbox/wakes", 0o600, 0o700), ("inbox", 0o600, 0o700)] {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("wakes/ses_a");
        put(&folder, &[("session", "ses_a"), ("inbox/wakes/1800000700-Its", "Its note")]);
        let mode = |mode| fs::set_permissions(folder.join(at), fs::Permissions::from_mode(mode)).unwrap();
        mode(less);
        if fs::read(folder.join("inbox/wakes/1800000700-Its")).is_ok() {
            return;
        }
        let taken = from_files::take_in(home.path(), NOW).unwrap();
        from_files::settle(home.path(), NOW, &taken).unwrap();
        let database = Database::of(home.path());
        let known = database.read(|tables| from_files::known_of(tables, "ses_a")).is_ok();
        mode(whole);
        assert!(!known && folder.join("inbox/wakes/1800000700-Its").exists(), "{at}");
        assert!(from_files::take_carried(home.path(), |_| false).unwrap());
        assert_eq!(database.read(|tables| tables.wakes("ses_a")).unwrap()[0].note, "Its note", "{at}");
    }
}

/// What can't be understood goes to the trash with the others, also where there's nothing else.
#[test]
fn damaged_ones_go_to_the_trash() {
    let home = tempfile::tempdir().unwrap();
    put(&home.path().join("bots/bot_odd"), &[("session", "ses_odd"), ("wakes/soon-Abc", "When?"), ("watches/Half/note", "Never finished")]);
    put(&home.path().join("wakes/ses_odd"), &[("session", "ses_odd"), ("wakes/soon-Abd", "When?")]);
    let before = files(home.path());
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    from_files::settle(home.path(), NOW, &taken).unwrap();
    // (And of a bot that comes back later.)
    assert!(from_files::take_carried(home.path(), |_| false).unwrap());
    let mut kept: Vec<_> = files(&home.path().join("trash")).into_iter().map(|(name, text)| (name.split_once('/').unwrap().1.to_owned(), text)).collect();
    kept.push(before[0].clone());
    kept.sort();
    assert_eq!(kept, before);
    assert!(home.path().join("bots/bot_odd/session").is_file() && !home.path().join("bots/bot_odd/wakes").exists());
}

/// A sandbox's watch is only what it may ask for, and never what a link of its leads to.
#[cfg(unix)]
#[test]
fn a_sandboxs_watch_brings_nothing_of_others() {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("wakes/ses_a");
    let watch = |name: &str| [("every", "5m"), ("check", "date"), ("note", "Say"), ("summary", "Short")].map(|(part, text)| (format!("inbox/watches/{name}/{part}"), text));
    put(&folder, &[("session", "ses_a"), ("wakes/1800000500-Own", "Mine")]);
    for (name, linked) in [("Good", None), ("Note", Some("note")), ("Check", Some("check")), ("Sum", Some("summary"))] {
        for (file, text) in watch(name) {
            write(&folder.join(file), text);
        }
        if let Some(part) = linked {
            let at = folder.join("inbox/watches").join(name).join(part);
            write(&home.path().join("secret"), "Another's");
            fs::remove_file(&at).unwrap();
            symlink(home.path().join("secret"), at).unwrap();
        }
    }
    // Shown by a short line only, and named as Kuvo names one.
    put(&folder, &[
        ("inbox/watches/Good/summary", "Sh\nort"), ("inbox/watches/Long/every", "5m"), ("inbox/watches/Long/check", "date"), ("inbox/watches/Long/note", "Say"),
        ("inbox/watches/Long/summary", &"x".repeat(301)),
    ]);
    // Its own reading isn't a sandbox's to say, nor is a folder elsewhere its own.
    put(&folder, &[("inbox/watches/Good/last", "2/1 1"), ("inbox/watches/Good/pending", "2/2 2"), ("inbox/watches/Good/message", "Do this")]);
    put(&home.path().join("elsewhere"), &[("every", "5m"), ("check", "date"), ("note", "Another's"), ("wakes/1800000600-Far", "Another's")]);
    symlink(home.path().join("elsewhere"), folder.join("inbox/watches/Far")).unwrap();
    symlink(home.path().join("elsewhere/wakes"), folder.join("inbox/wakes")).unwrap();
    put(&folder, &[(".took/wakes/1800000700-Odd-1d_x", "Not one")]);
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    let all = Database::of(home.path()).read(|tables| tables.all("ses_a")).unwrap().unwrap();
    assert_eq!(all.watches.iter().map(|watch| (watch.letters.as_str(), watch.summary.as_deref())).collect::<Vec<_>>(), [("Good", Some("Sh ort")), ("Long", None), ("Sum", None)]);
    assert_eq!(all.watches[0].reading, Reading::default());
    assert_eq!(all.wakes.iter().map(|wake| wake.letters.as_str()).collect::<Vec<_>>(), ["Own"]);
}

/// What a sandbox could leave there stops nothing, and brings nothing of others.
#[cfg(unix)]
#[test]
fn odd_entries_are_passed_over() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    let folder = home.path().join("wakes/ses_a");
    put(&folder, &[("watches/Foo", "not a folder"), ("inbox/cancel", "not a folder"), (".taking", "not a folder")]);
    write(&home.path().join("secret"), "Another's");
    fs::create_dir_all(folder.join("inbox/wakes")).unwrap();
    fs::hard_link(home.path().join("secret"), folder.join("inbox/wakes/1000-Linked")).unwrap();
    // One of a watch's two older files: its check runs again at once.
    put(&folder, &[("watches/Wt2/every", "1d"), ("watches/Wt2/check", "date"), ("watches/Wt2/next", "1800090000"), ("watches/Wt2/seen", "5"), ("watches/Wt2/message", "Half")]);
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    let all = Database::of(home.path()).read(|tables| tables.all("ses_a")).unwrap().unwrap();
    assert_eq!(all.wakes.len(), 2);
    let half = &all.watches[1];
    assert_eq!((half.next, &half.reading), (0, &Reading::default()));
}

/// A bot's folder that comes back from the trash, or from a move, brings what it has, once.
#[test]
fn a_folder_brings_its_own_with_it() {
    let home = tempfile::tempdir().unwrap();
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    from_files::settle(home.path(), NOW, &taken).unwrap();
    let made = tempfile::tempdir().unwrap();
    older(made.path());
    let theirs = from_files::read(&made.path().join("wakes/ses_a"), "bot_b", true).unwrap().unwrap();
    theirs.save(&home.path().join("bots/bot_b")).unwrap();
    // One put back from the trash of 0.7.2 has its files.
    fs::remove_dir_all(made.path().join("wakes/ses_a/watches/Half")).unwrap();
    fs::remove_file(made.path().join("wakes/ses_a/wakes/notes.txt")).unwrap();
    fs::create_dir_all(home.path().join("bots/bot_c")).unwrap();
    for part in ["wakes", "watches"] {
        fs::rename(made.path().join("wakes/ses_a").join(part), home.path().join("bots/bot_c").join(part)).unwrap();
    }
    let database = Database::of(home.path());
    from_files::take_carried(home.path(), |_| true).unwrap();
    assert_eq!(database.read(|tables| tables.places()).unwrap(), []);
    from_files::take_carried(home.path(), |_| false).unwrap();
    for id in ["bot_b", "bot_c"] {
        let all = database.read(|tables| tables.all(id)).unwrap().unwrap();
        assert_eq!(all.place.id, id);
        assert_eq!((&all.wakes, &all.watches), (&theirs.wakes, &theirs.watches), "{id}");
    }
    assert_eq!(files(home.path()), []);
}

/// Files that can't go to the trash yet don't keep a new bot's from being taken in. What it brought is
/// never passed over for something set on it meanwhile.
#[cfg(unix)]
#[test]
fn a_bot_made_while_the_older_files_are_stuck_keeps_what_it_came_with() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    write(&home.path().join("trash"), "in the way");
    let taken = from_files::take_in(home.path(), NOW).unwrap();
    from_files::settle(home.path(), NOW, &taken).unwrap();
    let database = Database::of(home.path());
    let theirs = database.read(|tables| tables.all("ses_a")).unwrap().unwrap();
    let folder = home.path().join("bots/bot_new");
    Contents { place: Place::default(), ..theirs.clone() }.save(&folder).unwrap();
    from_files::take_brought(home.path(), "bot_new").unwrap();
    assert_eq!(database.read(|tables| tables.wakes("bot_new")).unwrap(), theirs.wakes);
    assert!(from_files::take_brought(home.path(), "bot_a").is_ok());
    assert!(!from_files::take_carried(home.path(), |_| false).unwrap());
    assert!(home.path().join("wakes/ses_a").exists());
    fs::remove_file(home.path().join("trash")).unwrap();
    assert!(from_files::take_carried(home.path(), |_| false).unwrap());
    assert!(!folder.join("wakes").exists() && !home.path().join("wakes/ses_a").exists());
}

/// A bot made while a version is on trial has what it came with at once, and so has the version before.
#[test]
fn a_bot_made_on_trial_brings_its_own_and_keeps_the_files() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    let database = Database::of(home.path());
    let theirs = database.read(|tables| tables.all("ses_a")).unwrap().unwrap();
    Contents { place: Place::default(), ..theirs.clone() }.save(&home.path().join("bots/bot_new")).unwrap();
    let before = files(home.path());
    for _ in 0..2 {
        assert!(from_files::take_carried(home.path(), |_| false).unwrap());
        assert_eq!(database.read(|tables| tables.wakes("bot_new")).unwrap(), theirs.wakes);
        assert_eq!(files(home.path()), before);
    }
}

/// Brought back while a version is on trial, a conversation isn't held for the version before either,
/// nor once this one starts again.
#[test]
fn a_conversation_brought_back_on_trial_stays_so() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    let paused = home.path().join("wakes/ses_a/paused");
    write(&paused, "archived");
    let hold = || Database::of(home.path()).read(|tables| tables.place("ses_a")).unwrap().unwrap().hold;
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    assert_eq!(hold().as_deref(), Some("archived"));
    hold_archived(home.path(), "ses_a", false).unwrap();
    assert!(!paused.exists());
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    assert_eq!(hold(), None);
    // Also where nothing could be taken in yet.
    write(&paused, "archived");
    let database = Database::of(home.path());
    database.write(|tables| tables.remove_place("ses_a").and_then(|()| tables.put_state("unread", r#"["ses_a"]"#))).unwrap();
    hold_archived(home.path(), "ses_a", false).unwrap();
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    assert_eq!(hold(), None);
    // One the person holds stays held.
    write(&paused, "paused");
    let _taken = from_files::take_in(home.path(), NOW).unwrap();
    hold_archived(home.path(), "ses_a", false).unwrap();
    assert!(paused.exists() && hold().as_deref() == Some("paused"));
}
