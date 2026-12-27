//! What's known of a file that's gone, with its last copy, kept like something in a trash can: for
//! 30 days from when Kuvo first saw it gone. For good where the file is pinned, was shown to the person, is in the
//! Library or is named in a conversation that's still here, and as long as that can't be told.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use kuvo_engine::{AttachmentSource, Engine};
use kuvo_os::timer_fires::{self, Timer};
use serde_json::Value;

use super::store::{ArtifactStore, StoreError};
use crate::library::LibraryStore;

pub const KEPT_FOR_DAYS: i64 = 30;
const FIRST: Duration = Duration::from_secs(10 * 60);
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// A file gone for as long as its last copy is kept.
pub struct Due { pub id: String, pub path: String, pub sessions: Vec<String> }

/// Looks once a day. Not while an update can be gone back from.
pub async fn follow(store: ArtifactStore, library: LibraryStore, home: PathBuf, engine: Engine) {
    let Some(conversations) = engine.attachment_source() else { return };
    let mut wait = FIRST;
    loop {
        timer_fires::sleep(Timer::ArtifactsGone, wait).await;
        wait = EVERY;
        if kuvo_store::kuvo_updates::on_trial(&home) { continue; }
        let cleared = async {
            let due = due(&store, &library).await?;
            let mut away = BTreeSet::new();
            for session in due.iter().flat_map(|file| &file.sessions).collect::<BTreeSet<_>>() {
                if engine.may_be_elsewhere(session).await { away.insert(session.clone()); }
            }
            clear(&store, due, conversations.as_ref(), &away).await
        };
        if let Err(error) = cleared.await { eprintln!("Clearing the last copies of files that are gone: {error}"); }
    }
}

/// Notes which files are gone or back, and says whose last copy is due to go.
pub async fn due(store: &ArtifactStore, library: &LibraryStore) -> Result<Vec<Due>, StoreError> {
    let store = store.clone();
    let mut due = tokio::task::spawn_blocking(move || store.look_for_gone()).await.map_err(io::Error::other)??;
    due.retain(|file| library.get(&LibraryStore::id_of(&file.path)).is_none());
    Ok(due)
}

/// Forgets the files that are `due`, but for those a conversation names or may name: one
/// that's `away`, on another computer, can't be asked.
pub async fn clear(store: &ArtifactStore, mut due: Vec<Due>, conversations: &dyn AttachmentSource, away: &BTreeSet<String>) -> Result<(), StoreError> {
    due.retain(|file| !file.sessions.iter().any(|session| away.contains(session)));
    if due.is_empty() { return Ok(()); }
    let here = conversations.conversations().await?;
    // (Each conversation is read once, for all the files made in it.)
    let mut made = BTreeMap::<&str, Vec<(String, String)>>::new();
    for file in &due {
        for session in file.sessions.iter().filter(|session| here.contains_key(*session)) {
            let name = Path::new(&file.path).file_name().unwrap_or(file.path.as_ref()).to_string_lossy().into_owned();
            made.entry(session).or_default().push((file.id.clone(), name));
        }
    }
    let (named, unread) = (Arc::new(Mutex::new(BTreeSet::new())), &mut BTreeSet::new());
    for (session, files) in made {
        let ids = files.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        let found = named.clone();
        let read = conversations.transcript(session, Box::new(move |rows| {
            let mut found = found.lock().expect("files named");
            for row in rows {
                said(row, &mut |text| {
                    // (As it is, or as a link writes it.)
                    let link = percent_encoding::percent_decode_str(text).decode_utf8_lossy();
                    found.extend(files.iter().filter(|(_, name)| text.contains(name) || link.contains(name)).map(|(id, _)| id.clone()));
                });
            }
        })).await;
        if read.is_err() { unread.extend(ids); }
    }
    let named = std::mem::take(&mut *named.lock().expect("files named"));
    due.retain(|file| !unread.contains(&file.id));
    let store = store.clone();
    tokio::task::spawn_blocking(move || store.clear_gone(&due, &named)).await.map_err(io::Error::other)?
}

/// The words of a message, without what its tools were given and answered.
fn said(value: &Value, take: &mut dyn FnMut(&str)) {
    match value {
        Value::Object(fields) if fields.get("type").and_then(Value::as_str) != Some("tool") => {
            for (name, value) in fields {
                match value {
                    Value::String(text) if name == "text" => take(text),
                    value => said(value, take),
                }
            }
        }
        Value::Array(items) => for item in items { said(item, take); },
        _ => {}
    }
}

/// Whether nothing is at `path` any more. A disk that may only not be connected isn't that.
pub(super) fn is_gone(path: &Path) -> bool {
    if !matches!(std::fs::metadata(path), Err(error) if error.kind() == io::ErrorKind::NotFound) { return false; }
    let disk = path.ancestors().last().is_some_and(Path::exists);
    let folder = path.parent().is_some_and(Path::exists);
    disk && (folder || !["/Volumes", "/mnt", "/media", "/run/media"].iter().any(|disks| path.starts_with(disks)))
}
