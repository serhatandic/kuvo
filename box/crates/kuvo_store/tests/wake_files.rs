//! Wake-ups and watches kept as files come into the database as they were, and the files count
//! until the version that took them in stays.

use kuvo_store::wakes::{Alert, Database, Reading, from_files};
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
    from_files::take_in(home.path(), true, NOW).unwrap();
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
}

#[test]
fn the_files_count_until_the_version_stays_and_then_go_to_the_trash() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    let before = files(home.path());
    from_files::take_in(home.path(), true, NOW).unwrap();
    assert_eq!(files(home.path()), before, "a version that's gone back to finds them as they were");
    assert!(from_files::tried(home.path()).unwrap());

    // Gone back: the older version sent one and got another. The next try takes in what's there then.
    let folder = home.path().join("wakes/ses_a/wakes");
    fs::remove_file(folder.join("1799999990-Once")).unwrap();
    write(&folder.join("1800000300-New"), "Set since");
    from_files::take_in(home.path(), true, NOW).unwrap();
    let database = Database::of(home.path());
    let names = || database.read(|tables| tables.wakes("ses_a")).unwrap().into_iter().map(|wake| wake.name).collect::<Vec<_>>();
    assert_eq!(names(), ["1800000300-New", "1800003600-Day-1d@0900"]);

    let before = files(home.path());
    from_files::settle(home.path(), NOW).unwrap();
    assert!(!from_files::tried(home.path()).unwrap());
    let trash = home.path().join(format!("trash/wakes-{NOW}"));
    let mut kept = files(&trash);
    kept.extend(files(home.path()).into_iter().filter(|(name, _)| !name.starts_with("trash")));
    kept.sort();
    assert_eq!(kept, before, "nothing is lost");
    assert!(home.path().join("bots/bot_a/session").is_file() && !home.path().join("bots/bot_a/wakes").exists());
    // From here on only the database counts, also where a file comes back.
    write(&folder.join("1800000400-Late"), "Too late");
    from_files::take_in(home.path(), false, NOW + 1).unwrap();
    assert_eq!(names(), ["1800000300-New", "1800003600-Day-1d@0900"]);
    assert!(!folder.exists());
}

/// Whatever stops a change halfway, the whole of it is there afterwards or none.
#[test]
fn one_folder_that_cant_be_read_takes_in_none() {
    let home = tempfile::tempdir().unwrap();
    older(home.path());
    // (A folder where its file should be: it can't be read as one.)
    fs::remove_file(home.path().join("bots/bot_a/paused")).unwrap();
    fs::create_dir(home.path().join("bots/bot_a/paused")).unwrap();
    assert!(from_files::take_in(home.path(), false, NOW).is_err());
    assert_eq!(Database::of(home.path()).read(|tables| tables.places()).unwrap(), []);
    assert!(home.path().join("wakes/ses_a/wakes/1799999990-Once").is_file());
    fs::remove_dir(home.path().join("bots/bot_a/paused")).unwrap();
    from_files::take_in(home.path(), false, NOW).unwrap();
    assert_eq!(Database::of(home.path()).read(|tables| tables.places()).unwrap().len(), 2);
}
