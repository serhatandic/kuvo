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

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Settled {
    /// It's in its database now. The array goes the next time: a reader that just found no database
    /// may be about to open it.
    TakenIn,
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
        self.settle_arrays_unless(|home| on_trial(home) || kuvo_os::power::sparing_battery()).await;
    }

    async fn settle_arrays_unless(self, not_now: impl Fn(&Path) -> bool) {
        let Some(home) = self.home() else { return };
        timer_fires::sleep(Timer::TranscriptArraysRest, FIRST).await;
        let root = self.root.clone();
        let listed = tokio::task::spawn_blocking(move || with_arrays(&root)).await.map_err(io::Error::other).flatten();
        let ids = match listed {
            Ok(ids) => ids,
            Err(error) => return eprintln!("Kuvo couldn't look for older transcripts: {error}"),
        };
        for id in ids {
            loop {
                while not_now(&home) {
                    timer_fires::sleep(Timer::TranscriptArraysRest, FIRST).await;
                }
                let began = Instant::now();
                let settled = self.settle_array(&id).await;
                match &settled {
                    Ok(Some(Settled::Differs(count))) => eprintln!("The older transcript of {id} stays: {count} of its messages differ."),
                    Ok(_) => {}
                    Err(error) => {
                        eprintln!("Kuvo couldn't take in the older transcript of {id}: {error}");
                        if disk_full(error) {
                            return;
                        }
                    }
                }
                let rest = (began.elapsed() * 20).clamp(Duration::from_millis(250), Duration::from_secs(60));
                timer_fires::sleep(Timer::TranscriptArraysRest, rest).await;
                if !matches!(settled, Ok(Some(Settled::TakenIn))) {
                    break;
                }
            }
        }
    }

    pub(super) async fn settle_array(&self, id: &str) -> io::Result<Option<Settled>> {
        let (session, attachments) = (id.to_owned(), self.attachments());
        self.mutate_existing_with(id, move |folder| settle(folder, &session, attachments.as_deref())).await.map(Option::flatten)
    }
}

fn with_arrays(root: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry?;
        if let Some(id) = entry.file_name().to_str().filter(|id| valid_id(id))
            && entry.path().join("messages.json").is_file()
        {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

fn disk_full(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded | ErrorKind::ReadOnlyFilesystem)
        || error
            .get_ref()
            .and_then(|error| error.downcast_ref::<rusqlite::Error>())
            .is_some_and(|error| error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull))
}

/// Takes the array in `folder`, whose lock is held, into its database where there's none yet.
/// Otherwise removes it if the database has all of it. None without an array.
pub(super) fn settle(folder: &Path, id: &str, attachments: Option<&Path>) -> io::Result<Option<Settled>> {
    let array = folder.join("messages.json");
    let used = match fs::metadata(&array) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        about => about?.modified()?,
    };
    // (A write meanwhile waits for it, however long it takes.)
    let _moving = MOVING_IN.begin(folder);
    let database = folder.join(TRANSCRIPT);
    if !database.try_exists()? {
        write_messages_retaining(folder, Vec::new(), attachments.map(|path| (path, id)), None)?;
        // As old as the conversation: an unfinished turn is judged by it (`recover_snapshots`).
        fs::File::options().write(true).open(&database)?.set_modified(used)?;
        return Ok(Some(Settled::TakenIn));
    }
    let differing = differing(&array, &database, id, attachments)?;
    if differing > 0 {
        return Ok(Some(Settled::Differs(differing)));
    }
    files::remove_file_synced(&array)?;
    Ok(Some(Settled::Gone))
}

/// How many of the array's messages the database doesn't have at their place, with the same
/// content. What came after them there is fine.
fn differing(array: &Path, database: &Path, id: &str, attachments: Option<&Path>) -> io::Result<usize> {
    use serde::de::{Error, SeqAccess, Visitor};
    struct Compare<'a, 'db> {
        saved: rusqlite::Rows<'db>,
        pictures: Option<(&'a Path, &'a str)>,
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
    let db = sqlite::open_agent_index(database, Duration::from_secs(1)).map_err(io::Error::other)?;
    let mut query = db.prepare("SELECT body FROM message ORDER BY position").map_err(io::Error::other)?;
    let saved = query.query([]).map_err(io::Error::other)?;
    let mut reader = serde_json::Deserializer::from_reader(io::BufReader::new(fs::File::open(array)?));
    let differing = serde::de::Deserializer::deserialize_seq(&mut reader, Compare { saved, pictures: attachments.map(|path| (path, id)) })?;
    reader.end()?;
    Ok(differing)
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
    async fn an_unopened_conversation_is_taken_in_and_its_array_goes() {
        let computer = computer(&rows()).await;
        let used = std::time::SystemTime::now() - Duration::from_secs(90 * 24 * 60 * 60);
        fs::File::options().write(true).open(computer.array()).unwrap().set_modified(used).unwrap();
        assert_eq!(computer.store.settle_array(ID).await.unwrap(), Some(Settled::TakenIn));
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
        let pass = tokio::spawn(computer.store.clone().settle_arrays_unless(on_trial));
        tokio::time::sleep(FIRST * 10).await;
        assert!(computer.array().exists());
        fs::remove_file(&trial).unwrap();
        pass.await.unwrap();
        assert!(!computer.array().exists());
        assert!(broken.join("messages.json").exists());
    }
}
