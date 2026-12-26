//! The last copy of a file that's gone goes 30 days later, and what may matter to the person stays.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    sync::{Arc, Mutex},
};

use jiff::{SignedDuration, Timestamp};
use kuvo_engine::{AttachmentRead, AttachmentSource, AttachmentVisitor};
use kuvo_services::artifacts::{
    ArtifactStore, StoreOptions, gone,
    policy::DiskSpace,
    store::{Made, MadeWhere, PinBy, Scope, Who, WhoKind},
};
use kuvo_services::library::{Handover, How, LibraryStore};
use serde_json::{Value, json};

/// The conversations here, by ID. None: one that can't be read.
struct Conversations(BTreeMap<&'static str, Option<Value>>);

impl AttachmentSource for Conversations {
    fn conversations(&self) -> AttachmentRead<'_, BTreeMap<String, Option<String>>> {
        Box::pin(async { Ok(self.0.keys().map(|id| ((*id).to_owned(), None)).collect()) })
    }
    fn transcript<'a>(&'a self, session: &'a str, mut visit: AttachmentVisitor) -> AttachmentRead<'a, ()> {
        Box::pin(async move {
            let rows = self.0[session].as_ref().ok_or_else(|| io::Error::other("unreadable"))?;
            visit(rows.as_array().unwrap());
            Ok(())
        })
    }
    fn protected(&self, _: &str) -> bool { false }
}

struct Here { home: tempfile::TempDir, store: ArtifactStore, library: LibraryStore, now: Arc<Mutex<Timestamp>>, conversations: Conversations }

impl Here {
    fn new(conversations: impl IntoIterator<Item = (&'static str, Option<Value>)>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let now = Arc::new(Mutex::new("2026-10-01T10:00:00Z".parse::<Timestamp>().unwrap()));
        let clock = now.clone();
        let store = ArtifactStore::open(home.path().join("artifacts"), StoreOptions {
            disk: Some(Arc::new(|| DiskSpace { free: 1 << 40, total: 1 << 40 })),
            clock: Some(Arc::new(move || *clock.lock().unwrap())),
            ..Default::default()
        }).unwrap();
        let library = LibraryStore::open(home.path().join("library"), None, None).unwrap();
        Self { home, store, library, now, conversations: Conversations(conversations.into_iter().collect()) }
    }

    fn path(&self, name: &str) -> String { self.home.path().join("work").join(name).to_string_lossy().into_owned() }

    async fn write(&self, name: &str, text: &str, session: &str) -> String {
        let path = self.path(name);
        fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        self.store.change(&path, Made {
            by: Who { kind: WhoKind::Agent, session: Some(session.into()), ..Default::default() },
            where_: MadeWhere { session: Some(session.into()), ..Default::default() },
            via: "write".into(), separate: true, ..Default::default()
        }).await.unwrap().id.clone()
    }

    async fn after(&self, days: i64) {
        *self.now.lock().unwrap() += SignedDuration::from_hours(24 * days);
        let due = gone::due(&self.store, &self.library).await.unwrap();
        gone::clear(&self.store, due, &self.conversations, &BTreeSet::from(["ses_away".into()])).await.unwrap();
    }

    fn kept(&self, id: &str) -> usize { self.store.get(id).map_or(0, |file| file.versions.iter().filter(|version| version.kept).count()) }

    fn copies(&self) -> usize {
        fs::read_dir(self.home.path().join("artifacts/copies")).unwrap()
            .map(|folder| fs::read_dir(folder.unwrap().path()).unwrap().count()).sum()
    }
}

fn reply(text: &str) -> Option<Value> {
    Some(json!([{ "id": "msg_1", "type": "assistant", "content": [
        { "type": "text", "text": text },
        { "type": "tool", "id": "call_1", "state": { "input": { "path": "/w/unsaid.txt" }, "content": [{ "type": "text", "text": "Wrote unsaid.txt" }] } },
    ] }]))
}

#[tokio::test]
async fn a_deleted_files_last_copy_stays_30_days_from_when_it_was_seen_gone() {
    let here = Here::new([]);
    let id = here.write("draft.txt", "one", "ses_gone").await;
    here.write("draft.txt", "two", "ses_gone").await;
    let stays = here.write("stays.txt", "here", "ses_gone").await;
    // (Its age doesn't count: it was made long before it was deleted.)
    here.after(100).await;
    assert_eq!((here.kept(&id), here.kept(&stays)), (2, 1));
    fs::remove_file(here.path("draft.txt")).unwrap();
    here.after(1).await;
    assert!(here.store.get(&id).unwrap().gone.is_some());
    here.after(29).await;
    assert_eq!(here.kept(&id), 2);
    here.after(1).await;
    assert_eq!((here.kept(&id), here.kept(&stays), here.copies()), (0, 1, 1));
    let session = Scope { session: Some("ses_gone".into()), ..Default::default() };
    assert!(here.store.get(&id).is_none() && here.store.list(&session, 10, None).0.iter().map(|file| &file.header.id).eq([&stays]));

    // One with no copy goes the same way.
    let id = here.write(".env", "KEY=1", "ses_gone").await;
    assert_eq!(here.kept(&id), 0);
    fs::remove_file(here.path(".env")).unwrap();
    here.after(1).await;
    here.after(29).await;
    assert!(here.store.get(&id).is_some());
    here.after(1).await;
    assert!(here.store.get(&id).is_none());
}

#[tokio::test]
async fn a_file_that_came_back_starts_over() {
    let here = Here::new([]);
    let id = here.write("notes.txt", "words", "ses_gone").await;
    let (path, aside) = (here.path("notes.txt"), here.path("aside"));
    fs::rename(&path, &aside).unwrap();
    here.after(1).await;
    fs::rename(&aside, &path).unwrap();
    here.after(29).await;
    assert!(here.store.get(&id).unwrap().gone.is_none());
    fs::rename(&path, &aside).unwrap();
    here.after(1).await;
    here.after(29).await;
    assert_eq!(here.kept(&id), 1);
    here.after(1).await;
    assert_eq!(here.kept(&id), 0);
}

#[tokio::test]
async fn whats_pinned_shown_or_named_in_a_conversation_keeps_its_last_copy() {
    let here = Here::new([
        ("ses_says", reply("I put it in [the report](/w/My%20report.pdf) and `plan.md`.")),
        ("ses_unread", None),
        ("ses_asked", Some(json!([{ "id": "msg_1", "type": "user", "text": "What's in asked.txt?" }]))),
    ]);
    let (pinned, shown) = (here.write("pinned.txt", "p", "ses_gone").await, here.write("shown.txt", "s", "ses_gone").await);
    here.store.pin(&pinned, Some((PinBy::Bot, None))).await.unwrap();
    here.store.shown(&here.path("shown.txt"), Made::outside("write")).await.unwrap();
    let kept = [
        pinned, shown,
        here.write("My report.pdf", "r", "ses_says").await, here.write("plan.md", "m", "ses_says").await,
        here.write("asked.txt", "a", "ses_asked").await, here.write("unread.txt", "u", "ses_unread").await,
        here.write("away.txt", "w", "ses_away").await, here.write("handed.pdf", "h", "ses_gone").await,
    ];
    here.library.hand(Handover { path: here.path("handed.pdf"), how: How::Shown, bot: None, session: None, group: None, message: None, part: None, at: None }).unwrap();
    // (What a tool was given isn't what the person was told, and a deleted conversation says nothing.)
    let cleared = [here.write("unsaid.txt", "t", "ses_says").await, here.write("alone.txt", "l", "ses_gone").await];
    fs::remove_dir_all(here.home.path().join("work")).unwrap();
    here.after(1).await;
    here.after(31).await;
    assert_eq!(kept.map(|id| here.kept(&id)), [1; 8]);
    assert_eq!(cleared.map(|id| here.kept(&id)), [0; 2]);
}
