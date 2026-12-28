//! Each conversation's header as it was last listed, kept with the stamps of the files it was
//! read from. A listing reads again only the conversations whose files moved: on a computer that
//! has worked a while there are thousands, most of them idle, and most without an activity stamp
//! of their own, which only their transcript can tell. While the folder is watched, only the
//! conversations the watch names (or this store wrote) are looked at again at all: each listing
//! looked at every file of every one, several listings for each change (#5165). Nor is the folder
//! read again then: the conversations kept are those it had, and those named since (#5263).

use super::{SessionHeader, TRANSCRIPT, activity, read_header};
use kuvo_os::watch::{Notice, Options, Subscription, WatchHub};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    io,
    path::Path,
    sync::{Arc, Mutex},
};

/// A file as a listing saw it (missing: `None`): which file, its size and when it was written.
/// When it was last touched otherwise (its permissions, say) isn't a change to it.
type Stamp = Option<(u64, u128, u64, i128)>;

fn stamp(path: &Path) -> Option<Stamp> {
    let stamp = kuvo_store::files::file_stamp(path).ok()?;
    Some(stamp.map(|s| (s.device, s.file, s.size, s.modified_ns)))
}

/// The files a header with no activity stamp of its own is told by.
fn transcript(folder: &Path) -> Option<[Stamp; 3]> {
    let wal = format!("{TRANSCRIPT}-wal");
    // (Opening a transcript with no WAL leaves an empty one beside it: the same.)
    let wal = stamp(&folder.join(wal))?.filter(|(_, _, size, _)| *size != 0);
    Some([stamp(&folder.join(TRANSCRIPT))?, wal, stamp(&folder.join("messages.json"))?])
}

struct Kept {
    header_file: Stamp,
    /// COMPAT(2027-03-11): Only for a header whose activity or legacy Auto model its transcript told.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    transcript: Option<[Stamp; 3]>,
    header: SessionHeader,
}

/// How long a listing goes on trusting the watch alone: then it looks at every conversation's
/// files once again, as a watch can lose changes without saying so (an overflow on Windows,
/// a folder just made on Linux).
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(30);

/// What changed since the last listing, as far as this store knows.
#[derive(Default)]
struct Changes {
    /// The conversations' folder, watched.
    watch: Option<Subscription>,
    /// Those this store wrote since.
    written: HashSet<String>,
    /// When every conversation's files were last looked at.
    looked: Option<std::time::Instant>,
}

impl Changes {
    /// The conversations to look at again: all of them (`None`), or those named since.
    fn take(&mut self) -> Option<HashSet<String>> {
        let mut named = std::mem::take(&mut self.written);
        let mut all = self.looked.is_none_or(|at| at.elapsed() >= LOOK_AGAIN);
        let Some(watch) = &mut self.watch else { all = true; return self.all(all, named) };
        // (A notice that woke whoever lists now was delivered to this watch too: taken here.)
        while let Some(notice) = watch.try_recv() {
            match notice {
                Notice::Changed { paths } => named.extend(
                    paths.iter().filter_map(|path| path.iter().next()?.to_str().map(str::to_owned)),
                ),
                Notice::Rescan => all = true,
                Notice::Failed(_) => {
                    self.watch = None;
                    all = true;
                    break;
                }
            }
        }
        self.all(all, named)
    }

    fn all(&mut self, all: bool, named: HashSet<String>) -> Option<HashSet<String>> {
        if all {
            self.looked = Some(std::time::Instant::now());
            return None;
        }
        Some(named)
    }
}

/// The headers as last listed, by id, and the conversations whose files couldn't be stamped,
/// which are read again at each listing.
#[derive(Default)]
struct Cache {
    kept: BTreeMap<String, Kept>,
    unkept: BTreeSet<String>,
    /// Those whose header couldn't be read when last looked at: looked at again at the next
    /// listing (one kept stays as it was meanwhile).
    retry: BTreeSet<String>,
    /// Those listed, but whose last use couldn't be read.
    unsure: BTreeSet<String>,
    /// The listing as last handed out, while nothing in it has changed.
    listing: Option<Arc<Vec<SessionHeader>>>,
    /// Something was read again since the listing was made (`look`).
    changed: bool,
}

#[derive(Default)]
struct Inner {
    kept: Mutex<Cache>,
    /// (Its own lock: taken briefly, never behind a listing.)
    changes: Mutex<Changes>,
}

#[derive(Clone, Default)]
pub(super) struct Listed(Arc<Inner>);

impl Listed {
    /// Watch `root` for the conversations that change, once.
    pub(super) async fn follow(&self, root: &Path) {
        if self.0.changes.lock().expect("listed conversations").watch.is_some() {
            return;
        }
        let Ok(watch) = WatchHub::default().subscribe(root, Options { recursive: true, create: false }).await else {
            return;
        };
        let mut changes = self.0.changes.lock().expect("listed conversations");
        if changes.watch.is_none() {
            changes.watch = Some(watch);
            // (What changed before it watched, it can't tell: every conversation is looked at
            // once more.)
            changes.looked = None;
        }
    }

    /// A conversation this store wrote: looked at again at the next listing.
    pub(super) fn written(&self, id: &str) {
        self.0.changes.lock().expect("listed conversations").written.insert(id.to_owned());
    }

    /// The headers in `root`'s conversation folders, in order of their ids (`ids`: the folder's
    /// conversations, read only when every one is to be looked at). Each file's stamp is taken
    /// before it's read, so a write while it's read is read again next time. While the folder is
    /// watched, a conversation the watch didn't name is taken as it was (what another program
    /// wrote shows once the watch tells of it).
    ///
    /// `whole`: the folder is read even then, so that what was made or removed just now shows
    /// whether or not the watch has told of it yet (for one-off readers; the session list follows
    /// the watch).
    pub(super) fn headers(
        &self,
        root: &Path,
        ids: impl FnOnce() -> io::Result<Vec<String>>,
        whole: bool,
    ) -> io::Result<Arc<Vec<SessionHeader>>> {
        self.read(root, ids, whole).map(|(headers, _)| headers)
    }

    /// As `headers`, or an error where one couldn't be read now: for whoever would take one that
    /// isn't listed for deleted, or one that's listed for as it was.
    pub(super) fn all(&self, root: &Path, ids: impl FnOnce() -> io::Result<Vec<String>>) -> io::Result<Arc<Vec<SessionHeader>>> {
        let (headers, unread) = self.read(root, ids, true)?;
        match unread {
            Some(id) => Err(io::Error::other(format!("The session {id} couldn't be read."))),
            None => Ok(headers),
        }
    }

    /// The headers, and one that couldn't be read now.
    fn read(
        &self,
        root: &Path,
        ids: impl FnOnce() -> io::Result<Vec<String>>,
        whole: bool,
    ) -> io::Result<(Arc<Vec<SessionHeader>>, Option<String>)> {
        let mut cache = self.0.kept.lock().expect("listed conversations");
        let changed = self.0.changes.lock().expect("listed conversations").take();
        let mut unkept = Vec::new();
        // (A folder that couldn't be read: what the watch told of is looked at again next time.)
        let ids = || {
            ids().inspect_err(|_| self.0.changes.lock().expect("listed conversations").looked = None)
        };
        match changed {
            None => {
                let mut next = Cache::default();
                let mut unchanged = cache.listing.is_some();
                for id in ids()? {
                    let old = cache.kept.remove(&id);
                    unchanged &= old.is_some();
                    if let Some(header) = look(root, &id, old, &mut next) {
                        unkept.push(header);
                    }
                }
                // (None read again, and none gone.)
                unchanged &= !next.changed && cache.kept.is_empty();
                next.listing = cache.listing.take().filter(|_| unchanged);
                *cache = next;
            }
            Some(named) => {
                let mut again: BTreeSet<String> = named
                    .into_iter()
                    .filter(|id| super::valid_id(id))
                    .chain(std::mem::take(&mut cache.unkept))
                    .chain(std::mem::take(&mut cache.retry))
                    .collect();
                if whole {
                    let here: BTreeSet<String> = ids()?.into_iter().collect();
                    let gone: Vec<String> =
                        cache.kept.keys().filter(|id| !here.contains(*id)).cloned().collect();
                    if !gone.is_empty() {
                        cache.listing = None;
                    }
                    for id in gone {
                        cache.kept.remove(&id);
                    }
                    again.extend(here.into_iter().filter(|id| !cache.kept.contains_key(id)));
                }
                for id in again {
                    let old = cache.kept.remove(&id);
                    if let Some(header) = look(root, &id, old, &mut cache) {
                        unkept.push(header);
                    }
                }
            }
        }
        cache.changed = false;
        let unread = cache.retry.iter().chain(&cache.unsure).next().cloned();
        if unkept.is_empty()
            && let Some(listing) = &cache.listing
        {
            return Ok((Arc::clone(listing), unread));
        }
        let mut headers: Vec<SessionHeader> =
            cache.kept.values().map(|kept| kept.header.clone()).collect();
        if !unkept.is_empty() {
            headers.extend(unkept);
            headers.sort_by(|left, right| left.id().cmp(right.id()));
        }
        let headers = Arc::new(headers);
        if cache.unkept.is_empty() {
            cache.listing = Some(Arc::clone(&headers));
        }
        Ok((headers, unread))
    }
}

/// Look at conversation `id` again, as `old` had it: kept in `cache` as it is now, or its header
/// when its files couldn't be stamped (it's looked at again at each listing). Gone, it's left out.
fn look(root: &Path, id: &str, old: Option<Kept>, cache: &mut Cache) -> Option<SessionHeader> {
    let folder = root.join(id);
    cache.unsure.remove(id);
    let header_file = stamp(&folder.join("session.json"));
    if let (Some(header_file), Some(was)) = (header_file, old.as_ref())
        && was.header_file == header_file
        && was.transcript.is_none_or(|was| transcript(&folder) == Some(was))
    {
        cache.kept.insert(id.to_owned(), old.expect("looked at"));
        return None;
    }
    let header = match read_header(&folder, id) {
        Ok(Some(header)) => header,
        // (Not read just now: as it was, looked at again next time.)
        Err(_) => {
            cache.retry.insert(id.to_owned());
            if let Some(old) = old {
                cache.kept.insert(id.to_owned(), old);
            }
            return None;
        }
        // (Its header is gone or another's, but what was said in it isn't: not deleted, unread.)
        Ok(None) if super::has_files(&folder) => {
            cache.retry.insert(id.to_owned());
            if old.is_some() {
                cache.listing = None;
                cache.changed = true;
            }
            return None;
        }
        // (Gone: if it was listed, the listing as it was handed out is no longer.)
        Ok(None) => {
            if old.is_some() {
                cache.listing = None;
                cache.changed = true;
            }
            return None;
        }
    };
    let old_auto = header.fields.get("model").is_some_and(|model| model["providerID"] == "auto");
    let told = (activity::lacks(&header) || old_auto).then(|| transcript(&folder));
    let (mut header, known) = activity::fill(&folder, header);
    let model_read = if old_auto {
        match super::last_assistant_model(&folder, None) {
            Ok(model) => {
                header.listed_model = model.map(Arc::new);
                true
            }
            Err(_) => false,
        }
    } else {
        true
    };
    let unkept = if known && model_read && let (Some(header_file), None | Some(Some(_))) = (header_file, told) {
        // Moving an old transcript into SQLite changes its stamp even when it
        // tells us the same activity and model. Keep sharing the header with
        // the sidebar and remember that we checked this version of the transcript.
        if let Some(mut was) = old
            && was.header_file == header_file
            && was.header.fields == header.fields
            && was.header.listed_model == header.listed_model
        {
            was.transcript = told.flatten();
            cache.kept.insert(id.to_owned(), was);
            return None;
        }
        cache.kept.insert(id.to_owned(), Kept { header_file, transcript: told.flatten(), header });
        None
    } else {
        // A file that couldn't be stamped or read is read again each time.
        cache.unkept.insert(id.to_owned());
        if !known {
            cache.unsure.insert(id.to_owned());
        }
        Some(header)
    };
    cache.listing = None;
    cache.changed = true;
    unkept
}
