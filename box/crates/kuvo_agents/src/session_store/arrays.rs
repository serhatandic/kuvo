//! COMPAT(2027-03-11): An older release kept a conversation's messages as one array
//! (`messages.json`). Each is taken into its database and then removed, once every message in it was
//! found there as it was. One that differs (the conversation was undone or edited since) stays.
//! Goes when no supported upgrade, restore or move brings an array.

use std::time::{Duration, Instant};

use super::*;
use kuvo_os::timer_fires::{self, Timer};
use kuvo_store::kuvo_updates::on_trial;

/// After the box starts, and again while an update is on trial or the battery is spared.
const FIRST: Duration = Duration::from_secs(2 * 60);

/// What a disk keeps free beside a conversation taken in: with less, that waits.
const ROOM: u64 = 1 << 30;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Settled {
    /// Its database has all of it: the array is gone.
    Gone,
    /// This many of its messages aren't in the database as they were: the array stays.
    Differs(usize),
}

impl SessionStore {
    /// Settles the arrays there are, one conversation at a time. It rests twenty times as long as
    /// each took, so it never keeps a disk or a processor busy; what's left is what's still there.
    pub async fn settle_arrays(self) {
        // (Until the update is confirmed, the release before may need them.)
        self.settle_arrays_unless(|home| on_trial(home) || kuvo_os::power::sparing_battery(), kuvo_os::platform::available_space).await;
    }

    async fn settle_arrays_unless(self, not_now: impl Fn(&Path) -> bool, free: impl Fn(&Path) -> io::Result<u64>) {
        let Some(home) = self.home() else { return };
        timer_fires::sleep(Timer::TranscriptArraysRest, FIRST).await;
        let root = self.root.clone();
        let listed = tokio::task::spawn_blocking(move || with_arrays(&root)).await.map_err(io::Error::other).flatten();
        let arrays = match listed {
            Ok(arrays) => arrays,
            Err(error) => return eprintln!("Kuvo couldn't look for older transcripts: {error}"),
        };
        let mut no_room = 0;
        for (id, size) in arrays {
            // Taken in first. The array goes only after a rest: a reader that found no database just
            // before may be about to open it.
            for checked in [false, true] {
                while not_now(&home) {
                    timer_fires::sleep(Timer::TranscriptArraysRest, FIRST).await;
                }
                // (One already in its database only gives room back.)
                if !self.root.join(&id).join(TRANSCRIPT).exists() && free(&home).is_ok_and(|free| free < ROOM + 3 * size) {
                    no_room += 1;
                    break;
                }
                let began = Instant::now();
                let done = if checked {
                    self.settle_array(&id).await
                } else {
                    self.take_in_array(&id).await.map(|_| None)
                };
                let rest = (began.elapsed() * 20).clamp(Duration::from_millis(250), Duration::from_secs(60));
                timer_fires::sleep(Timer::TranscriptArraysRest, rest).await;
                match done {
                    Ok(Some(Settled::Differs(count))) => eprintln!("The older transcript of {id} stays: {count} of its messages differ."),
                    Ok(_) => {}
                    Err(error) => {
                        eprintln!("Kuvo couldn't take in the older transcript of {id}: {error}");
                        break;
                    }
                }
            }
        }
        if no_room > 0 {
            eprintln!("{no_room} older transcripts wait for room on the disk.");
        }
    }

    async fn take_in_array(&self, id: &str) -> io::Result<bool> {
        let (session, attachments) = (id.to_owned(), self.attachments());
        self.mutate_existing(id, move |folder| take_in(folder, &session, attachments.as_deref())).await
    }

    async fn settle_array(&self, id: &str) -> io::Result<Option<Settled>> {
        let (session, attachments) = (id.to_owned(), self.attachments());
        self.mutate_existing_with(id, move |folder| settle(folder, &session, attachments.as_deref())).await.map(Option::flatten)
    }
}

/// The conversations with an array, and its size.
fn with_arrays(root: &Path) -> io::Result<Vec<(String, u64)>> {
    let entries = match fs::read_dir(root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut arrays = Vec::new();
    for entry in entries {
        let entry = entry?;
        if let Some(id) = entry.file_name().to_str().filter(|id| valid_id(id))
            && let Ok(about) = fs::metadata(entry.path().join("messages.json"))
        {
            arrays.push((id.to_owned(), about.len()));
        }
    }
    Ok(arrays)
}

/// Takes the array in `folder`, whose lock is held, into its database, where there's none yet.
pub(super) fn take_in(folder: &Path, id: &str, attachments: Option<&Path>) -> io::Result<()> {
    if folder.join(TRANSCRIPT).try_exists()? || !folder.join("messages.json").try_exists()? {
        return Ok(());
    }
    write_messages_retaining(folder, Vec::new(), attachments.map(|path| (path, id)), None)
}

/// Removes the array in `folder`, whose lock is held, if its database has all of it. None without
/// both.
pub(super) fn settle(folder: &Path, id: &str, attachments: Option<&Path>) -> io::Result<Option<Settled>> {
    let (array, database) = (folder.join("messages.json"), folder.join(TRANSCRIPT));
    if !array.try_exists()? || !database.try_exists()? {
        return Ok(None);
    }
    // (A write meanwhile waits for it, however long it takes.)
    let _moving = MOVING_IN.begin(folder);
    let db = sqlite::open_agent_index(&database, Duration::from_secs(1)).map_err(io::Error::other)?;
    let differing = differing(&array, &db, id, attachments, false)?;
    drop(db);
    if differing > 0 {
        return Ok(Some(Settled::Differs(differing)));
    }
    files::remove_file_synced(&array)?;
    Ok(Some(Settled::Gone))
}

/// How many of the array's messages the database doesn't have at their place, with the same
/// content. What came after them there is fine.
fn differing(array: &Path, db: &rusqlite::Connection, id: &str, attachments: Option<&Path>, exact: bool) -> io::Result<usize> {
    use serde::de::{Error, SeqAccess, Visitor};
    struct Compare<'a, 'db> {
        saved: rusqlite::Rows<'db>,
        pictures: Option<(&'a Path, &'a str)>,
        exact: bool,
    }
    impl<'de> Visitor<'de> for Compare<'_, '_> {
        type Value = usize;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("saved transcript array")
        }
        fn visit_seq<A: SeqAccess<'de>>(mut self, mut rows: A) -> Result<usize, A::Error> {
            let mut differing = 0;
            while let Some(row) = rows.next_element::<Value>()? {
                let saved = match self.saved.next().map_err(A::Error::custom)? {
                    Some(saved) => {
                        let body = saved.get_ref(0).map_err(A::Error::custom)?.as_str().map_err(A::Error::custom)?;
                        Some(serde_json::from_str(body).map_err(A::Error::custom)?)
                    }
                    None => None,
                };
                if !saved.is_some_and(|saved| self.same(row, &saved)) {
                    differing += 1;
                }
            }
            if self.exact && self.saved.next().map_err(A::Error::custom)?.is_some() {
                differing += 1;
            }
            Ok(differing)
        }
    }
    impl Compare<'_, '_> {
        /// Pictures the array has as data are files in the database's: the same once they're there.
        fn same(&self, mut row: Value, saved: &Value) -> bool {
            row == *saved
                || self.pictures.is_some_and(|(attachments, id)| {
                    pictures::retain(attachments, id, &mut row) && row == *saved && pictures::whole(attachments, id, saved)
                })
        }
    }
    let mut query = db.prepare("SELECT body FROM message ORDER BY position").map_err(io::Error::other)?;
    let saved = query.query([]).map_err(io::Error::other)?;
    let mut reader = serde_json::Deserializer::from_reader(io::BufReader::new(fs::File::open(array)?));
    let differing = serde::de::Deserializer::deserialize_seq(&mut reader, Compare { saved, pictures: attachments.map(|path| (path, id)), exact })?;
    reader.end()?;
    Ok(differing)
}

/// Only a new, private move draft. The verified input and placement journal survive a
/// crash. No reader uses this file until the store has sealed it with the agent record.
pub(super) fn stage_move(stage: &tempfile::TempDir, id: &str, attachments: Option<&Path>) -> io::Result<files::NewPayload> {
    let folder = stage.path();
    let database = folder.join(TRANSCRIPT);
    let array = folder.join("messages.json");
    let draft = files::NewPayload::create(stage, TRANSCRIPT)?;
    let mut db = sqlite::open_for_move(&database, WRITE_BUSY)?;
    db.pragma_update(None, "synchronous", "OFF").map_err(io::Error::other)?;
    transcript_schema(&db).map_err(io::Error::other)?;
    db.pragma_update(None, "user_version", 1).map_err(io::Error::other)?;
    transcript_indexes(&mut db)?;
    let tx = db.transaction().map_err(io::Error::other)?;
    import_legacy(folder, &tx, attachments.map(|root| (root, id)))?;
    #[cfg(test)]
    carry::tests::at_cut("imported");
    tx.commit().map_err(io::Error::other)?;
    // No rows are written in WAL mode. Only the main file goes to the destination.
    let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0)).map_err(io::Error::other)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(io::Error::other("The moved transcript could not use WAL."));
    }
    db.close().map_err(|(_, error)| io::Error::other(error))?;
    #[cfg(test)]
    carry::tests::at_cut("closed");
    draft.file().set_modified(fs::metadata(&array)?.modified()?)?;
    let db = sqlite::open_index(&database, WRITE_BUSY)?;
    if differing(&array, &db, id, attachments, true)? != 0 {
        return Err(io::Error::new(ErrorKind::InvalidData, "The moved transcript differs from its messages."));
    }
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use serde_json::json;

    const ID: &str = "ses_old";

    struct Computer {
        home: tempfile::TempDir,
        store: SessionStore,
    }

    /// A computer with one conversation an older release kept as an array.
    async fn computer(rows: &Value) -> Computer {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().join("agents/sessions"));
        store
            .create(json!({"id": ID, "location": {"directory": home.path()}, "time": {"created": 1, "updated": 1}}).as_object().unwrap().clone())
            .await
            .unwrap();
        let computer = Computer { home, store };
        computer.put(rows);
        computer
    }

    impl Computer {
        fn folder(&self) -> PathBuf {
            self.store.folder(ID).unwrap()
        }

        fn array(&self) -> PathBuf {
            self.folder().join("messages.json")
        }

        fn put(&self, rows: &Value) {
            fs::write(self.array(), rows.to_string()).unwrap();
        }

        async fn messages(&self) -> Value {
            self.store.message_page(ID, None, 100, MessageOrder::OldestFirst).await.unwrap().unwrap().messages.into()
        }
    }

    fn rows() -> Value {
        json!([
            {"id": "msg_1", "type": "user", "text": "A question"},
            {"id": "msg_2", "type": "assistant", "content": [{"type": "text", "text": "An answer"}]},
            // (One ID twice, as some old transcripts have it.)
            {"id": "msg_2", "type": "assistant", "content": [{"type": "text", "text": "Another"}]},
        ])
    }

    #[tokio::test]
    async fn taking_in_an_old_transcript_keeps_the_header_shared_with_the_sidebar() {
        let computer = computer(&json!([
            {"id":"msg_1", "type":"assistant", "time":{"created":2, "completed":3}}
        ])).await;
        let store = &computer.store;
        let before = store.listing().await.unwrap();
        assert_eq!(before[0].shared_fields()["time"]["activity"], 3);
        store.take_in_array(ID).await.unwrap();
        assert_eq!(store.settle_array(ID).await.unwrap(), Some(Settled::Gone));
        let after = store.listing().await.unwrap();
        assert_eq!(before[0].shared_fields(), after[0].shared_fields());
        assert!(std::sync::Arc::ptr_eq(before[0].shared_fields(), after[0].shared_fields()));
        assert!(std::sync::Arc::ptr_eq(&before, &after));

        store.write_messages(ID, vec![json!({
            "id":"msg_2", "type":"assistant", "time":{"created":4, "completed":5}
        })]).await.unwrap();
        assert_eq!(store.listing().await.unwrap()[0].shared_fields()["time"]["activity"], 5);
    }

    #[tokio::test]
    async fn an_unopened_conversation_is_taken_in_and_its_array_goes() {
        let computer = computer(&rows()).await;
        let used = std::time::SystemTime::now() - Duration::from_secs(90 * 24 * 60 * 60);
        fs::File::options().write(true).open(computer.array()).unwrap().set_modified(used).unwrap();
        assert_eq!(computer.store.settle_array(ID).await.unwrap(), None, "not before it's taken in");
        computer.store.take_in_array(ID).await.unwrap();
        assert!(computer.array().exists());
        assert_eq!(computer.store.settle_array(ID).await.unwrap(), Some(Settled::Gone));
        assert!(!computer.array().exists());
        let modified = fs::metadata(computer.folder().join(TRANSCRIPT)).unwrap().modified().unwrap();
        assert!(modified.duration_since(used).unwrap_or_default() < Duration::from_secs(2), "it's as old as it was");
        assert_eq!(computer.messages().await, rows());
        assert_eq!(computer.store.settle_array(ID).await.unwrap(), None, "and there's nothing left to do");
    }

    #[tokio::test]
    async fn one_that_went_on_goes_and_one_undone_edited_or_unreadable_stays() {
        let computer = computer(&rows()).await;
        computer.store.write_messages(ID, vec![json!({"id": "msg_3", "type": "idle"})]).await.unwrap();
        let settled = async |array: Value| {
            computer.put(&array);
            computer.store.settle_array(ID).await.unwrap()
        };
        let mut edited = rows();
        edited[0]["text"] = "Another question".into();
        assert_eq!(settled(edited).await, Some(Settled::Differs(1)));
        let mut undone = rows();
        undone.as_array_mut().unwrap().extend([json!({"id": "msg_x", "type": "user"}), json!({"id": "msg_y", "type": "user"})]);
        assert_eq!(settled(undone).await, Some(Settled::Differs(2)));
        fs::write(computer.array(), "[{\"id\": \"msg_1\"").unwrap();
        computer.store.settle_array(ID).await.unwrap_err();
        assert!(computer.array().exists());
        assert_eq!(settled(rows()).await, Some(Settled::Gone));
        assert_eq!(computer.messages().await.as_array().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn an_array_with_a_picture_goes_only_once_the_picture_is_a_whole_file() {
        let data = base64::engine::general_purpose::STANDARD.encode(b"a made-up picture");
        let array = json!([{"id": "msg_1", "type": "user", "text": "Look", "files": [{"mime": "image/png", "data": data}]}]);
        let computer = computer(&array).await;
        computer.messages().await;
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(computer.array()).unwrap()).unwrap(), array, "opening it leaves the array as it was");
        let pictures = computer.home.path().join("attachments").join(ID).join("transcript-pictures");
        let picture = fs::read_dir(&pictures).unwrap().next().unwrap().unwrap().path();
        fs::write(&picture, b"a made-up pict").unwrap();
        assert_eq!(computer.store.settle_array(ID).await.unwrap(), Some(Settled::Differs(1)));
        // (One that's missing is saved again from the array.)
        fs::remove_file(&picture).unwrap();
        assert_eq!(computer.store.settle_array(ID).await.unwrap(), Some(Settled::Gone));
        assert_eq!(fs::read(&picture).unwrap(), b"a made-up picture");
    }

    #[tokio::test]
    async fn one_whose_edit_is_being_settled_waits() {
        let computer = computer(&rows()).await;
        let edit = computer.folder().join("edit-resend-v1.json");
        fs::write(&edit, "{}").unwrap();
        assert_eq!(computer.store.settle_array(ID).await.unwrap_err().kind(), ErrorKind::WouldBlock);
        assert!(computer.array().exists());
    }

    #[tokio::test(start_paused = true)]
    async fn the_arrays_go_after_the_updates_trial_and_one_that_stays_doesnt_hold_up_the_rest() {
        let computer = computer(&rows()).await;
        let broken = computer.store.root.join("ses_broken");
        fs::create_dir(&broken).unwrap();
        fs::write(broken.join("session.json"), json!({"id": "ses_broken"}).to_string()).unwrap();
        fs::write(broken.join("messages.json"), "[{").unwrap();
        let trial = computer.home.path().join("run/previous");
        fs::create_dir_all(trial.parent().unwrap()).unwrap();
        fs::write(&trial, "versions/before/bin").unwrap();
        let pass = tokio::spawn(computer.store.clone().settle_arrays_unless(on_trial, |_| Ok(u64::MAX)));
        tokio::time::sleep(FIRST * 10).await;
        assert!(computer.array().exists());
        fs::remove_file(&trial).unwrap();
        pass.await.unwrap();
        assert!(!computer.array().exists());
        assert!(broken.join("messages.json").exists());
    }

    #[tokio::test(start_paused = true)]
    async fn on_a_full_disk_only_what_gives_room_back_is_done() {
        let computer = computer(&rows()).await;
        computer.store.clone().settle_arrays_unless(|_| false, |_| Ok(ROOM)).await;
        assert!(computer.array().exists() && !computer.folder().join(TRANSCRIPT).exists());
        computer.store.take_in_array(ID).await.unwrap();
        computer.store.clone().settle_arrays_unless(|_| false, |_| Ok(0)).await;
        assert!(!computer.array().exists());
    }
}
