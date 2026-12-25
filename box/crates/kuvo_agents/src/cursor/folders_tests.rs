// The real session store, holder records and removal, over stand-in files of the SDK's in a home of
// their own. Never the default user folder: `user` stands for it.
use super::*;
use kuvo_os::process::AdoptedProcess;
use serde_json::json;

const GONE: &str = "ses_gone";
const HERE: &str = "ses_here";
const PROJECT: &str = "made-up-project";
const OWN: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const SHARED: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const TOLD: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const YOURS: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

/// Tool output too long for a conversation (its size takes two bytes to write).
static LONG: LazyLock<String> = LazyLock::new(|| "long output ".repeat(40));

fn blob(said: &[u8]) -> String {
    let said = base64::engine::general_purpose::STANDARD.encode(said);
    format!("{}\n", json!({"agentId":"agent","blobId":"blob","dataBase64":said}))
}

struct Fixture {
    _root: tempfile::TempDir,
    home: Home,
    user: PathBuf,
    sessions: SessionStore,
}

fn put(path: &Path, data: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

impl Fixture {
    /// A home with the conversation `HERE` in it, and no other.
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let home = Home::new(base.join("home")).unwrap();
        let user = base.join("user");
        fs::create_dir_all(&user).unwrap();
        let sessions = SessionStore::new(home.root().join("agents/sessions"));
        let made = Self { _root: root, home, user, sessions };
        made.converse(HERE, "Hello").await;
        made
    }

    async fn converse(&self, id: &str, words: &str) {
        let header = json!({"id":id,"location":{"directory":"/work"},
            "model":{"providerID":"cursor","id":"test"},"time":{"created":1,"updated":1}});
        self.sessions.create(header.as_object().unwrap().clone()).await.unwrap();
        self.sessions
            .write_messages(id, vec![json!({"type":"user","id":format!("msg_{id}"),"text":words})])
            .await
            .unwrap();
    }

    fn account(&self) -> PathBuf {
        self.home.root().join("agents/cursor")
    }

    /// What the SDK keeps of a conversation whose tool output `names` are too long for it.
    fn keep(&self, account: &Path, id: &str, names: &[&str]) -> PathBuf {
        let folder = account.join(SESSIONS).join(id);
        let blobs: String = names
            .iter()
            .map(|name| {
                let path = self.output(name).to_str().unwrap().to_owned();
                // The SDK's `OutputLocation` in a tool's result: the path, its size, its lines.
                let mut said = b"\x12\x05Shell\x0a".to_vec();
                said.extend(varint(path.len() as u64));
                said.extend(path.as_bytes());
                said.push(0x10);
                said.extend(varint(LONG.len() as u64));
                said.extend(b"\x18\x01\x22\x02ok");
                blob(&said)
            })
            .collect();
        put(&folder.join("store/checkpoints.ndjson"), blobs);
        put(&folder.join("store/agents.ndjson"), "{\"agentId\":\"agent\"}\n");
        let transcripts = folder.join("data/projects").join(PROJECT).join("agent-transcripts/agent");
        put(&transcripts.join("agent.jsonl"), "{}\n");
        put(&transcripts.join("subagents/other.jsonl"), "{}\n");
        folder
    }

    fn output(&self, name: &str) -> PathBuf {
        self.user.join(".cursor/projects").join(PROJECT).join("agent-tools").join(format!("{name}.txt"))
    }

    fn write(&self, name: &str) -> PathBuf {
        put(&self.output(name), LONG.as_str());
        self.output(name)
    }

    /// An agent's process as its holder's record says it: this test's own stands for the holder.
    fn hold(&self, meta: Value) -> PathBuf {
        let process = AdoptedProcess::identify(std::process::id(), |_| true).unwrap().unwrap();
        let record = self.home.run().join("agents/hold/a0f7f8ca58ab.json");
        put(&record, json!({"proto":"hold/1","holder":"kuvo-box/1","id":"a0f7f8ca58ab","kind":"jsonrpc",
            "pid":process.pid,"child":null,"program":"bun","cwd":null,"started":1,"bridge":null,
            "generation":1,"exited":null,"meta":meta,"key":"","process":process}).to_string());
        record
    }

    async fn sweep(&self, waiting: &[&str]) -> io::Result<()> {
        let waiting = waiting.iter().map(|id| (*id).to_owned()).collect();
        sweep_for(&self.home, Some(self.user.clone()), &self.sessions, move || Ok(waiting)).await
    }
}

async fn until_gone(path: &Path) {
    for _ in 0..500 {
        if !path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{} is still there", path.display());
}

#[tokio::test]
async fn deleting_a_conversation_takes_its_folder_in_every_account() {
    let made = Fixture::new().await;
    put(
        &made.home.root().join("agents/accounts.json"),
        json!([{"kind":"cursor","id":"work"},{"kind":"cursor","id":"old","folder":"cursor/older"}]).to_string(),
    );
    made.converse(GONE, "Private").await;
    let accounts = [made.account(), made.account().join("accounts/work"), made.account().join("older")];
    let gone: Vec<_> = accounts.iter().map(|account| made.keep(account, GONE, &[])).collect();
    let here: Vec<_> = accounts.iter().map(|account| made.keep(account, HERE, &[])).collect();

    assert!(made.sessions.delete(GONE).await.unwrap());
    for folder in &gone {
        until_gone(folder).await;
    }
    assert!(here.iter().all(|folder| folder.join("store/agents.ndjson").is_file()));
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_cant_be_removed_doesnt_keep_the_conversation_and_goes_with_a_later_sweep() {
    use std::os::unix::fs::PermissionsExt;
    if kuvo_os::platform::effective_user_id() == Some(0) {
        return; // Nothing keeps root from removing it.
    }
    let made = Fixture::new().await;
    made.converse(GONE, "Private").await;
    let folder = made.keep(&made.account(), GONE, &[]);
    let store = folder.join("store");
    fs::set_permissions(&store, fs::Permissions::from_mode(0o500)).unwrap();

    assert!(made.sessions.delete(GONE).await.unwrap());
    assert!(made.sessions.read(GONE).await.unwrap().is_none());
    // (One it can't take is no reason to stop, and keeps nothing else.)
    let other = made.keep(&made.account(), "ses_older", &[]);
    made.sweep(&[]).await.unwrap();
    assert!(store.join("agents.ndjson").is_file() && !other.exists());

    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
    made.sweep(&[]).await.unwrap();
    assert!(!folder.exists());
}

#[tokio::test]
async fn a_sweep_takes_only_the_folders_of_conversations_that_are_gone() {
    let made = Fixture::new().await;
    let gone = made.keep(&made.account(), GONE, &[]);
    let here = made.keep(&made.account(), HERE, &[]);
    let moved = made.keep(&made.account(), "ses_moved", &[]);
    let not_ours = made.keep(&made.account(), "notes", &[]);
    let loose = made.account().join(SESSIONS).join("ses_file");
    put(&loose, "a file");

    made.sweep(&["ses_moved"]).await.unwrap();
    assert!(!gone.exists());
    for kept in [&here, &moved, &not_ours, &loose] {
        assert!(kept.exists(), "{} went", kept.display());
    }
    // Once the move doesn't need it any more, it goes too.
    made.sweep(&[]).await.unwrap();
    assert!(!moved.exists() && here.exists());
}

#[tokio::test]
async fn a_sweep_takes_nothing_while_the_conversations_cant_all_be_read() {
    let made = Fixture::new().await;
    let folder = made.keep(&made.account(), GONE, &[]);
    let root = made.home.root().join("agents/sessions");

    // One that's only partly there, as while it's being put back.
    fs::create_dir_all(root.join("ses_partly")).unwrap();
    assert!(made.sweep(&[]).await.is_err());
    // One whose record is damaged.
    put(&root.join("ses_partly/session.json"), "{");
    assert!(made.sweep(&[]).await.is_err());
    assert!(folder.exists());
    fs::remove_dir_all(root.join("ses_partly")).unwrap();

    // None at all: they may only be missing.
    let aside = made.home.root().join("aside");
    fs::rename(&root, &aside).unwrap();
    made.sweep(&[]).await.unwrap();
    fs::create_dir_all(&root).unwrap();
    made.sweep(&[]).await.unwrap();
    assert!(folder.exists());
    fs::remove_dir_all(&root).unwrap();
    fs::rename(&aside, &root).unwrap();

    // The accounts, or the agents that run.
    let accounts = made.home.root().join("agents/accounts.json");
    put(&accounts, "{");
    assert!(made.sweep(&[]).await.is_err());
    fs::remove_file(&accounts).unwrap();
    let record = made.home.run().join("agents/hold/a0f7f8ca58ab.json");
    put(&record, "{");
    made.sweep(&[]).await.unwrap();
    assert!(folder.exists());
    fs::remove_file(&record).unwrap();

    // What moves still wait with.
    let unread = || Err(io::Error::other("damaged"));
    assert!(sweep_for(&made.home, None, &made.sessions, unread).await.is_err());
    assert!(folder.exists());

    made.sweep(&[]).await.unwrap();
    assert!(!folder.exists());
}

/// It may arrive from another computer just as its old folder is about to go.
#[tokio::test]
async fn the_folder_of_a_conversation_that_came_back_stays() {
    let made = Fixture::new().await;
    let folder = made.keep(&made.account(), GONE, &[]);
    let (home, sessions) = (made.home.root().to_owned(), made.home.root().join("agents/sessions"));
    let comes = move || {
        fs::create_dir_all(sessions.join(GONE))?;
        Ok(BTreeSet::new())
    };
    sweep_for(&made.home, None, &made.sessions, comes).await.unwrap();
    assert!(folder.join("store/agents.ndjson").is_file());
    // Nor does what's left of its deletion take it, or stop its worker.
    let record = made.hold(json!({"kind":"cursor","session":GONE,"cursorAdapter":4}));
    take(home, GONE.to_owned()).await.unwrap();
    assert!(folder.join("store/agents.ndjson").is_file() && !record.with_extension("stop").exists());
}

/// A message edit that isn't settled can still be undone: its conversation is there all along.
#[tokio::test]
async fn a_sweep_keeps_the_folder_of_a_conversation_with_an_edit_to_settle() {
    let made = Fixture::new().await;
    let folder = made.keep(&made.account(), HERE, &[]);
    let saved = made.home.root().join("agents/sessions").join(HERE);
    put(&saved.join("edit-resend-v1.json"), "{}");
    assert!(made.sessions.delete(HERE).await.is_err());
    made.sweep(&[]).await.unwrap();
    assert!(folder.join("store/agents.ndjson").is_file());
}

#[tokio::test]
async fn a_sweep_waits_for_a_worker_that_still_runs() {
    let made = Fixture::new().await;
    let folder = made.keep(&made.account(), GONE, &[]);
    let record = made.hold(json!({"kind":"cursor","session":GONE,"cursorAdapter":4}));
    made.sweep(&[]).await.unwrap();
    assert!(folder.exists());
    fs::remove_file(record).unwrap();
    made.sweep(&[]).await.unwrap();
    assert!(!folder.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_sweep_never_follows_a_link() {
    let made = Fixture::new().await;
    let outside = made.user.join("outside");
    put(&outside.join("store/yours"), "yours");
    let sessions = made.account().join(SESSIONS);
    fs::create_dir_all(&sessions).unwrap();
    std::os::unix::fs::symlink(&outside, sessions.join("ses_link")).unwrap();
    let gone = made.keep(&made.account(), GONE, &[]);
    std::os::unix::fs::symlink(&outside, gone.join("link")).unwrap();
    made.sweep(&[]).await.unwrap();
    assert!(!gone.exists() && outside.join("store/yours").is_file());
}

#[tokio::test]
async fn long_tool_output_goes_only_where_the_conversation_alone_names_it() {
    let made = Fixture::new().await;
    made.converse("ses_branch", &format!("It wrote {}", made.output(TOLD).display())).await;
    let folder = made.keep(&made.account(), GONE, &[OWN, SHARED, TOLD]);
    made.keep(&made.account(), HERE, &[SHARED]);
    let own = made.write(OWN);
    // Another agent names one, another conversation's messages one, and the last is the user's own.
    let kept = [made.write(SHARED), made.write(TOLD), made.write(YOURS)];
    // The same name elsewhere, and what isn't tool output.
    let elsewhere = made.user.join(".cursor/projects/another/agent-tools").join(format!("{OWN}.txt"));
    put(&elsewhere, "another project's");
    let beside = made.output(OWN).with_file_name("notes.txt");
    put(&beside, "yours");

    made.sweep(&[]).await.unwrap();
    assert!(!folder.exists() && !own.exists());
    for file in kept.iter().chain([&elsewhere, &beside]) {
        assert!(file.is_file(), "{} went", file.display());
    }
}

/// The user's own Cursor writes there too. What was only said or listed here wasn't written here.
#[tokio::test]
async fn output_of_the_users_own_cursor_stays_whatever_a_conversation_says_of_it() {
    let made = Fixture::new().await;
    let folder = made.keep(&made.account(), GONE, &[SHARED]);
    let (yours, other) = (made.write(YOURS), made.write(SHARED));
    let path = yours.display();
    // Asked about, listed by a tool with its size, and as a text of its own in a record.
    let mut own_text = vec![0x0a];
    own_text.extend(varint(path.to_string().len() as u64));
    own_text.extend(path.to_string().as_bytes());
    let said: String = [
        format!("What does {path} say? Output has been written to: {path}").into_bytes(),
        format!("-rw-r--r-- 1 you staff {} {path}\n{path}\n", LONG.len()).into_bytes(),
        own_text,
    ]
    .iter()
    .map(|said| blob(said))
    .collect();
    let checkpoints = folder.join("store/checkpoints.ndjson");
    put(&checkpoints, [fs::read_to_string(&checkpoints).unwrap(), said].concat());
    put(&folder.join("store/run_events.ndjson"), format!("{}\n", json!({"text":path.to_string()})));
    // One it did write, but that isn't what it wrote any more.
    put(&other, "something else");

    made.sweep(&[]).await.unwrap();
    assert!(!folder.exists() && yours.is_file() && other.is_file());
}

#[tokio::test]
async fn long_tool_output_stays_where_the_records_cant_be_read() {
    let made = Fixture::new().await;
    // Its own.
    let folder = made.keep(&made.account(), GONE, &[OWN]);
    let own = made.write(OWN);
    let checkpoints = folder.join("store/checkpoints.ndjson");
    let whole = fs::read(&checkpoints).unwrap();
    put(&checkpoints, [&whole[..], &b"{\"dataBase64\":\"cut sho"[..]].concat());
    made.sweep(&[]).await.unwrap();
    assert!(!folder.exists() && own.is_file(), "the folder goes, and the output stays");

    // Another conversation's.
    let folder = made.keep(&made.account(), GONE, &[OWN]);
    let other = made.keep(&made.account(), HERE, &[]);
    put(&other.join("store/run_events.ndjson"), "{");
    made.sweep(&[]).await.unwrap();
    assert!(!folder.exists() && own.is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn long_tool_output_is_never_reached_through_a_link() {
    let made = Fixture::new().await;
    made.keep(&made.account(), GONE, &[OWN]);
    let yours = made.user.join("yours.txt");
    put(&yours, "yours");
    let link = made.output(OWN);
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&yours, &link).unwrap();
    made.sweep(&[]).await.unwrap();
    assert!(fs::symlink_metadata(&link).is_ok() && yours.is_file());

    // The whole folder is somewhere else.
    fs::remove_file(&link).unwrap();
    let real = made.user.join("elsewhere");
    fs::rename(link.parent().unwrap(), &real).unwrap();
    put(&real.join(format!("{OWN}.txt")), LONG.as_str());
    std::os::unix::fs::symlink(&real, link.parent().unwrap()).unwrap();
    made.keep(&made.account(), GONE, &[OWN]);
    made.sweep(&[]).await.unwrap();
    assert!(real.join(format!("{OWN}.txt")).is_file());
}

#[tokio::test]
async fn what_all_conversations_shared_goes_once_the_update_stays_and_nothing_from_before_it_runs() {
    let made = Fixture::new().await;
    put(
        &made.home.root().join("agents/accounts.json"),
        json!([{"kind":"cursor","id":"work"}]).to_string(),
    );
    let work = made.account().join("accounts/work");
    let shared = [made.account().join("agents"), work.join("agents"), made.account().join("data")];
    for folder in &shared {
        put(&folder.join("agents.ndjson"), "{}\n");
    }
    let own = made.keep(&made.account(), HERE, &[]);
    for file in [made.account().join("auth.json"), work.join("auth.json")] {
        put(&file, "{}");
    }
    let all = |there: bool| shared.iter().all(|folder| folder.join("agents.ndjson").is_file() == there);

    // The update can still be taken back.
    let previous = made.home.run().join("previous");
    fs::create_dir_all(&previous).unwrap();
    assert!(!retire_shared(&made.home).await.unwrap() && all(true));
    fs::remove_dir(&previous).unwrap();

    // A worker from before it finishes its turn.
    let record = made.hold(json!({"kind":"cursor","session":HERE,"cursorAdapter":3}));
    assert!(!retire_shared(&made.home).await.unwrap() && all(true));
    // It can't be told which run.
    put(&record, "{");
    assert!(retire_shared(&made.home).await.is_err() && all(true));

    // One of this version's doesn't use them.
    made.hold(json!({"kind":"cursor","session":HERE,"cursorAdapter":4}));
    assert!(retire_shared(&made.home).await.unwrap() && shared.iter().all(|folder| !folder.exists()));
    assert!(own.join("store/agents.ndjson").is_file());
    assert!(made.account().join("auth.json").is_file() && work.join("auth.json").is_file());
    assert!(retire_shared(&made.home).await.unwrap(), "there's nothing left to take");
}

/// Holders end all the time, and take their records with them.
#[tokio::test]
async fn records_are_read_again_when_one_goes_meanwhile_and_not_when_one_is_damaged() {
    let tries = std::cell::Cell::new(0);
    let going = || async {
        tries.set(tries.get() + 1);
        if tries.get() < 3 { Err(io::ErrorKind::NotFound.into()) } else { Ok(tries.get()) }
    };
    assert_eq!(read_again(going).await.unwrap(), 3);
    tries.set(0);
    let damaged = || async {
        tries.set(tries.get() + 1);
        Err::<(), _>(io::ErrorKind::InvalidData.into())
    };
    assert!(read_again(damaged).await.is_err());
    assert_eq!(tries.get(), 1);
}
