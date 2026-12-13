//! Conversations' own pictures: found on disk as their outputs are listed, listed at once, and
//! recorded afterwards, one at a time.
use std::sync::Weak;

use super::*;
use crate::artifacts::{kinds::matches_output_kind, policy::is_secret};

/// How many waiting pictures are taken at a time (Git is asked about them together).
const BATCH: usize = 64;

/// A picture in a conversation's folder that the record doesn't have yet. The file is what
/// counts: one still waiting when Kuvo stops is found again by the next list.
#[derive(Clone)]
pub(super) struct WaitingPicture {
    path: String,
    session: String,
    at: Option<Timestamp>,
    stamp: FileStamp,
    /// It couldn't be recorded when last tried. It's tried again once it's found again.
    tried: bool,
}

impl WaitingPicture {
    /// The scan and the read can be seconds apart. Only use the original file,
    /// even if a link or a different picture has taken its place.
    fn read(&self) -> LookOutcome {
        use std::io::Read;
        if !fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_file()) {
            return LookOutcome::Missing;
        }
        let Ok(file) = File::open(&self.path) else { return LookOutcome::Unreadable };
        if !file.metadata().is_ok_and(|m| m.is_file() && FileStamp::of(&m) == self.stamp) {
            return LookOutcome::Missing;
        }
        let bytes = if self.stamp.size <= COPY_LIMIT {
            let mut bytes = Vec::new();
            if file.take(self.stamp.size + 1).read_to_end(&mut bytes).ok() != Some(self.stamp.size as usize) {
                return LookOutcome::Unreadable;
            }
            Some(bytes)
        } else { None };
        LookOutcome::File(LookedFile { stamp: self.stamp, bytes })
    }

    fn is_recorded(&self, artifact: &Artifact) -> bool {
        artifact.where_.sessions.contains(&self.session) && artifact.versions.iter().any(|v| v.before != Some(true))
    }
}

/// Says the recording task runs until it's done, however it ends.
struct Recording(Option<Arc<tokio::sync::watch::Sender<bool>>>);

impl Recording {
    fn done(&mut self) {
        if let Some(recording) = self.0.take() { recording.send_replace(false); }
    }
}

impl Drop for Recording {
    fn drop(&mut self) { self.done(); }
}

fn valid_picture_session(session: &str) -> bool {
    session.strip_prefix("ses_").is_some_and(|s| !s.is_empty() && s.len() <= 120
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
}

/// What was read, or nothing when it went meanwhile.
fn if_there<T>(read: io::Result<T>) -> io::Result<Option<T>> {
    match read {
        Ok(read) => Ok(Some(read)),
        Err(error) if is_not_found(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The pictures in `sessions`' own folders under `root`, without following links.
fn pictures_in(root: &Path, sessions: &[String]) -> io::Result<Vec<WaitingPicture>> {
    let mut found = Vec::new();
    for session in sessions {
        if !valid_picture_session(session) { continue; }
        let mut dirs = vec![root.join(session)];
        while let Some(dir) = dirs.pop() {
            if !if_there(fs::symlink_metadata(&dir))?.is_some_and(|meta| meta.is_dir()) { continue; }
            let Some(entries) = if_there(fs::read_dir(&dir))? else { continue };
            for entry in entries {
                let entry = entry?;
                let Some(kind) = if_there(entry.file_type())? else { continue };
                if kind.is_dir() {
                    dirs.push(entry.path());
                } else if kind.is_file() {
                    let path = entry.path().to_string_lossy().into_owned();
                    if kind_of(&path, None, false) != Kind::Image { continue; }
                    let Some(meta) = if_there(entry.metadata())? else { continue };
                    let at = meta.modified().ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .and_then(|t| Timestamp::from_millisecond(t.as_millis() as i64).ok());
                    found.push(WaitingPicture { path, session: session.clone(), at, stamp: FileStamp::of(&meta), tried: false });
                }
            }
        }
    }
    Ok(found)
}

impl ArtifactStore {
    /// The files retained alongside a conversation include inline pictures which
    /// never appeared as a file-writing tool call. Discover them in their own
    /// session folder (including transcript-pictures), without following links.
    /// Kuvo's paste paths have a fresh random directory per file, and transcript
    /// pictures have their hash in the filename. These retained originals are
    /// immutable; the preview verifies the hash even if something edits one.
    /// Existing records are left untouched; old pictures keep their file time.
    ///
    /// Those not recorded yet are listed from now on (`ordered_outputs`), and recorded after
    /// this returns: each is written through to disk, which takes seconds for hundreds.
    pub async fn find_output_pictures(&self, sessions: Option<&[String]>) -> io::Result<()> {
        if let Some(sessions) = sessions {
            return self.scan_pictures(Some(sessions.to_vec())).await;
        }
        // A search can be the first read after a restart. Recover from the originals once,
        // without walking every conversation again for each search or page.
        self.deferred.searched_pictures.get_or_try_init(|| self.scan_pictures(None)).await.map(|_| ())
    }

    async fn scan_pictures(&self, sessions: Option<Vec<String>>) -> io::Result<()> {
        let (root, store) = (self.attachment_root(), self.clone());
        let waiting = tokio::task::spawn_blocking(move || -> io::Result<bool> {
            let sessions = match sessions {
                Some(sessions) => sessions,
                None => {
                    let Some(entries) = if_there(fs::read_dir(&root))? else { return Ok(false) };
                    let mut sessions = Vec::new();
                    for entry in entries {
                        if let Ok(name) = entry?.file_name().into_string() { sessions.push(name); }
                    }
                    sessions
                }
            };
            let found = pictures_in(&root, &sessions)?;
            if found.is_empty() { return Ok(false); }
            let mut inner = store.inner().map_err(io::Error::other)?.lock().unwrap();
            inner.keep_waiting(found)
        }).await.map_err(io::Error::other)??;
        if waiting { self.record_pictures(); }
        Ok(())
    }

    pub(crate) fn is_retained_picture(&self, path: &str, session: &str) -> bool {
        valid_picture_session(session) && Path::new(path).starts_with(self.attachment_root().join(session))
    }

    /// Wait until no picture is being recorded.
    pub async fn pictures_recorded(&self) {
        let mut recording = self.deferred.recording.subscribe();
        let _ = recording.wait_for(|running| !running).await;
    }

    /// Record no more pictures, and wait for the one being written.
    pub async fn stop_recording_pictures(&self) {
        if let Some(inner) = self.deferred.inner.get() { inner.lock().unwrap().pictures.clear(); }
        self.pictures_recorded().await;
    }

    /// Record the waiting pictures, in one task however many lists found them. It ends when none
    /// waits, or when the store goes.
    fn record_pictures(&self) {
        if !self.deferred.recording.send_if_modified(|running| !std::mem::replace(running, true)) { return; }
        tokio::spawn(record_waiting(
            Arc::downgrade(&self.deferred), self.policy.clone(), self.write_lock.clone(),
            Recording(Some(self.deferred.recording.clone())),
        ));
    }

    /// The next pictures to record. Without any, the recording is done: said while the store is
    /// held, so a picture found next starts another.
    fn next_pictures(&self, recording: &mut Recording) -> Vec<(String, PathBuf)> {
        let Some(inner) = self.deferred.inner.get() else { return Vec::new() };
        let mut inner = inner.lock().unwrap();
        let next: Vec<_> = inner.pictures.iter().filter(|(_, picture)| !picture.tried).take(BATCH)
            .map(|(id, picture)| (id.clone(), PathBuf::from(&picture.path))).collect();
        if next.is_empty() {
            inner.tell_recorded();
            recording.done();
        }
        next
    }

    /// Record one waiting picture, if it still waits. The store's other writes go between two.
    async fn record_picture(&self, id: &str) -> io::Result<()> {
        let lock = self.write_lock.clone().lock_owned().await;
        let (store, id) = (self.clone(), id.to_owned());
        tokio::task::spawn_blocking(move || -> io::Result<()> {
            let _lock = lock;
            let shared = store.inner().map_err(io::Error::other)?;
            let picture = shared.lock().unwrap().pictures.get(&id).cloned();
            let Some(picture) = picture else { return Ok(()) };
            // (Read before the store is held: a list doesn't wait for it.)
            let (at_ms, seen) = (kuvo_store::now_ms(), picture.read());
            let mut inner = shared.lock().unwrap();
            inner.record_picture(&id, seen, at_ms)
        }).await.map_err(io::Error::other)?
    }

    /// Whether nothing more can be written until Kuvo opens the record again. (The pictures
    /// recorded before that are told of now.)
    fn stuck(&self) -> bool {
        let Some(inner) = self.deferred.inner.get() else { return true };
        let mut inner = inner.lock().unwrap();
        if !inner.journal_consistent { inner.tell_recorded(); }
        !inner.journal_consistent
    }

    /// Record `id` now if it's a waiting picture: it's about to be changed, or its history read.
    pub(crate) async fn take_in(&self, id: &str) {
        let Some(inner) = self.deferred.inner.get() else { return };
        let path = inner.lock().unwrap().pictures.get(id).map(|picture| PathBuf::from(&picture.path));
        let Some(path) = path else { return };
        self.policy.learn(&[path]).await;
        if let Err(error) = self.record_picture(id).await { eprintln!("Could not record a conversation picture: {error}"); }
        // (The task tells of it with the others, while it runs.)
        let running = *self.deferred.recording.borrow();
        if !running { inner.lock().unwrap().tell_recorded(); }
    }

    /// A waiting picture as its record will have it, or nothing when `id` isn't one.
    pub(crate) fn waiting(&self, id: &str) -> Option<Artifact> {
        let inner = self.deferred.inner.get()?.lock().unwrap();
        inner.waiting_artifact(id).ok().flatten()
    }

    /// The file of a waiting picture's version `n`, when that version isn't recorded yet.
    pub(super) fn waiting_original(&self, id: &str, n: u64) -> Option<WaitingPicture> {
        let inner = self.deferred.inner.get()?.lock().unwrap();
        let artifact = inner.waiting_artifact(id).ok()??;
        let latest = artifact.versions.last()?;
        if latest.n != n || latest.hash.is_some() { return None; }
        inner.pictures.get(id).cloned()
    }

    /// A waiting picture's bytes, unless it's one no copy may be shown of.
    pub(super) async fn read_original(&self, picture: WaitingPicture) -> Option<Vec<u8>> {
        let path = PathBuf::from(&picture.path);
        self.policy.learn(std::slice::from_ref(&path)).await;
        if self.policy.privacy(&path).is_some() { return None; }
        match tokio::task::spawn_blocking(move || picture.read()).await {
            Ok(LookOutcome::File(file)) => file.bytes,
            _ => None,
        }
    }
}

/// Record every waiting picture. The store is only borrowed for each, so it can go meanwhile.
async fn record_waiting(
    deferred: Weak<Deferred>, policy: CopyPolicy, write_lock: Arc<tokio::sync::Mutex<()>>, mut recording: Recording,
) {
    let open = || deferred.upgrade().map(|deferred| ArtifactStore {
        deferred, policy: policy.clone(), write_lock: write_lock.clone(),
    });
    loop {
        let next = open().map(|store| store.next_pictures(&mut recording)).unwrap_or_default();
        if next.is_empty() { return; }
        policy.learn(&next.iter().map(|(_, path)| path.clone()).collect::<Vec<_>>()).await;
        for (id, _) in next {
            let Some(store) = open() else { return };
            if let Err(error) = store.record_picture(&id).await {
                eprintln!("Could not record a conversation picture: {error}");
                // (Those left stay listed, as they're found on disk.)
                if store.stuck() { return; }
            }
        }
    }
}

impl StoreInner {
    /// Keep those the record doesn't have, to be listed and recorded. Whether there are any.
    fn keep_waiting(&mut self, found: Vec<WaitingPicture>) -> io::Result<bool> {
        let mut any = false;
        for picture in found {
            let id = ArtifactStore::id_of(&picture.path);
            if self.artifacts.get_checked(&id)?.is_some_and(|artifact| picture.is_recorded(&artifact)) { continue; }
            self.know_file(&id, &picture.path);
            self.pictures.insert(id, picture);
            any = true;
        }
        Ok(any)
    }

    fn record_picture(&mut self, id: &str, seen: LookOutcome, at_ms: i64) -> io::Result<()> {
        let Some(waiting) = self.pictures.get_mut(id) else { return Ok(()) };
        waiting.tried = true;
        let picture = waiting.clone();
        // (Gone or unreadable: nothing is recorded, and a list leaves out one that's gone.)
        if !matches!(seen, LookOutcome::File(_)) { return Ok(()); }
        if !self.artifacts.get_checked(id)?.is_some_and(|artifact| picture.is_recorded(&artifact)) {
            let made = Made {
                via: "attachment".into(),
                where_: MadeWhere { session: Some(picture.session.clone()), ..Default::default() },
                at: picture.at,
                ..Default::default()
            };
            self.quiet = true;
            self.change_now(&picture.path, &made, Some((seen, at_ms)));
            self.quiet = false;
            if !self.artifacts.get_checked(id)?.is_some_and(|artifact| picture.is_recorded(&artifact)) {
                return Err(io::Error::other("it couldn't be written"));
            }
            self.untold = Some(id.to_owned());
        }
        self.pictures.remove(id);
        Ok(())
    }

    /// Tell those following the record once of all the pictures recorded since the last time.
    fn tell_recorded(&mut self) {
        let Some(id) = self.untold.take() else { return };
        if let Some(artifact) = self.artifacts.get(&id) { self.told(artifact); }
    }

    /// The waiting picture `id` as its record will have it, with what isn't known until it's
    /// read (its hash) left out. Nothing when it doesn't wait, or is recorded already.
    fn waiting_artifact(&self, id: &str) -> io::Result<Option<Artifact>> {
        let Some(picture) = self.pictures.get(id) else { return Ok(None) };
        let recorded = self.artifacts.get_checked(id)?;
        if recorded.as_ref().is_some_and(|artifact| picture.is_recorded(artifact)) { return Ok(None); }
        let at = stamp(picture.at.unwrap_or_else(|| self.now()));
        let mut artifact = recorded.unwrap_or_else(|| Artifact::from_header(ArtifactHeader {
            id: id.to_owned(),
            path: picture.path.clone(),
            name: basename(&picture.path).to_owned(),
            kind: Kind::Image,
            mime: type_of(&picture.path, false).to_owned(),
            where_: Where::default(),
            pinned: None,
            gone: None,
            shown: None,
            living: None,
            git: None,
            updated: at.clone(),
        }, Vec::new()));
        artifact.gone = None;
        if !artifact.where_.sessions.contains(&picture.session) { artifact.where_.sessions.push(picture.session.clone()); }
        let latest = artifact.versions.last();
        if latest.is_none_or(|v| v.before == Some(true) || v.status == VersionStatus::Deleted) {
            let version = Version {
                n: latest.map_or(1, |v| v.n + 1),
                at: at.clone(),
                via: vec!["attachment".into()],
                edits: 1,
                size: picture.stamp.size,
                reason: if is_secret(&picture.path) { Some(NoCopy::Secret) } else { (picture.stamp.size > COPY_LIMIT).then_some(NoCopy::TooBig) },
                ..Default::default()
            };
            artifact.updated = at;
            artifact.versions.push(version);
        }
        Ok(Some(artifact))
    }

    /// The waiting pictures a list of `sessions` (every conversation's, without) and `kind` has.
    pub(super) fn waiting_outputs(&self, sessions: Option<&[String]>, kind: Option<Kind>) -> io::Result<Vec<Summary>> {
        let mut found = Vec::new();
        for id in self.pictures.keys() {
            let Some(artifact) = self.waiting_artifact(id)? else { continue };
            if sessions.is_none_or(|sessions| artifact.where_.sessions.iter().any(|s| sessions.contains(s)))
                && kind.is_none_or(|kind| matches_output_kind(kind, artifact.kind, &artifact.name))
            {
                found.push(make_summary(artifact));
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
#[path = "store_pictures_tests.rs"]
mod tests;
