//! Each conversation's header as it was last listed, kept with the stamps of the files it was
//! read from. A listing reads again only the conversations whose files moved: on a computer that
//! has worked a while there are thousands, most of them idle, and most without an activity stamp
//! of their own, which only their transcript can tell. While the folder is watched, only the
//! conversations the watch names (or this store wrote) are looked at again at all: each listing
//! looked at every file of every one, several listings for each change (#5165).

use super::{SessionHeader, TRANSCRIPT, activity, read_header};
use kuvo_os::watch::{Notice, Options, Subscription, WatchHub};
use std::{
    collections::{HashMap, HashSet},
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
    Some([stamp(&folder.join(TRANSCRIPT))?, stamp(&folder.join(wal))?, stamp(&folder.join("messages.json"))?])
}

struct Kept {
    header_file: Stamp,
    /// Only for a header whose activity its transcript told.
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

#[derive(Default)]
struct Inner {
    kept: Mutex<HashMap<String, Kept>>,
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
        self.0.changes.lock().expect("listed conversations").watch.get_or_insert(watch);
    }

    /// A conversation this store wrote: looked at again at the next listing.
    pub(super) fn written(&self, id: &str) {
        self.0.changes.lock().expect("listed conversations").written.insert(id.to_owned());
    }

    /// The headers in `root`'s conversation folders, by id. Each file's stamp is taken before it's
    /// read, so a write while it's read is read again next time. While the folder is watched, a
    /// conversation the watch didn't name is taken as it was (what another program wrote shows
    /// once the watch tells of it).
    pub(super) fn headers(&self, root: &Path, ids: Vec<String>) -> Vec<SessionHeader> {
        let mut kept = self.0.kept.lock().expect("listed conversations");
        let changed = self.0.changes.lock().expect("listed conversations").take();
        let mut next = HashMap::with_capacity(ids.len());
        let mut headers = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(changed) = &changed
                && !changed.contains(&id)
                && let Some(old) = kept.remove(&id)
            {
                headers.push(old.header.clone());
                next.insert(id, old);
                continue;
            }
            let folder = root.join(&id);
            let header_file = stamp(&folder.join("session.json"));
            if let (Some(header_file), Some(old)) = (header_file, kept.remove(&id))
                && old.header_file == header_file
                && old.transcript.is_none_or(|was| transcript(&folder) == Some(was))
            {
                headers.push(old.header.clone());
                next.insert(id, old);
                continue;
            }
            let Ok(Some(header)) = read_header(&folder, &id) else { continue };
            let told = activity::lacks(&header).then(|| transcript(&folder));
            let header = activity::fill(&folder, header);
            // (A file that couldn't be stamped is read again each time.)
            if let (Some(header_file), None | Some(Some(_))) = (header_file, told) {
                next.insert(id, Kept { header_file, transcript: told.flatten(), header: header.clone() });
            }
            headers.push(header);
        }
        *kept = next;
        headers
    }
}
