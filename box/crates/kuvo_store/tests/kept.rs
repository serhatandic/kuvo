//! The list of what Kuvo keeps is whole, its page says the same, and nothing is written past it.

use kuvo_store::{
    declarations::kept::{self, Grows, KEPT},
    files, sqlite,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    time::Duration,
};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

#[test]
fn the_page_says_what_the_list_says() {
    let file = repo().join("docs/architecture/kept-files.md");
    if std::env::var_os("KUVO_TEST_WRITE_KEPT").is_some() {
        fs::write(&file, kept::page()).unwrap();
    }
    assert!(fs::read_to_string(&file).unwrap() == kept::page(),
        "write it again: KUVO_TEST_WRITE_KEPT=1 scripts/cargo-box.sh test -p kuvo_store --test kept the_page");
}

#[test]
fn each_entry_is_there_once_and_says_what_ends_it() {
    let mut places = BTreeSet::new();
    for entry in KEPT {
        assert!(places.insert(entry.place), "{} is there twice", entry.place);
        assert!(!entry.ends.is_empty() && entry.most > 0, "{}", entry.place);
        if let Grows::Rows(tables) = entry.grows {
            assert!(!tables.is_empty() && tables.iter().all(|table| !table.ends.is_empty()), "{}", entry.place);
        }
    }
}

/// Every file `stored-formats.md` tells of has an entry.
#[test]
fn what_the_document_names_has_an_entry() {
    let document = fs::read_to_string(repo().join("docs/architecture/stored-formats.md")).unwrap();
    let formats = document.split("## Stored formats").nth(1).unwrap().split("## Message formats").next().unwrap();
    let tops: BTreeSet<_> = KEPT.iter().filter_map(|entry| entry.place.split_once('/')).map(|(top, _)| top).filter(|top| *top != "**").collect();
    let mut missing = BTreeSet::new();
    for row in formats.lines().filter(|line| line.starts_with("| ")) {
        let Some(place) = row.split(" | ").nth(1) else { continue };
        for named in place.split('`').skip(1).step_by(2).flat_map(spelled) {
            if named.split_once('/').is_some_and(|(top, _)| tops.contains(top)) && !known(&named) {
                missing.insert(named);
            }
        }
    }
    assert!(missing.is_empty(), "no entry in places.rs for {missing:#?}");
}

/// `a/{b,c}/<id>` as the files it stands for.
fn spelled(place: &str) -> Vec<String> {
    if let Some((before, rest)) = place.split_once('{')
        && let Some((names, after)) = rest.split_once('}')
    {
        return names.split(',').flat_map(|name| spelled(&format!("{before}{name}{after}"))).collect();
    }
    let mut file = String::new();
    let mut inside = false;
    for letter in place.chars() {
        match letter {
            '<' => { inside = true; file.push('x'); }
            '>' => inside = false,
            '*' => file.push('x'),
            _ if inside => {}
            letter => file.push(letter),
        }
    }
    vec![file]
}

/// What `run` stops with.
fn refused(run: impl FnOnce()) -> String {
    let stopped = catch_unwind(AssertUnwindSafe(run)).expect_err("it wasn't refused");
    stopped.downcast_ref::<String>().cloned().unwrap_or_default()
}

#[test]
fn a_file_without_an_entry_or_past_its_size_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let at = |name: &str| home.path().join(name);
    files::write_atomic(&at("run/letters-seen.json"), b"{}").unwrap();
    let new = refused(|| files::write_atomic(&at("run/lists/every-session.json"), b"{}").unwrap());
    assert!(new.contains("run/lists/every-session.json has no entry"), "{new}");
    let long = refused(|| files::write_atomic(&at("run/socket.key"), &[b' '; 5000]).unwrap());
    assert!(long.contains("run/socket.key would be 5000 bytes"), "{long}");
    assert!(!at("run/lists/every-session.json").exists());
    // In a folder laid out as a home it's an error, noted there for the scenario.
    fs::write(at("folder-version.json"), "{}").unwrap();
    assert!(files::write_atomic(&at("run/lists/every-session.json"), b"{}").is_err());
    assert!(fs::read_to_string(at(kept::REFUSED)).unwrap().contains("every-session"));
    // A project's own files are nothing to it.
    files::write_atomic(&tempfile::tempdir().unwrap().path().join("notes/anything.json"), b"{}").unwrap();
}

#[test]
fn a_table_without_an_entry_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let new = refused(|| {
        fs::create_dir(home.path().join("box")).unwrap();
        let made = |db: &rusqlite::Connection| db.execute_batch("CREATE TABLE every_session(id TEXT)");
        sqlite::open_wal(&home.path().join("box/settings.db"), Duration::ZERO, "settings", &[made]).unwrap();
    });
    assert!(new.contains("the table every_session of box/settings.db has no entry"), "{new}");
}

/// The shipped lines of every crate's sources, by file: tests and comments are left out.
fn sources() -> BTreeMap<String, String> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut found = BTreeMap::new();
    let mut folders: Vec<_> = fs::read_dir(&crates).unwrap().map(|entry| entry.unwrap().path().join("src")).collect();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().map(Result::unwrap) {
            let path = entry.path();
            let name = entry.file_name().into_string().unwrap();
            if entry.file_type().unwrap().is_dir() {
                if name != "tests" { folders.push(path); }
            } else if name.ends_with(".rs") && !["tests.rs", "test.rs"].contains(&name.as_str()) && !name.ends_with("_tests.rs") && !name.ends_with("_test.rs") {
                let text = fs::read_to_string(&path).unwrap();
                let shipped = text.find("#[cfg(test)]\nmod ").map_or(&*text, |tests| &text[..tests]);
                let lines = shipped.lines().filter(|line| !line.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
                let name = path.strip_prefix(&crates).unwrap().components().map(|part| part.as_os_str().to_str().unwrap()).collect::<Vec<_>>().join("/");
                found.insert(name, lines);
            }
        }
    }
    found
}

/// What an earlier Kuvo kept, as the document or the code still names it: read or removed, and
/// written no more.
const ONLY_READ: &[&str] = &[
    "run/box-services.json", "run/browser-downloads", "run/connected", "run/lists/runs-on.json", "run/machine-helper",
    "run/machine-keeper", "run/notes", "run/present", "run/setup-merges", "run/sweep.pipe", "run/work-queue/categories.json",
    "run/work-queue/labels.json", "run/work/awaited", "agents/agents.ndjson", "box/found-folders.json",
    "box/run/keeper.json", "agents/x/agent/auth-profiles.json", "agents/usage/cursor-history", "run/adding.json", "run/awaited.json",
    "run/background.json", "run/decided.json", "run/deleted-there.json", "run/engine-swap.json", "run/keep-up.json",
    "run/machine-helper-job.json", "run/phone-trust.json", "run/reviews.json", "run/rows.json", "run/tools.json",
    "run/fleet-engine-hold.json", "run/mac-installing", "agents/usage/usage.json", "artifacts/log", "box/artifacts", "box/run",
    // (No files: what a release's record calls itself.)
    "box/1", "box/2",
];

/// Whether what's named so, a file or a folder, has an entry.
fn known(place: &str) -> bool {
    let place = place.trim_end_matches('/');
    // (A folder has something in it.)
    ["", "/x", "/x/x", ".json", "/x.json", "/x/x.json"].iter().any(|inside| kept::of(&format!("{place}{inside}")).is_some())
        || KEPT.iter().any(|entry| entry.place.replace('*', "x").starts_with(&format!("{place}/")))
        || ONLY_READ.contains(&place)
}

/// Every file or folder the code spells whole has an entry, whether or not a test ever writes it.
#[test]
fn what_the_code_names_has_an_entry() {
    let spelt = regex::Regex::new(r#""(?:home/)?((?:run/[^"\s\\]+)|(?:(?:agents|artifacts|bots|box|browser|group_chats|library|search-index|wakes)/[^"\s\\]+))""#).unwrap();
    // (One spelt without `run/`, as it is or by its constant's name.)
    let joined = regex::Regex::new(r#"\brun(?:\(\))?\s*\.join\(\s*(?:"([^"{}\\]+)"|([A-Z][A-Z_]+))\s*\)"#).unwrap();
    let mut missing = BTreeMap::new();
    for (source, text) in sources() {
        // (The documentation's map names our own sources.)
        if source.contains("declarations/kept") { continue; }
        for place in spelt.captures_iter(&text).map(|found| found[1].trim_end_matches('/').to_owned()) {
            let file = regex::Regex::new(r"\{[^}]*\}|\*+").unwrap().replace_all(&place, "x").into_owned();
            // (A name that's all in another constant is checked where that's written or read.)
            // (One in `run` can be spelt without it, as `agents/hold`.)
            let file = file.trim_end_matches("-wal").trim_end_matches("-shm");
            if file != "run/x" && !known(file) && !known(&format!("run/{file}")) {
                missing.insert(place, source.clone());
            }
        }
        for found in joined.captures_iter(&text) {
            let name = found.get(1).map(|name| name.as_str().to_owned()).or_else(|| {
                let constant = regex::Regex::new(&format!(r#"const {}: &str = "([^"]+)""#, &found[2])).unwrap();
                Some(constant.captures(&text)?[1].to_owned())
            });
            // (Of these a test build reads what a test puts there.)
            let of_a_test = |name: &str| name.starts_with("test-") || ["plan-limit-rows-fixture.json", "stage-blocker-ready"].contains(&name);
            if let Some(name) = name.filter(|name| !of_a_test(name) && !known(&format!("run/{name}"))) {
                missing.insert(format!("run/{name}"), source.clone());
            }
        }
    }
    assert!(missing.is_empty(), "no entry in places.rs for {missing:#?}");
}

/// COMPAT(2027-03-11): what's kept in a database now, by the name it had, and all that still reads or
/// removes the old file. Anything else would find it gone. Goes with `replaced.rs`.
const REPLACED: &[(&str, &[&str])] = &[
    ("worktrees.json", &["kuvo_store/src/work.rs"]),
    ("work/told.json", &["kuvo_store/src/work.rs"]),
    ("work/background.json", &["kuvo_store/src/replaced.rs", "kuvo_setup/src/installer/queue_work.rs"]),
    ("insights-kept-rust.json", &["kuvo_store/src/replaced.rs"]),
    ("lists/sessions.json", &["kuvo_store/src/replaced.rs", "kuvo_store/src/session_seed/old.rs"]),
    ("sessions-v1.sqlite", &["kuvo_store/src/replaced.rs", "kuvo_store/src/session_seed/old.rs"]),
    ("library-v1.json", &["kuvo_store/src/peer_copies.rs"]),
    ("archives-v1.json", &["kuvo_store/src/peer_copies.rs", "kuvo_peers/src/setup_lists/archives.rs"]),
    ("archives-changes-v1", &["kuvo_store/src/peer_copies.rs"]),
];

#[test]
fn only_what_takes_an_old_file_in_names_it() {
    let sources = sources();
    let mut others = Vec::new();
    for (old, theirs) in REPLACED {
        for source in *theirs {
            assert!(sources[*source].contains(old), "{source} names {old} no more: take it off the list");
        }
        // (The move makes a home as 0.7.2 kept it, taken in as that opens.)
        others.extend(sources.iter().filter(|(source, text)| {
            text.contains(old) && !theirs.contains(&source.as_str()) && !source.starts_with("kuvo_move/") && !source.contains("/declarations/")
        }).map(|(source, _)| format!("{source}: {old}")));
    }
    assert!(others.is_empty(), "it's kept elsewhere now, as docs/architecture/kept-files.md says: {others:#?}");
}

/// Everything is written by `kuvo_store::files` and `kuvo_store::sqlite`, which know the list.
/// These write by themselves (a program unpacked, a project's files, a log another program holds)
/// and may only become fewer: a scenario still finds what they leave.
#[test]
fn nothing_new_writes_around_the_shared_writers() {
    let known: BTreeMap<&str, usize> = include_str!("direct-writes.txt").lines()
        .filter_map(|line| line.rsplit_once(' ')).map(|(file, count)| (file, count.parse().unwrap())).collect();
    let direct = regex::Regex::new(r"\b(?:std::|tokio::)?fs::(?:write|copy|rename|hard_link)\s*\(|\bFile::(?:create(?:_new)?|options)\s*\(|\bOpenOptions::new\s*\(|\bConnection::open\w*\s*\(").unwrap();
    let found: BTreeMap<String, usize> = sources().into_iter()
        .map(|(source, text)| (source, direct.find_iter(&text).count())).filter(|(_, count)| *count > 0).collect();
    let list = found.iter().map(|(file, count)| format!("{file} {count}\n")).collect::<String>();
    if std::env::var_os("KUVO_TEST_WRITE_KEPT").is_some() {
        fs::write(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/direct-writes.txt"), &list).unwrap();
        return;
    }
    let more: Vec<_> = found.iter().filter(|(file, count)| known.get(file.as_str()).copied().unwrap_or(0) < **count).collect();
    assert!(more.is_empty(), "write with kuvo_store::files or kuvo_store::sqlite: {more:#?}");
    assert!(known.iter().all(|(file, count)| found.get(*file) == Some(count)), "fewer write by themselves now: direct-writes.txt should be\n{list}");
}
