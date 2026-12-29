use super::*;
use super::super::read_header;
use std::sync::Mutex;

/// Where a conversation's taking in is to be cut off next, as by a crash or a full disk.
static CUTS: Mutex<Vec<(PathBuf, &str)>> = Mutex::new(Vec::new());

pub(super) fn cut_off(folder: &Path, step: &str) -> io::Result<()> {
    let mut cuts = CUTS.lock().unwrap();
    match cuts.iter().position(|(at, cut)| at == folder && *cut == step) {
        Some(at) => {
            cuts.remove(at);
            Err(ErrorKind::StorageFull.into())
        }
        None => Ok(()),
    }
}

type Meanwhile = Box<dyn FnOnce() + Send>;

/// What happens to a conversation as Kuvo gets to a step of its work on it.
static MEANWHILE: Mutex<Vec<(PathBuf, &str, Meanwhile)>> = Mutex::new(Vec::new());

pub(in super::super) fn meanwhile(folder: &Path, step: &str) {
    let mut all = MEANWHILE.lock().unwrap();
    let next = all.iter().position(|(at, before, _)| at == folder && *before == step).map(|at| all.remove(at));
    drop(all);
    if let Some((_, _, happens)) = next {
        happens();
    }
}

const ID: &str = "ses_noted";

struct Computer {
    home: tempfile::TempDir,
    store: SessionStore,
}

impl Computer {
    /// One with a conversation whose `agent.json` an earlier Kuvo wrote.
    async fn with(agent: Value) -> Self {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().join("agents/sessions"));
        let header = json!({"id": ID, "location": {"directory": home.path()}, "time": {"created": 1, "updated": 1}});
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        let rows = ["msg_1", "msg_2", "msg_3"].map(|id| json!({"id": id, "type": "user", "text": id}));
        assert!(store.write_messages(ID, rows.to_vec()).await.unwrap());
        let computer = Self { home, store };
        std::fs::write(computer.folder().join("agent.json"), agent.to_string()).unwrap();
        computer
    }
    fn folder(&self) -> PathBuf {
        self.store.folder(ID).unwrap()
    }
    fn agent(&self) -> Value {
        read_agent(&self.folder()).unwrap().into()
    }
    /// The version of the conversation's database.
    fn version(&self) -> u32 {
        let db = sqlite::open_agent_index(&self.folder().join(TRANSCRIPT), Duration::from_secs(1)).unwrap();
        db.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap()
    }
    /// All that's noted.
    fn all(&self) -> Value {
        read(&self.folder(), |undo| Ok(serde_json::to_value(undo.all()?)?)).unwrap()
    }
    async fn note(&self, message: &'static str) -> io::Result<()> {
        self.store.change_undo(ID, move |undo| undo.set(About::Files, message, &Note::begun("tree".into(), now()))).await
    }
    fn trial(&self, on: bool) {
        let mark = self.home.path().join("run/test-storage-trial");
        std::fs::create_dir_all(mark.parent().unwrap()).unwrap();
        if on { std::fs::write(mark, "").unwrap() } else { std::fs::remove_file(mark).unwrap() }
    }
}

use crate::turn_projection::now;

/// As beta 104 leaves it, after two turns with Codex and one with Claude.
fn from_before() -> Value {
    let at = now() - 60_000;
    json!({
        "inbox": [],
        "threads": {
            "codex-cli": {"state": {"codexThread": "thr"}, "seen": "msg_2", "beforePrompts": {
                "msg_1": {"seen": null, "seenSteers": []}, "msg_2": {"seen": "msg_1", "seenSteers": ["msg_s"]}}},
            "claude-code": {"state": {}, "beforePrompts": {"msg_2": {"seen": "msg_1", "seenSteers": []}}},
        },
        "snapshots": {
            "msg_1": {"before": "one", "at": at, "files": ["a.txt"], "after": "two", "until": at + 5},
            "msg_2": {"before": "two", "at": at + 10},
        },
        "memoryNotes": {"since": at, "turns": {"msg_1": {"before": "memory", "at": at, "files": [], "after": "memory", "until": at + 5}}},
        "askWaits": {"other": 1},
    })
}

#[tokio::test]
async fn what_an_earlier_kuvo_noted_is_taken_in_once_wherever_thats_cut_off() {
    let first = Computer::with(from_before()).await;
    let noted = first.all();
    assert_eq!((noted["notes"].as_array().unwrap().len(), noted["places"].as_array().unwrap().len()), (3, 3));
    assert_eq!((first.agent(), first.version()), (from_before_kept(&first), 1), "reading takes nothing in");
    for step in ["", "before the rows are saved", "before agent.json is written"] {
        let computer = Computer::with(first.agent()).await;
        let folder = computer.folder();
        let aged = std::time::SystemTime::now() - Duration::from_secs(3600);
        kuvo_os::files::set_modified(&folder.join(TRANSCRIPT), aged).unwrap();
        if !step.is_empty() {
            CUTS.lock().unwrap().push((folder.clone(), step));
            let place = computer.store.undo_place(ID);
            let cut = computer.store.mutate_existing(ID, move |folder| place.ready(folder)).await;
            assert_eq!(cut.unwrap_err().kind(), ErrorKind::StorageFull, "{step}");
            assert_eq!(computer.all(), noted, "nothing is lost or there twice, cut off {step}");
            assert_eq!(computer.agent(), first.agent(), "{step}");
        }
        let place = computer.store.undo_place(ID);
        assert!(computer.store.mutate_existing(ID, move |folder| place.ready(folder)).await.unwrap());
        assert_eq!((computer.all(), computer.version()), (noted.clone(), VERSION), "{step}");
        assert_eq!(computer.agent(), json!({"inbox": [], "askWaits": {"other": 1}, "threads": {
            "codex-cli": {"state": {"codexThread": "thr"}, "seen": "msg_2"}, "claude-code": {"state": {}}}}), "{step}");
        let written = last_written(&folder).unwrap();
        assert!(written.duration_since(aged).unwrap_or_default() < Duration::from_secs(2), "it's as old as it was, cut off {step}");
        computer.note("msg_3").await.unwrap();
        assert_eq!(computer.all()["notes"].as_array().unwrap().len(), 4);
        assert!(!Old::is_in(computer.agent().as_object().unwrap()));
    }
}

/// Someone reads the conversation as its notes are taken in, so SQLite's log stays beside it. A turn
/// that was stopped an hour ago is still that old, and what the person changed since isn't its.
#[cfg(unix)]
#[tokio::test]
async fn a_turn_stopped_long_ago_isnt_recent_for_its_notes_being_taken_in_while_someone_reads() {
    let computer = Computer::with(json!({})).await;
    let (folder, project) = (computer.folder(), computer.home.path());
    std::fs::write(project.join("a.txt"), "before\n").unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(project).status().unwrap().success());
    let tree = computer.store.snapshots.take(project).await.unwrap().unwrap();
    std::fs::write(folder.join("agent.json"), json!({"snapshots": {"msg_2": {"before": tree, "at": now() - 3_600_000}}}).to_string()).unwrap();
    let reader = sqlite::open_agent_index(&folder.join(TRANSCRIPT), Duration::from_secs(1)).unwrap();
    assert!(!has_rows(&reader).unwrap());
    let aged = std::time::SystemTime::now() - Duration::from_secs(3600);
    kuvo_os::files::set_modified(&folder.join(TRANSCRIPT), aged).unwrap();
    std::fs::write(project.join("a.txt"), "the person's\n").unwrap();
    let place = computer.store.undo_place(ID);
    computer.store.mutate_existing(ID, move |folder| place.ready(folder)).await.unwrap();
    let log = std::fs::metadata(folder.join(format!("{TRANSCRIPT}-wal"))).unwrap();
    assert!(log.len() > 0, "the reader keeps the log there");
    computer.store.recover_snapshots(ID).await.unwrap();
    let note = undo_store(&computer).remove("msg_2").unwrap();
    assert_eq!((&note["failed"], &note["files"]), (&json!(true), &json!(null)), "{note}");
    drop(reader);
    assert!(last_written(&folder).unwrap() > aged + Duration::from_secs(3000), "a note written now is new");
}

/// Its record can't be written as the conversation goes to another project: it stays where it was,
/// with all that Undo has of it.
#[cfg(unix)]
#[tokio::test]
async fn a_move_to_a_project_that_fails_loses_no_notes() {
    use std::os::unix::fs::PermissionsExt;
    for trial in [false, true] {
        let computer = Computer::with(from_before()).await;
        let folder = computer.folder();
        let mut header: Value = serde_json::from_slice(&std::fs::read(folder.join("session.json")).unwrap()).unwrap();
        header["model"] = json!({"providerID": "opencode", "id": "test"});
        std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
        if trial { computer.trial(true) } else { computer.note("msg_3").await.unwrap() }
        let (noted, agent) = (computer.all(), computer.agent());
        // (Its log is there already, so the database can still be written.)
        let reader = sqlite::open_agent_index(&folder.join(TRANSCRIPT), Duration::from_secs(1)).unwrap();
        has_rows(&reader).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        let there = computer.home.path().join("project").display().to_string();
        let failed = computer.store.move_project(ID, there.clone(), Vec::new()).await;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(failed.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!((computer.all(), computer.agent()), (noted, agent), "on trial: {trial}");
        drop(reader);
        computer.store.move_project(ID, there, Vec::new()).await.unwrap().unwrap();
        assert_eq!(computer.all()["notes"].as_array().map_or(0, Vec::len), 0, "on trial: {trial}");
        assert_eq!(computer.agent()["threads"], json!({}));
    }
}

#[tokio::test]
async fn a_chat_becoming_a_project_in_its_own_folder_keeps_its_staged_undo() {
    let mut agent = from_before();
    agent["revertNow"] = json!("after");
    agent["revertFiles"] = json!(["a.txt"]);
    let computer = Computer::with(agent).await;
    let file = computer.folder().join("session.json");
    let mut header: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let here = header["location"]["directory"].as_str().unwrap().to_owned();
    header["metadata"] = json!({"kuvo":{"chat":here}});
    header["model"] = json!({"providerID":"opencode", "id":"test"});
    header["revert"] = json!({"messageID":"msg_2"});
    std::fs::write(file, header.to_string()).unwrap();
    let placed = computer.store.move_project(ID, here, Vec::new()).await.unwrap().unwrap();
    assert!(placed["metadata"]["kuvo"]["chat"].is_null());
    assert_eq!(placed["revert"], header["revert"]);
    assert_eq!(computer.agent()["revertNow"], "after");
    assert_eq!(computer.agent()["revertFiles"], json!(["a.txt"]));
}

/// Kuvo stops at any step of a move to a project: the conversation is in the one place with all that
/// Undo has of it, or in the other with none of that, which could be put into the wrong files there.
#[tokio::test]
async fn a_move_to_a_project_thats_stopped_keeps_the_notes_until_its_there() {
    for (trial, step, moved) in [
        (false, "before its new place is saved", false), (true, "before its new place is saved", false),
        (false, "before its notes go", true), (true, "before its notes go", true),
        (false, "before agent.json forgets the move", true),
    ] {
        let case = format!("on trial: {trial}, stopped {step}");
        let mut agent = from_before();
        let redo = json!({"revertNow":"after", "revertAt":now(), "revertFiles":["a.txt"], "revertTo":{"a.txt":"before"}});
        agent.as_object_mut().unwrap().extend(redo.as_object().unwrap().clone());
        let computer = Computer::with(agent).await;
        let folder = computer.folder();
        let mut header: Value = serde_json::from_slice(&std::fs::read(folder.join("session.json")).unwrap()).unwrap();
        header["model"] = json!({"providerID": "opencode", "id": "test"});
        header["revert"] = json!({"messageID":"msg_2"});
        std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
        if trial { computer.trial(true) } else { computer.note("msg_3").await.unwrap() }
        let noted = computer.all()["notes"].clone();
        let there = computer.home.path().join("project").display().to_string();
        MEANWHILE.lock().unwrap().push((folder.clone(), step, Box::new(|| panic!("Kuvo stops"))));
        computer.store.move_project(ID, there.clone(), Vec::new()).await.unwrap_err();
        let place = |computer: &Computer| read_header(&computer.folder(), ID).unwrap().unwrap().directory().unwrap().to_owned();
        assert_eq!(place(&computer) == there, moved, "{case}");
        if !moved {
            // A rollback reads the file directly. It doesn't know resolve_redo.
            let raw: Value = serde_json::from_slice(&std::fs::read(folder.join("agent.json")).unwrap()).unwrap();
            for key in ["revertNow", "revertAt", "revertFiles"] {
                assert_eq!(raw.get(key), redo.get(key), "{case}: an earlier reader needs {key}");
            }
            assert!(raw.get("revertTo").is_none(), "rollback must not restore into the new project");
        }
        let assert_redo = || {
            let agent = computer.agent();
            for key in super::super::snapshot_notes::REVERT {
                assert_eq!(agent.get(key), if moved { None } else { redo.get(key) }, "{case}: {key}");
            }
        };
        assert_redo();
        let left = if moved { json!([]) } else { noted.clone() };
        let notes = |computer: &Computer| computer.all().get("notes").cloned().unwrap_or_else(|| json!([]));
        assert_eq!(notes(&computer), left, "{case}");
        // It goes on where it is, with what it has there.
        computer.store.change_undo(ID, |undo| undo.set(About::Files, "msg_new", &Note::begun("tree".into(), now()))).await.unwrap();
        assert_eq!(notes(&computer).as_array().unwrap().len(), left.as_array().unwrap().len() + 1, "{case}");
        assert_eq!(computer.agent().get(MOVING), None, "{case}");
        assert_redo();
        computer.store.move_project(ID, there.clone(), Vec::new()).await.unwrap().unwrap();
        assert_eq!((place(&computer), notes(&computer).as_array().unwrap().len()), (there, usize::from(moved)), "{case}");
    }
}

/// Undo looks for the notes just as they're taken in.
#[tokio::test]
async fn the_notes_are_found_while_theyre_being_taken_in() {
    let computer = Computer::with(from_before()).await;
    let (folder, noted) = (computer.folder(), computer.all());
    let (place, at) = (computer.store.undo_place(ID), folder.clone());
    MEANWHILE.lock().unwrap().push((folder, "between its two places", Box::new(move || place.ready(&at).unwrap())));
    assert_eq!(computer.all(), noted);
    assert_eq!((computer.all(), computer.version()), (noted, VERSION), "they were taken in meanwhile");
}

/// `agent.json` as it was put there.
fn from_before_kept(computer: &Computer) -> Value {
    serde_json::from_slice(&std::fs::read(computer.folder().join("agent.json")).unwrap()).unwrap()
}

#[tokio::test]
async fn an_earlier_kuvo_refuses_a_conversation_with_these_rows() {
    let computer = Computer::with(json!({})).await;
    computer.note("msg_1").await.unwrap();
    let as_before = sqlite::open_wal_in_batch(
        &computer.folder().join(TRANSCRIPT), Duration::from_secs(1), "Coding-agent transcript", &[super::super::transcript_schema], None,
    );
    let refused = as_before.expect_err("it refuses").to_string();
    assert!(refused.contains("Coding-agent transcript"), "{refused}");
    // And this one goes on with it, version and all.
    assert!(computer.store.write_messages(ID, vec![json!({"id": "msg_4", "type": "user", "text": "more"})]).await.unwrap());
    assert_eq!(computer.version(), VERSION);
}

// While an update may still go back, the Kuvo it goes back to must find everything where it knows it.
#[tokio::test]
async fn while_an_update_is_on_trial_the_notes_stay_where_the_earlier_kuvo_reads_them() {
    let computer = Computer::with(from_before()).await;
    computer.trial(true);
    computer.note("msg_3").await.unwrap();
    let place = computer.store.undo_place(ID);
    computer.store.mutate_existing(ID, move |folder| place.change(folder, |undo| {
        undo.keep_place("codex-cli", "msg_3", &json!({"seen": "msg_2", "seenSteers": []}))
    })).await.unwrap();
    let agent = computer.agent();
    assert_eq!(agent["snapshots"].as_object().unwrap().len(), 3);
    assert_eq!(agent["snapshots"]["msg_3"]["before"], "tree");
    assert_eq!(agent["threads"]["codex-cli"]["beforePrompts"]["msg_3"], json!({"seen": "msg_2", "seenSteers": []}));
    assert_eq!(agent["memoryNotes"]["turns"].as_object().unwrap().len(), 1);
    assert_eq!(computer.version(), 1);
    let noted = computer.all();
    computer.trial(false);
    tokio::time::timeout(Duration::from_secs(30), computer.store.clone().take_in_undo_notes()).await.unwrap();
    assert_eq!((computer.all(), computer.version()), (noted, VERSION));
    assert!(!Old::is_in(computer.agent().as_object().unwrap()));
    // The next update's trial leaves the rows as they are.
    computer.trial(true);
    computer.note("msg_1").await.unwrap();
    assert!(!Old::is_in(computer.agent().as_object().unwrap()));
}

/// A send with a request no agent got saves its receipt in the record, where an update on trial has
/// this place too: neither write takes the other's.
#[tokio::test]
async fn a_prompts_place_and_its_receipt_are_both_kept() {
    for trial in [true, false] {
        let computer = Computer::with(json!({
            "missedPrompts": ["msg_1"], "threads": {"codex-cli": {"state": {}, "seen": "msg_2"}},
        })).await;
        if trial { computer.trial(true) }
        computer.store.handover(ID, "codex-cli", "msg_3", false, None).await.unwrap();
        let place = read(&computer.folder(), |undo| undo.place("codex-cli", "msg_3")).unwrap();
        assert_eq!(place, Some(json!({"seen": "msg_2", "seenSteers": []})), "on trial: {trial}");
        let agent = computer.agent();
        assert_eq!(agent["promptReceipts"]["msg_3"][0]["carried"], json!(["msg_1"]), "on trial: {trial}");
        assert_eq!(agent["threads"]["codex-cli"].get("beforePrompts").is_some(), trial);
    }
}

#[tokio::test]
async fn a_damaged_record_is_never_taken_for_an_empty_one() {
    // One that isn't JSON: nothing is changed, here or in the database.
    let computer = Computer::with(json!({})).await;
    let record = computer.folder().join("agent.json");
    std::fs::write(&record, r#"{"snapshots":{"msg_1":{"bef"#).unwrap();
    computer.note("msg_2").await.unwrap_err();
    assert_eq!(std::fs::read_to_string(&record).unwrap(), r#"{"snapshots":{"msg_1":{"bef"#);
    assert_eq!(computer.version(), 1);
    // Some of it is of another kind: that's kept as it came, and the rest counts.
    let computer = Computer::with(json!({
        "snapshots": {"msg_1": {"before": 7}, "msg_2": {"before": "two", "at": now()}},
        "memoryNotes": [1, 2],
        "threads": {"codex-cli": {"state": {}, "beforePrompts": "gone"}},
    })).await;
    computer.note("msg_3").await.unwrap();
    let notes = read(&computer.folder(), |undo| undo.notes(About::Files)).unwrap();
    assert_eq!(Vec::from_iter(notes.keys()), ["msg_2", "msg_3"]);
    assert!(computer.all()["notes"].as_array().unwrap().contains(&json!(["files", "msg_1", r#"{"before":7}"#])));
    let kept = read(&computer.folder(), |undo| undo.rows("SELECT name, kept, '' FROM undo_unread")).unwrap();
    assert_eq!(kept.iter().map(|(name, kept, _)| (name.as_str(), kept.as_str())).collect::<Vec<_>>(),
        [("beforePrompts:codex-cli", r#""gone""#), ("memoryNotes", "[1,2]")]);
}

#[tokio::test]
async fn a_note_older_than_undo_goes_back_keeps_only_its_time() {
    let day = 24 * 60 * 60 * 1000;
    let note = |at: u64| json!({"before": "one", "at": at, "files": ["a.txt"], "after": "two", "until": at + 5});
    let (old, week) = (now() - 9 * day, now() - 7 * day - 1000);
    let computer = Computer::with(json!({"snapshots": {"msg_1": note(old), "msg_2": note(week)}})).await;
    computer.note("msg_3").await.unwrap();
    let kept = undo_store(&computer);
    assert_eq!(kept["msg_1"], json!({"at": old, "failed": true}));
    assert_eq!(kept["msg_2"], note(week), "one just past the week stays whole for a day");
}

fn undo_store(computer: &Computer) -> BTreeMap<String, Value> {
    read(&computer.folder(), |undo| undo.rows("SELECT message, note, '' FROM undo_note")).unwrap()
        .into_iter().map(|(message, note, _)| (message, serde_json::from_str(&note).unwrap())).collect()
}

// An Edit takes a message and all after it, and what it takes comes back whole if it's cut off.
#[tokio::test]
async fn what_a_cut_takes_comes_back_as_it_was() {
    let mut before = from_before();
    let until = now();
    before["snapshots"]["msg_1"]["until"] = json!(until);
    before["snapshots"]["msg_2"] = json!({"before": "between", "at": until - 5, "files": [], "after": "two", "until": until});
    let computer = Computer::with(before).await;
    let place = computer.store.undo_place(ID);
    let was = computer.all();
    let (after, taken) = computer.store.mutate_existing_with(ID, move |folder| {
        let removed = BTreeSet::from(["msg_2", "msg_3"]);
        let taken = place.change(folder, |undo| undo.before_cut("msg_2", &removed))?;
        let slots = json!({"codex-cli": {}});
        place.change(folder, |undo| undo.cut("msg_2", &removed, slots.as_object()))?;
        let after = read(folder, |undo| undo.all())?;
        // (Once more changes nothing, as after a crash.)
        place.change(folder, |undo| undo.cut("msg_2", &removed, slots.as_object()))?;
        assert_eq!(serde_json::to_value(read(folder, |undo| undo.all())?)?, serde_json::to_value(&after)?);
        // The journal is JSON.
        place.change(folder, |undo| undo.put_back(&serde_json::from_slice(&serde_json::to_vec(&taken)?)?))?;
        Ok((after, taken))
    }).await.unwrap().unwrap();
    let left: BTreeMap<_, _> = after.notes.iter().map(|(about, message, note)| ((about.as_str(), message.as_str()), note.clone())).collect();
    assert_eq!(Vec::from_iter(left.keys().copied()), [("files", "msg_1"), ("memory", "msg_1")]);
    let first: Value = serde_json::from_str(&left[&("files", "msg_1")]).unwrap();
    assert_eq!((&first["after"], &first["until"]), (&json!("between"), &json!(until - 5)), "its turn ended where the cut is");
    assert_eq!(after.places, [("codex-cli".into(), "msg_1".into(), r#"{"seen":null,"seenSteers":[]}"#.into())]);
    assert_eq!(taken.places.len(), 3);
    let sorted = |all: Value| {
        let mut notes = all["notes"].as_array().unwrap().iter().map(|row| (row[0].to_string(), row[1].to_string(), serde_json::from_str::<Value>(row[2].as_str().unwrap()).unwrap())).collect::<Vec<_>>();
        notes.sort_by(|one, other| (&one.0, &one.1).cmp(&(&other.0, &other.1)));
        (notes, all["places"].clone(), all["since"].clone())
    };
    assert_eq!(sorted(computer.all()), sorted(was));
}

#[tokio::test]
async fn an_agent_that_starts_afresh_was_told_nothing_before() {
    let computer = Computer::with(from_before()).await;
    let place = computer.store.undo_place(ID);
    computer.store.mutate_existing(ID, move |folder| place.forget_agent(folder, "codex-cli")).await.unwrap();
    let left = computer.all()["places"].clone();
    assert_eq!(left.as_array().unwrap().iter().map(|row| row[0].as_str().unwrap()).collect::<Vec<_>>(), ["claude-code"]);
}

// That what a bot's memory was couldn't be kept is a note too, or the turn would read as one that
// changed nothing of it.
#[tokio::test]
async fn a_memory_that_couldnt_be_kept_stays_noted_for_a_week() {
    let day = 24 * 60 * 60 * 1000;
    let computer = Computer::with(json!({})).await;
    computer.store.change_undo(ID, move |undo| {
        undo.set(About::Memory, "msg_1", &Note::unknown(now() - 8 * day))?;
        undo.set(About::Memory, "msg_2", &Note::unknown(now() - day))?;
        undo.forget_memory_before(now() - 7 * day)
    }).await.unwrap();
    assert_eq!(Vec::from_iter(undo_store(&computer).into_keys()), ["msg_2"]);
}
