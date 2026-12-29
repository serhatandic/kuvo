use super::*;
use serde_json::json;
use std::time::Duration;

/// The conversations here: each one's stamp and messages (none: it can't be read), and which were read.
#[derive(Default)]
struct Conversations {
    here: Mutex<BTreeMap<String, (Option<String>, Option<Value>)>>,
    read: Mutex<Vec<String>>,
}

impl Conversations {
    fn set(&self, id: &str, stamp: Option<&str>, says: Option<&str>) {
        let rows = says.map(|text| json!([{ "id": "msg_1", "type": "user", "text": text }]));
        self.here.lock().unwrap().insert(id.into(), (stamp.map(str::to_owned), rows));
    }

    fn read(&self) -> Vec<String> { std::mem::take(&mut *self.read.lock().unwrap()) }
}

impl AttachmentSource for Conversations {
    fn conversations(&self) -> AttachmentRead<'_, BTreeMap<String, Option<String>>> {
        Box::pin(async { Ok(self.here.lock().unwrap().iter().map(|(id, (stamp, _))| (id.clone(), stamp.clone())).collect()) })
    }
    fn transcript<'a>(&'a self, session: &'a str, mut visit: AttachmentVisitor) -> AttachmentRead<'a, ()> {
        Box::pin(async move {
            let (stamp, rows) = self.here.lock().unwrap()[session].clone();
            let again = self.read.lock().unwrap().iter().any(|read| read == session);
            // (One being written counts once: each look reads it, and what any test here saves has
            // the clean-up look again.)
            if stamp.is_some() || !again {
                self.read.lock().unwrap().push(session.to_owned());
            }
            if stamp.is_none() && !again {
                // It's being written: something is saved while it's read, so the clean-up looks again.
                drop(attachment_changes::begin());
            }
            let rows = rows.ok_or_else(|| io::Error::other("unreadable"))?;
            visit(rows.as_array().unwrap());
            Ok(())
        })
    }
    fn protected(&self, _: &str) -> bool { false }
}

struct Here { home: tempfile::TempDir, conversations: Arc<Conversations> }

impl Here {
    /// Conversations `ses_a` to `ses_d`, of which `ses_a` names a file of `ses_shared`, deleted before.
    fn new() -> Self {
        let here = Self { home: tempfile::tempdir().unwrap(), conversations: Arc::default() };
        let shared = here.files("ses_shared");
        here.conversations.set("ses_a", Some("1"), Some(&format!("Read {}", shared.display())));
        for id in ["ses_b", "ses_c", "ses_d"] {
            here.conversations.set(id, Some("1"), Some("Hello"));
        }
        here
    }

    fn files(&self, id: &str) -> PathBuf {
        let file = self.home.path().join("attachments").join(id).join("copy/notes.txt");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, id).unwrap();
        file
    }

    /// The box as it starts.
    fn engine(&self) -> Engine {
        Engine::new(self.home.path().to_owned(), Default::default()).unwrap().with_attachment_source(self.conversations.clone(), None)
    }

    async fn delete(&self, engine: &Engine, id: &str) {
        self.conversations.here.lock().unwrap().remove(id);
        engine.deleted_attachments(id);
        let folder = self.home.path().join("attachments").join(id);
        for _ in 0..1000 {
            if !folder.exists() { return; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the files of {id} stayed");
    }
}

// The revision and writer lock protect one resident. Parallel tests in the same
// process would make even an idle home look busy enough to abandon a sweep.
macro_rules! resident_test {
    ($name:ident, $body:block) => {
        #[tokio::test]
        async fn $name() {
            let module = module_path!().split_once("::").unwrap().1;
            let test = format!("{module}::{}", stringify!($name));
            if std::env::var("KUVO_TEST_SWEEP").as_deref() == Ok(test.as_str()) {
                $body
            } else {
                let child = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", &test, "--nocapture"])
                    .env("KUVO_TEST_SWEEP", &test)
                    .output().unwrap();
                let log = String::from_utf8_lossy(&child.stdout);
                assert!(child.status.success() && log.contains("1 passed"),
                    "{test}: {log}\n{}", String::from_utf8_lossy(&child.stderr));
            }
        }
    };
}

resident_test!(a_deletion_reads_only_what_changed_and_a_file_another_conversation_names_stays_until_it_doesnt, {
    let here = Here::new();
    let (shared, orphan) = (here.files("ses_shared"), here.files("ses_orphan"));
    here.files("ses_b");
    here.files("ses_c");
    let engine = here.engine();
    engine.reconcile_attachments().await.unwrap();
    assert!(!orphan.exists() && shared.exists());
    assert_eq!(here.conversations.read(), ["ses_a", "ses_b", "ses_c", "ses_d"]);

    here.delete(&engine, "ses_b").await;
    assert_eq!(here.conversations.read(), [""; 0], "nothing changed since");
    // After a restart too, and one that's being written is always read.
    let engine = here.engine();
    here.conversations.set("ses_d", None, Some("Hello"));
    here.delete(&engine, "ses_c").await;
    assert_eq!(here.conversations.read(), ["ses_d"]);
    assert!(shared.exists());

    here.conversations.set("ses_a", Some("2"), Some("It's rewound"));
    engine.reconcile_attachments().await.unwrap();
    assert_eq!(here.conversations.read(), ["ses_a", "ses_d"]);
    assert!(!shared.exists());
});

resident_test!(nothing_goes_while_a_conversation_cant_be_read_and_a_restart_goes_on_from_there, {
    let here = Here::new();
    let (shared, orphan) = (here.files("ses_shared"), here.files("ses_orphan"));
    here.conversations.set("ses_c", Some("1"), None);
    assert!(here.engine().reconcile_attachments().await.is_err());
    assert!(orphan.exists() && shared.exists());
    assert_eq!(here.conversations.read(), ["ses_a", "ses_b", "ses_c"]);

    here.conversations.set("ses_c", Some("1"), Some(&format!("And {}", orphan.display())));
    here.engine().reconcile_attachments().await.unwrap();
    assert_eq!(here.conversations.read(), ["ses_c", "ses_d"]);
    assert!(orphan.exists() && shared.exists());
});

resident_test!(one_branch_write_cannot_exhaust_the_sweep, {
    let here = Here::new();
    let inherited = here.files("ses_parent");
    let orphan = here.files("ses_orphan");
    let engine = here.engine();
    // One publication stays open longer than any number of cached scans.
    // Let the runtime finish its runnable work before advancing the clock.
    let branch = attachment_changes::begin();
    tokio::time::pause();
    let mut sweeping = std::pin::pin!(engine.reconcile_attachments());
    let early = tokio::time::timeout(Duration::from_secs(1), &mut sweeping).await;
    assert!(early.is_err(), "sweep ended during the write: {early:?}");
    assert_eq!(here.conversations.read(), ["ses_a", "ses_b", "ses_c", "ses_d"]);
    assert!(orphan.exists() && inherited.exists());

    // Deletions while the sweep waits go together in the next turn.
    let later = [here.files("ses_later"), here.files("ses_last")];
    engine.deleted_attachments("ses_later");
    engine.deleted_attachments("ses_last");
    assert!(tokio::time::timeout(Duration::from_secs(1), &mut sweeping).await.is_err());
    assert_eq!(engine.deleted_now.lock().unwrap().deleted.len(), 2);
    here.conversations.set("ses_branch", Some("1"), Some(&inherited.to_string_lossy()));
    drop(branch);
    sweeping.await.unwrap();
    assert!(inherited.exists());
    assert!(!orphan.exists());
    let _turn = engine.turn("attachment-retention").await;
    assert!(later.iter().all(|file| !file.exists()));
});

resident_test!(a_file_a_group_chat_names_stays, {
    let here = Here::new();
    let (posted, orphan) = (here.files("ses_posted"), here.files("ses_orphan"));
    let group = here.home.path().join("groups/grp_x");
    std::fs::create_dir_all(&group).unwrap();
    std::fs::write(group.join("messages.json"), json!([{ "text": format!("Look at {}", posted.display()) }]).to_string()).unwrap();
    here.engine().reconcile_attachments().await.unwrap();
    assert!(posted.exists() && !orphan.exists());
});

resident_test!(a_file_a_message_that_waits_has_stays_until_the_message_left, {
    use kuvo_store::messages::{Messages, done, line::{self, Message, Of, State}};
    let here = Here::new();
    let [kept, waiting, sending, orphan] = ["ses_kept", "ses_waiting", "ses_sending", "ses_orphan"].map(|id| here.files(id));
    let named = |file: &Path| json!({ "message": { "files": [{ "uri": format!("file://{}", file.display()), "inline": true }] } });
    let one = |id: &str, state, file: &Path| Message { id: id.into(), state, input: named(file).to_string() };
    let (queued, lined, begun) = (one("msg_1", State::Kept, &kept), one("msg_2", State::Waiting, &waiting), named(&sending));
    let messages = Messages::of(here.home.path());
    messages.change(move |db| {
        line::set_messages(db, Of::Queue, "ses_a", &[queued], &[])?;
        line::set_messages(db, Of::Line, "ses_a", &[lined], &[])?;
        done::begin(db, "send", "one", None, &begun, done::Made::Lately)
    }).await.unwrap();
    here.engine().reconcile_attachments().await.unwrap();
    assert_eq!([&kept, &waiting, &sending, &orphan].map(|file| file.exists()), [true, true, true, false]);

    messages.change(|db| {
        line::set_messages(db, Of::Queue, "ses_a", &[], &[])?;
        line::set_messages(db, Of::Line, "ses_a", &[], &["msg_2".into()])?;
        done::answer(db, "send", "one", None, &json!({}), 1, done::Made::Lately)
    }).await.unwrap();
    here.engine().reconcile_attachments().await.unwrap();
    assert_eq!([&kept, &waiting, &sending].map(|file| file.exists()), [false; 3]);
});

resident_test!(a_file_a_wake_up_a_watch_or_a_bots_job_names_stays_as_long_as_that_does, {
    use kuvo_store::{files, sqlite, wakes::{Database, Done, Reading, Undo, Wake, Watch}};
    let here = Here::new();
    let home = here.home.path();
    let names = ["ses_earlier", "ses_wake", "ses_watch", "ses_job", "ses_undone", "ses_before", "ses_canceled"];
    let [earlier, wake, watch, job, undone, before, canceled] = names.map(|id| here.files(id));
    let all = [&earlier, &wake, &watch, &job, &undone, &before, &canceled];
    let is_there = || all.map(|file| file.exists());
    let said = |file: &Path| format!("Go on with {}", file.display());
    // As the version before kept a wake-up, and the job of a bot with its copies.
    std::fs::create_dir_all(home.join("wakes/ses_a/wakes")).unwrap();
    std::fs::write(home.join("wakes/ses_a/session"), "ses_a").unwrap();
    std::fs::write(home.join("wakes/ses_a/wakes/1800000000-Old"), said(&earlier)).unwrap();
    let records = [("bots/bot_a/bot.json", &job), ("run/undone/ses_a.json", &undone), ("run/proposals/und_a.json", &before)];
    for (record, file) in records {
        let looked = attachment_changes::revision();
        files::write_secret(&home.join(record), json!({ "job": { "details": said(file) } }).to_string().as_bytes()).unwrap();
        assert_eq!(attachment_changes::if_unchanged(looked, || ()), None, "{record}");
    }
    let orphan = here.files("ses_orphan");
    here.engine().reconcile_attachments().await.unwrap();
    assert_eq!((is_there(), orphan.exists()), ([true, false, false, true, true, true, false], false), "nothing names three of them yet");

    // In the database, which counts once this version stays.
    for id in ["ses_wake", "ses_watch", "ses_canceled"] { here.files(id); }
    let looked = attachment_changes::revision();
    Database::of(home).write::<_, sqlite::Error>(|tables| {
        tables.put_place(&kuvo_store::wakes::Place { id: "bot_a".into(), ..Default::default() })?;
        tables.put_wake("bot_a", &Wake {
            letters: "Wk".into(), name: "1800000000-Wk".into(), due: Some(1_800_000_000), repeat: None, note: said(&wake), summary: None, made: 1, sending: None,
        })?;
        assert_eq!(attachment_changes::if_unchanged(looked, || ()), None, "it isn't saved yet");
        tables.put_watch("bot_a", &Watch {
            letters: "Wt".into(), every: "5m".into(), check: format!("cat '{}'", watch.display()), note: "Look".into(), summary: None, next: 1, reading: Reading::default(),
        })?;
        tables.put_undo("bot_a", &Undo { id: "Nt".into(), at: 1, what: Done::Noted { on: "Wk".into(), note: said(&canceled) } })?;
        tables.put_state("files", "taken")
    }).unwrap();
    here.engine().reconcile_attachments().await.unwrap();
    assert_eq!(is_there(), [false, true, true, true, true, true, true]);

    Database::of(home).write::<_, sqlite::Error>(|tables| tables.cancel_all("bot_a")).unwrap();
    for (record, _) in records { std::fs::remove_file(home.join(record)).unwrap(); }
    here.engine().reconcile_attachments().await.unwrap();
    assert_eq!(is_there(), [false; 7]);
});

resident_test!(whats_kept_of_the_conversations_is_made_again_when_its_damaged, {
    let here = Here::new();
    let shared = here.files("ses_shared");
    here.engine().reconcile_attachments().await.unwrap();
    here.conversations.read();
    let kept = here.home.path().join("agents/attachment-uses.sqlite");
    std::fs::write(&kept, "not a database, and longer than a header of one hundred bytes, so that it's read as a damaged one ".repeat(20)).unwrap();
    let orphan = here.files("ses_orphan");
    here.engine().reconcile_attachments().await.unwrap();
    assert_eq!(here.conversations.read().len(), 4);
    assert!(!orphan.exists() && shared.exists());
});

#[test]
fn a_file_is_found_however_its_path_is_written() {
    let mut names = BTreeSet::new();
    for text in [
        "/home/me/.kuvo-code/attachments/ses_Plain/x.png",
        "file:///home/me/%2Ekuvo-code/%61ttachments/ses_encoded/x.png",
        r"C:\\Users\\me\\.kuvo-code\\attachments\\ses_windows\\x.png",
        r"C:\\\\me\\\\attachments\\\\ses_nested\\\\x.png",
        "attachments/ses_one/a and attachments/ses_two/b",
        "attachments/ses_unfinished",
        "attachments/notes/x.png",
    ] {
        named(text, &mut names);
    }
    assert_eq!(names.into_iter().collect::<Vec<_>>(), ["ses_encoded", "ses_nested", "ses_one", "ses_plain", "ses_two", "ses_windows"]);
}

resident_test!(saved_files_named_only_by_bot_memory_stay_until_the_memory_goes, {
    let here = Here::new();
    let home = here.home.path();
    let sources = [
        "bots/bot_a/MEMORY.md", "bots/bot_b/memory/notes/first.md",
        "trash/20261228-123456-2/bot_c/memory/old.md", "trash/20261228-123456-2/bot_d/MEMORY.md",
        "trash/notes/note_a/old.md",
    ];
    let kept = ["ses_first", "ses_second", "ses_third", "ses_fourth", "ses_fifth"].map(|id| here.files(id));
    for (path, file) in sources.iter().zip(&kept) {
        let before = attachment_changes::revision();
        kuvo_store::files::write_secret(&home.join(path), file.to_string_lossy().as_bytes()).unwrap();
        assert!(attachment_changes::if_unchanged(before, || ()).is_none());
    }
    let orphan = here.files("ses_orphan");
    here.engine().reconcile_attachments().await.unwrap();
    assert_eq!(kept.each_ref().map(|path| path.exists()), [true; 5]);
    assert!(!orphan.exists());
    for path in sources { std::fs::remove_file(home.join(path)).unwrap(); }
    let large = home.join("bots/bot_a/MEMORY.md");
    let mut bytes = vec![b' '; 64 * 1024 + 17 * 60 * 1024 - 3];
    bytes.extend_from_slice(b"attachments/ses_first/copy/notes.txt");
    std::fs::write(&large, bytes).unwrap();
    let memory = home.join("bots/bot_b/memory");
    std::fs::write(memory.join("picture.png"), vec![0u8; 1024 * 1024 + 1]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = home.join("outside");
        std::fs::write(&outside, "attachments/ses_second/copy/notes.txt").unwrap();
        symlink(outside, memory.join("link.md")).unwrap();
    }
    here.engine().reconcile_attachments().await.unwrap();
    assert_eq!(kept.each_ref().map(|path| path.exists()), [true, false, false, false, false]);
    std::fs::remove_file(large).unwrap();
    here.engine().reconcile_attachments().await.unwrap();
    assert!(kept.iter().all(|path| !path.exists()));
});

#[cfg(unix)]
resident_test!(saved_files_named_only_in_notes_with_native_file_names_are_kept, {
    let here = Here::new();
    let memory = here.home.path().join("bots/bot_a/memory");
    let trash = here.home.path().join("trash/20261228-123456-2/bot_b/memory");
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStrExt;
    let notes = [
        (memory.join("2026-12-28 10:30.md"), here.files("ses_clock")),
        (trash.join("10:30").join("notes.md"), here.files("ses_trash")),
        #[cfg(target_os = "linux")]
        (memory.join(std::ffi::OsStr::from_bytes(b"topic-\xff.md")), here.files("ses_raw")),
    ];
    for (note, file) in &notes {
        std::fs::create_dir_all(note.parent().unwrap()).unwrap();
        std::fs::write(note, file.to_string_lossy().as_bytes()).unwrap();
    }
    let orphan = here.files("ses_orphan");
    here.engine().reconcile_attachments().await.unwrap();
    assert!(notes.iter().all(|(_, file)| file.exists()));
    assert!(!orphan.exists());
    for (note, _) in &notes { std::fs::remove_file(note).unwrap(); }
    here.engine().reconcile_attachments().await.unwrap();
    assert!(notes.iter().all(|(_, file)| !file.exists()));
});
