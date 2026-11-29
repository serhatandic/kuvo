//! Each conversation's header as it was last listed, kept with the stamps of the files it was
//! read from. A listing reads again only the conversations whose files moved: on a computer that
//! has worked a while there are thousands, most of them idle, and most without an activity stamp
//! of their own, which only their transcript can tell.

use super::{SessionHeader, TRANSCRIPT, activity, read_header};
use std::{
    collections::HashMap,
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

#[derive(Clone, Default)]
pub(super) struct Listed(Arc<Mutex<HashMap<String, Kept>>>);

impl Listed {
    /// The headers in `root`'s conversation folders, by id. Each file's stamp is taken before it's
    /// read, so a write while it's read is read again next time.
    pub(super) fn headers(&self, root: &Path, ids: Vec<String>) -> Vec<SessionHeader> {
        let mut kept = self.0.lock().expect("listed conversations");
        let mut next = HashMap::with_capacity(ids.len());
        let mut headers = Vec::with_capacity(ids.len());
        for id in ids {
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
