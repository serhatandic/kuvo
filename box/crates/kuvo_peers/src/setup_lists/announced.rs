//! What your other computers last told this one of their agents, kept in `run/peer-agents.json`.
//! A computer's news is a line in `run/peer-agents-changes.jsonl` beside it: what became of its
//! entry, from the entry before. The whole file is written only for a computer that's new there or
//! can do something else for some minutes (an earlier Kuvo reads this file alone, and asks for what
//! it missed), when the changes grow long, and now and then. One that starts can do less for a
//! moment, and then the same as before.
use super::*;
use crate::copy_delta;

const FILE: &str = "peer-agents.json";
pub const CHANGES: &str = "peer-agents-changes.jsonl";
const MOST_CHANGES: u64 = 256 * 1024;
/// For how long a computer can do something else before the whole file says so.
const LASTS: Millis = 300_000;
/// How far behind an earlier Kuvo may find when a computer was last heard from.
const WHOLE_EVERY: Millis = 6 * 3_600_000;

#[derive(Serialize, Deserialize)]
struct Line {
    key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delta: Option<Value>,
    /// Instead of a change that would be no shorter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whole: Option<Announcement>,
}

/// The file's one writer.
#[derive(Default)]
pub(super) struct Kept {
    /// How much of the changes is read or written here.
    length: u64,
    /// When the whole file was written.
    whole_at: Option<Millis>,
    /// What each computer can do as the whole file has it, and since when one can do something else.
    can: BTreeMap<String, Can>,
    other_since: Option<Millis>,
}

type Can = (Option<Vec<String>>, Option<crate::session::ComputerKind>);

fn can(all: &Announcements) -> BTreeMap<String, Can> {
    all.iter().map(|(id, entry)| (id.clone(), (entry.features.clone(), entry.kind))).collect()
}

/// One this box can't read (as an earlier Kuvo wrote it) leaves the others' as they are.
pub(super) fn read(run: &Path) -> (Announcements, Kept) {
    let path = run.join(FILE);
    let mut all: Announcements = kept::read::<BTreeMap<String, Value>>(&path)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(key, told)| match serde_json::from_value(told) {
            Ok(told) => Some((key, told)),
            Err(error) => {
                eprintln!("Kuvo couldn't read what {key} last said of its agents: {error}");
                None
            }
        })
        .collect();
    let written = fs::metadata(&path).and_then(|file| file.modified()).ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
    let mut kept = Kept { length: 0, whole_at: written.map(|at| at.as_millis() as Millis), can: can(&all), other_since: None };
    for line in fs::read(run.join(CHANGES)).unwrap_or_default().split_inclusive(|byte| *byte == b'\n') {
        // (Nothing waits for the disk here: after a power cut the end may be missing.)
        let Some(line) = line.strip_suffix(b"\n") else { break };
        let Ok(change) = serde_json::from_slice::<Line>(line) else { break };
        kept.length += line.len() as u64 + 1;
        let before = all.get(&change.key);
        let next = match (change.whole, change.delta) {
            (Some(whole), _) => Some(whole),
            (None, Some(delta)) => before
                .and_then(|entry| copy_delta::apply(&bytes(entry), delta))
                .and_then(|bytes| serde_json::from_slice(&bytes).ok()),
            _ => None,
        };
        // One from before the whole file was written, or from before an earlier Kuvo wrote it, is
        // over: it doesn't start from what's there, or would go back.
        if let Some(next) = next.filter(|next| before.is_none_or(|entry| (entry.at, entry.heard) <= (next.at, next.heard))) {
            all.insert(change.key, next);
        }
    }
    (all, kept)
}

fn bytes(entry: &Announcement) -> Vec<u8> {
    serde_json::to_vec(entry).expect("announcement serializes")
}

impl Kept {
    /// Keeps `id`'s entry in `all`, which was `before`.
    pub(super) fn keep(&mut self, run: &Path, all: &Announcements, id: &str, before: Option<&Announcement>, now: Millis) -> io::Result<()> {
        let entry = &all[id];
        let other = self.can.iter().any(|(id, (features, kind))| all.get(id).is_some_and(|entry| &entry.features != features || &entry.kind != kind));
        let since = if other { *self.other_since.get_or_insert(now) } else { self.other_since = None; now };
        let line = match before {
            Some(before) if self.can.contains_key(id) && (0..LASTS).contains(&(now - since)) => {
                let (old, new) = (bytes(before), bytes(entry));
                if old == new {
                    return Ok(());
                }
                let delta = copy_delta::between(&old, &new);
                let whole = delta.is_none().then(|| entry.clone());
                Some(Line { key: id.to_owned(), delta, whole })
            }
            _ => None,
        };
        let whole_is_new = self.whole_at.is_some_and(|at| (0..WHOLE_EVERY).contains(&(now - at)));
        if let Some(line) = line.filter(|_| whole_is_new) {
            let mut line = serde_json::to_vec(&line)?;
            line.push(b'\n');
            let length = self.length + line.len() as u64;
            if length <= MOST_CHANGES
                && kuvo_store::files::append_unflushed(&run.join(CHANGES), self.length, &line).is_ok()
            {
                self.length = length;
                return Ok(());
            }
        }
        kept::write(&run.join(FILE), all)?;
        self.whole_at = Some(now);
        (self.can, self.other_since) = (can(all), None);
        // (Left there, they'd be passed over: they don't start from what's in the file now.)
        self.length = match fs::remove_file(run.join(CHANGES)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                eprintln!("Removing what changed in the computers' agents: {error}");
                self.length
            }
            _ => 0,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Millis = 1_800_000_000_000;

    fn entry(at: Millis, titles: usize) -> Announcement {
        let list: Vec<_> = (0..titles).map(|n| json!({"session": format!("ses_{n:020}"), "name": format!("Conversation {n}"), "kind": "session"})).collect();
        serde_json::from_value(json!({
            "at": at, "heard": at, "receivedAt": at, "list": list, "kind": "machine",
            "features": (0..200).map(|n| format!("a.feature-with-a-name-{n}")).collect::<Vec<_>>(),
            "computer": {"kuvo": "0.8.0", "working": 1},
        })).unwrap()
    }

    fn same(run: &Path, all: &Announcements) {
        let read = read(run).0;
        assert_eq!(serde_json::to_value(read).unwrap(), serde_json::to_value(all).unwrap());
    }

    fn change(run: &Path, kept: &mut Kept, all: &mut Announcements, id: &str, now: Millis, next: impl FnOnce(&mut Announcement)) {
        let before = all.get(id).cloned();
        let mut entry = before.clone().unwrap_or_else(|| entry(now, 40));
        next(&mut entry);
        all.insert(id.into(), entry);
        kept.keep(run, all, id, before.as_ref(), now).unwrap();
        same(run, all);
    }

    #[test]
    fn a_computers_news_is_a_line_and_not_every_computer_again() {
        let folder = tempfile::tempdir().unwrap();
        let run = folder.path();
        let (mut all, mut kept) = read(run);
        for id in ["one", "two", "three", "four"] {
            change(run, &mut kept, &mut all, id, NOW, |_| ());
        }
        let whole = fs::read(run.join(FILE)).unwrap();
        assert!(whole.len() > 30_000 && !run.join(CHANGES).exists());
        // Heard from, a conversation renamed, one more: a few hundred bytes each.
        change(run, &mut kept, &mut all, "two", NOW + 1, |entry| entry.heard = Some(NOW + 1));
        change(run, &mut kept, &mut all, "two", NOW + 2, |entry| { entry.at = NOW + 2; entry.list[7].name = "Renamed".into(); });
        change(run, &mut kept, &mut all, "three", NOW + 3, |entry| { entry.at = NOW + 3; entry.list.remove(3); });
        assert_eq!(fs::read(run.join(FILE)).unwrap(), whole);
        let length = fs::metadata(run.join(CHANGES)).unwrap().len();
        assert!(length < 3 * 450, "{length} bytes for three changes");
        // Nothing for what's the same.
        change(run, &mut kept, &mut all, "three", NOW + 4, |entry| entry.confirmed_this_run = true);
        assert_eq!(fs::metadata(run.join(CHANGES)).unwrap().len(), length);

        // Started again, it goes on where it was; what a power cut left at the end is written over.
        std::io::Write::write_all(&mut fs::OpenOptions::new().append(true).open(run.join(CHANGES)).unwrap(), b"{\"key\":\"o").unwrap();
        let (mut all, mut kept) = read(run);
        change(run, &mut kept, &mut all, "one", NOW + 5, |entry| entry.heard = Some(NOW + 5));

        // It starts: for a moment it can do less.
        let whole = fs::read(run.join(FILE)).unwrap();
        let features = all["one"].features.clone();
        change(run, &mut kept, &mut all, "one", NOW + 6, |entry| entry.features.as_mut().unwrap().truncate(150));
        change(run, &mut kept, &mut all, "one", NOW + 6, |entry| entry.features = features);
        change(run, &mut kept, &mut all, "one", NOW + 6 + LASTS, |entry| entry.heard = Some(NOW + 6 + LASTS));
        assert_eq!(fs::read(run.join(FILE)).unwrap(), whole);
        // What it can do from now on is in the file an earlier Kuvo reads within minutes.
        let now = NOW + 6 + LASTS;
        change(run, &mut kept, &mut all, "one", now, |entry| entry.features.as_mut().unwrap().push("new".into()));
        assert_eq!(fs::read(run.join(FILE)).unwrap(), whole);
        change(run, &mut kept, &mut all, "two", now + LASTS, |entry| entry.heard = Some(now + LASTS));
        assert!(!run.join(CHANGES).exists());
        let now = now + LASTS;
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(run.join(FILE)).unwrap()).unwrap(), serde_json::to_value(&all).unwrap());
        // As is all of it now and then.
        change(run, &mut kept, &mut all, "one", now + 7, |entry| entry.heard = Some(now + 7));
        assert!(run.join(CHANGES).exists());
        change(run, &mut kept, &mut all, "one", now + 7 + WHOLE_EVERY, |entry| entry.heard = Some(now + 7 + WHOLE_EVERY));
        assert!(!run.join(CHANGES).exists());
    }

    #[test]
    fn changes_from_before_an_earlier_kuvo_wrote_the_file_are_over() {
        let folder = tempfile::tempdir().unwrap();
        let run = folder.path();
        let (mut all, mut kept) = read(run);
        change(run, &mut kept, &mut all, "one", NOW, |_| ());
        let first = fs::read(run.join(FILE)).unwrap();
        change(run, &mut kept, &mut all, "one", NOW + 1, |entry| { entry.at = NOW + 1; entry.list.truncate(5); });
        // The earlier Kuvo takes a later announcement, and writes the whole file.
        let later = Announcements::from([("one".to_owned(), entry(NOW + 9, 3))]);
        kept::write(&run.join(FILE), &later).unwrap();
        same(run, &later);
        // A file from a backup and its changes: they lead on from it.
        fs::write(run.join(FILE), first).unwrap();
        assert_eq!(read(run).0["one"].list.len(), 5);
        // The new one takes over from the earlier Kuvo's: the old change stays over.
        kept::write(&run.join(FILE), &later).unwrap();
        let (mut all, mut kept) = read(run);
        change(run, &mut kept, &mut all, "one", NOW + 10, |entry| entry.heard = Some(NOW + 10));
        assert_eq!(all["one"].list.len(), 3);
    }

    #[test]
    fn the_changes_never_grow_past_their_limit() {
        let folder = tempfile::tempdir().unwrap();
        let run = folder.path();
        let (mut all, mut kept) = read(run);
        change(run, &mut kept, &mut all, "one", NOW, |_| ());
        let mut most = 0;
        for n in 1..1500 {
            let before = all["one"].clone();
            all.get_mut("one").unwrap().heard = Some(NOW + n);
            kept.keep(run, &all, "one", Some(&before), NOW + n).unwrap();
            most = most.max(fs::metadata(run.join(CHANGES)).map_or(0, |file| file.len()));
        }
        assert!(most > MOST_CHANGES / 2 && most <= MOST_CHANGES, "{most}");
        same(run, &all);
    }
}
