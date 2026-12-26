//! Files the agents read in other ways than a plain reader would, and answers that are gone.

use super::*;

/// The files `agents-project-starts-opencode.test.mjs` gives to the real OpenCode too.
fn table() -> Vec<Value> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../protocol/conformance/fixtures/project-starts-odd.json");
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

#[test]
fn what_an_agent_could_read_differently_is_never_nothing() {
    let mut wrong = Vec::new();
    for row in table() {
        let room = Room::new();
        for (file, text) in row["files"].as_object().unwrap() {
            // (A colon is no part of a name on Windows.)
            if cfg!(windows) && file.contains(':') {
                continue;
            }
            room.put(file, text.as_str().unwrap().replace("@MARK@", "date"));
        }
        let found = room.found();
        let expected = &row["entry"];
        let right = if expected.is_null() {
            found.entries.is_empty()
        } else {
            room.view().held() && found.entries.iter().any(|entry| {
                entry.kind.name() == expected["kind"] && entry.file == expected["file"].as_str().unwrap()
                    && expected["what"].as_str().is_none_or(|what| entry.what.contains(what))
                    && expected["connects"].as_bool().is_none_or(|connects| entry.connects == connects)
            })
        };
        if !right {
            wrong.push(format!("{}: {:?}", row["name"], said(&found)));
        }
        // What's handed on is what was found, and no server of a file that can't be read.
        for (file, servers) in &found.handed {
            let file = file.file_name().unwrap().to_string_lossy().into_owned();
            let names: Vec<_> = found.entries.iter().filter(|entry| entry.kind == Kind::Server && entry.file == file).map(|entry| entry.name.clone()).collect();
            assert_eq!(servers.as_object().unwrap().keys().cloned().collect::<Vec<_>>(), names, "{}", row["name"]);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What's in a header or settings that's plain is read as before.
#[test]
fn what_everyone_reads_the_same_is_read() {
    for text in [
        "{\"a\": \"{env:HOME}/x{file:key}\", // {env:HOME}, {file:none}\n /* one * two */ \"b\": [\"//\", \"/*\", {\"a\": 1,},],\r\n}",
        "\u{feff}{\"a\": \"{id} {env:HOME}\", \"b\": {\"a\": \"\\\\\", \"c\": \"\\\"}\"}}",
    ] {
        assert_eq!(plain::settings(text).as_ref().ok(), kuvo_store::settings::settings_object(text.as_bytes()).as_ref().ok(), "{text}");
        assert!(plain::settings(text).is_ok(), "{text}");
    }
    assert_eq!(plain::header("\u{feff}--- \r\na: b\r\n---\t\r\nText\n---\n"), Ok(Some(("\r\na: b\r\n", "Text\n---\n"))));
    assert_eq!(plain::header("---\n---"), Ok(Some(("\n", ""))));
    for none in ["", "Text\n---\nhooks: x\n---\n", "-- -\n"] {
        assert_eq!(plain::header(none), Ok(None), "{none}");
    }
    for odd in ["---", "----\na: b\n---\n", "---js\na\n---\n", "---\na: b\n----\n", "---\na: b\n ---\nx", "\u{feff}\u{feff}---\na: b\n---\n"] {
        // (A line of its own that begins further in ends it for one and not for another.)
        assert!(plain::header(odd).is_err(), "{odd:?}");
    }
}

#[test]
fn file_names_are_shown_on_one_line_with_nothing_hidden() {
    if cfg!(windows) {
        return;
    }
    let room = Room::new();
    room.put(".claude/commands/a\u{202e}b\nc.md", "Now: !`./tools/x\ty.sh`");
    room.put("tools/x\ty.sh", "date");
    let [entry] = &room.found().entries[..] else { panic!("{:?}", room.said()) };
    assert_eq!((entry.file.as_str(), entry.name.as_str()), (".claude/commands/a\\u{202e}b\\nc.md", "a\\u{202e}b\\nc"));
}

const HOOK: &str = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "date"}]}]}}"#;

/// The project as a conversation in Full Access goes by it.
fn in_full_access_at(room: &Room, folder: &Path) -> (bool, bool) {
    let mut view = room.view_at(folder, NOW);
    view.full_access = true;
    (view.held(), view.asks())
}

const STARTS: (bool, bool) = (false, false);
const ASKS: (bool, bool) = (true, true);
const HELD: (bool, bool) = (true, false);

fn denied() -> Room {
    let room = Room::new();
    room.put(".claude/settings.json", HOOK);
    assert_eq!(in_full_access_at(&room, &room.project()), STARTS);
    room.say(Answer::No);
    assert_eq!(in_full_access_at(&room, &room.project()), HELD);
    room
}

#[test]
fn a_no_that_is_gone_with_the_settings_has_everything_asked_again() {
    for start_over in [false, true] {
        let room = denied();
        let other = room.person().join("work/other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        put(&other.join(".claude/settings.json"), &HOOK.replace("Stop", "PreToolUse").replace("date", "date -u"));
        assert_eq!(in_full_access_at(&room, &other), STARTS);
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(room.home().join(format!("box/settings.db{end}")));
        }
        if start_over {
            // (New ones, with a choice of something else in them.)
            settings_store::change(&room.home(), settings_store::PINS, |pins| { pins.insert("one".into(), json!(1)); Ok(()) }).unwrap();
        }
        assert_eq!(in_full_access_at(&room, &room.project()), ASKS);
        assert_eq!(in_full_access_at(&room, &other), ASKS);
        // An answer counts for its project, and leaves the others asking.
        room.say(Answer::Yes);
        assert_eq!(in_full_access_at(&room, &room.project()), STARTS);
        assert_eq!(in_full_access_at(&room, &other), ASKS);
    }
}

#[test]
fn a_moved_renamed_or_copied_project_is_asked_about_after_a_no() {
    for (to, changed) in [("work/store", false), ("elsewhere/shop", true), ("work/store", true)] {
        let room = denied();
        let moved = room.person().join(to);
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::rename(room.project(), &moved).unwrap();
        if changed {
            put(&moved.join(".claude/settings.json"), &HOOK.replace("date", "date -u"));
        }
        assert_eq!(in_full_access_at(&room, &moved), ASKS, "{to}, {changed}");
    }
    // Another one with a hook, while the denied one is where it was.
    let room = denied();
    let other = room.person().join("work/other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    put(&other.join(".claude/settings.json"), &HOOK.replace("date", "date -u"));
    assert_eq!(in_full_access_at(&room, &other), STARTS);
    put(&other.join(".claude/settings.json"), HOOK);
    assert_eq!(in_full_access_at(&room, &other), ASKS);
}

#[test]
fn a_worktree_is_asked_about_while_nobody_can_say_whose_it_is() {
    let room = denied();
    std::fs::write(room.project().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let tree = room.person().join("trees/one");
    let git = room.project().join(".git/worktrees/one");
    put(&git.join("commondir"), "../..\n");
    put(&tree.join(".git"), &format!("gitdir: {}\n", git.display()));
    put(&tree.join(".claude/settings.json"), &HOOK.replace("Stop", "PreToolUse").replace("date", "date -u"));
    // Made by the person: Kuvo's list doesn't have it.
    assert_eq!(in_full_access_at(&room, &tree), ASKS);
    let list = room.home().join("box/worktrees.json");
    put(&list, &json!({"formatVersion": 1, "worktrees": [{"root": tree, "project": room.project()}]}).to_string());
    assert_eq!(in_full_access_at(&room, &tree), HELD);
    for damaged in ["{\"worktrees\": [", "[]", "{\"worktrees\": 1}"] {
        put(&list, damaged);
        assert_eq!(in_full_access_at(&room, &tree), ASKS, "{damaged}");
    }
}
