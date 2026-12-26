//! What became of another computer's archive list and notices, a line each beside the whole file: a
//! change as it came, or only that it's the same at a later revision. A line that doesn't start
//! from what's there is passed over, so an earlier Kuvo, which reads and writes the whole file
//! alone, leaves nothing wrong. Nothing waits for the disk: without the last lines the copy is an
//! earlier one, and the next check brings what it lacks.
use super::*;
use crate::copy_delta;

/// The whole file is written again past either: a start goes through all of them.
const MOST: u64 = 256 * 1024;
const MOST_LINES: usize = 256;

#[derive(Serialize, Deserialize)]
struct Line {
    at: Millis,
    seen: Millis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delta: Option<Value>,
    /// The digest of the copy that is still so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    same: Option<String>,
}

/// How a copy came to be what it is.
pub(super) enum Since {
    Whole,
    Change(Value),
    Same,
}

#[derive(Clone, Copy, Default)]
struct Written {
    length: u64,
    lines: usize,
}

#[derive(Default)]
pub(super) struct CopyChanges(BTreeMap<(ComputerKey, &'static str), Written>);

fn path(run: &Path, key: &ComputerKey, file: &str) -> PathBuf {
    copy_path(run, key, &file.replace("-v1.json", "-changes-v1.jsonl"))
}

impl CopyChanges {
    /// The copies of `file` as they were last.
    pub fn read<T: Said>(&mut self, run: &Path, roster: &Roster, file: &'static str) -> BTreeMap<ComputerKey, Arc<Copy<T>>> {
        let mut copies = read_copies::<T>(run, roster, file);
        for (key, copy) in &mut copies {
            let lines = fs::read(path(run, key, file)).unwrap_or_default();
            if let Some(last) = self.replay((*key, file), copy, &lines) {
                *copy = Arc::new(last);
            }
        }
        copies
    }

    fn replay<T: Said>(&mut self, of: (ComputerKey, &'static str), copy: &Copy<T>, lines: &[u8]) -> Option<Copy<T>> {
        let written = self.0.entry(of).or_default();
        let mut text = copy.bytes()?.to_vec();
        let mut is = copy_delta::digest(&text);
        let (mut at, mut seen) = (copy.at, copy.seen);
        for line in lines.split_inclusive(|byte| *byte == b'\n') {
            let Some(Line { at: later, seen: heard, delta, same }) = line.strip_suffix(b"\n").and_then(|line| serde_json::from_slice(line).ok()) else { break };
            written.length += line.len() as u64;
            written.lines += 1;
            if later < at { continue; }
            match delta {
                Some(delta) => {
                    let Some(next) = copy_delta::follow(&text, &is, delta) else { continue };
                    (text, is) = next;
                }
                None if same.as_ref() == Some(&is) => {}
                None => continue,
            }
            (at, seen) = (later, heard);
        }
        if (at, seen) == (copy.at, copy.seen) {
            return None;
        }
        let last = (copy_delta::digest(&text) == is).then(|| serde_json::from_slice(&text).ok()).flatten()
            .and_then(|said| Copy::read(at, seen, &said));
        if last.is_none() {
            // (Damaged: the copy is what the whole file has, and that is written next.)
            written.lines = MOST_LINES;
        }
        last
    }

    pub fn keep<T: Said>(&mut self, run: &Path, key: ComputerKey, file: &'static str, copy: &Copy<T>, since: Since) -> io::Result<()> {
        let written = self.0.entry((key, file)).or_default();
        let (delta, same) = match since {
            Since::Whole => (None, None),
            Since::Change(delta) => (Some(delta), None),
            Since::Same => (None, copy.bytes().map(|bytes| copy_delta::digest(&bytes))),
        };
        let changes = path(run, &key, file);
        if delta.is_some() || same.is_some() {
            let mut line = serde_json::to_vec(&Line { at: copy.at, seen: copy.seen, delta, same })?;
            line.push(b'\n');
            let length = written.length + line.len() as u64;
            if written.lines < MOST_LINES && length <= MOST
                && kuvo_store::files::append_unflushed(&changes, written.length, &line).is_ok()
            {
                *written = Written { length, lines: written.lines + 1 };
                return Ok(());
            }
        }
        copy.keep(&copy_path(run, &key, file))?;
        // (Left there, they'd be passed over, and the next line goes in their place.)
        *written = Written::default();
        let _ = fs::remove_file(changes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{directory::Member, session::ComputerKind};

    const KEY: ComputerKey = [7; 32];

    fn archive(rows: usize) -> Value {
        json!({"groups": [{"id": "g", "name": "Studio", "rows": (0..rows).map(|n| json!({"id": format!("ses_{n:04}"), "title": format!("Conversation {n}")})).collect::<Vec<_>>()}]})
    }

    /// Any copy said by its bytes: these hold for the archive list and the notices alike.
    #[derive(Clone, Debug, PartialEq, Serialize)]
    struct Any(Value);
    impl Said for Any {
        const BY_BYTES: bool = true;
        fn read(said: &Value) -> Result<Self, serde_json::Error> { Ok(Self(said.clone())) }
    }

    fn roster() -> Roster {
        Roster { here: None, main: None, name: "Lab".into(), members: vec![Member {
            id: None, key: KEY, address: None, name: "Studio".into(), kind: ComputerKind::Machine,
        }] }
    }

    fn copy(at: Millis, value: &Value) -> Copy<Any> { Copy::read(at, at, value).unwrap() }
    fn change(from: &Value, to: &Value) -> Since {
        let bytes = |value| serde_json::to_vec(value).unwrap();
        Since::Change(copy_delta::between(&bytes(from), &bytes(to)).unwrap())
    }
    fn read(run: &Path) -> (CopyChanges, Option<Arc<Copy<Any>>>) {
        let mut changes = CopyChanges::default();
        let copy = changes.read(run, &roster(), ARCHIVE_FILE).remove(&KEY);
        (changes, copy)
    }
    fn is(copy: &Option<Arc<Copy<Any>>>) -> (Millis, Value) {
        let copy = copy.as_ref().unwrap();
        (copy.at, copy.value.0.clone())
    }

    #[test]
    fn a_change_is_a_line_and_the_whole_list_stays_as_it_is() {
        let run = tempfile::tempdir().unwrap();
        let run = run.path();
        let (whole, lines) = (copy_path(run, &KEY, ARCHIVE_FILE), path(run, &KEY, ARCHIVE_FILE));
        let lists: Vec<_> = (2000..2004).map(archive).collect();
        let mut changes = CopyChanges::default();
        changes.keep(run, KEY, ARCHIVE_FILE, &copy(1, &lists[0]), Since::Whole).unwrap();
        let before = fs::read(&whole).unwrap();
        changes.keep(run, KEY, ARCHIVE_FILE, &copy(2, &lists[1]), change(&lists[0], &lists[1])).unwrap();
        changes.keep(run, KEY, ARCHIVE_FILE, &copy(3, &lists[1]), Since::Same).unwrap();
        assert_eq!(fs::read(&whole).unwrap(), before);
        assert!(fs::metadata(&lines).unwrap().len() < 700);

        // Started again, it goes on from there.
        let (mut changes, kept) = read(run);
        assert_eq!(is(&kept), (3, lists[1].clone()));
        changes.keep(run, KEY, ARCHIVE_FILE, &copy(4, &lists[2]), change(&lists[1], &lists[2])).unwrap();
        assert_eq!(is(&read(run).1), (4, lists[2].clone()));

        // A line cut short by a crash isn't there, and the next one takes its place.
        let all = fs::read(&lines).unwrap();
        fs::write(&lines, &all[..all.len() - 9]).unwrap();
        let (mut changes, kept) = read(run);
        assert_eq!(is(&kept), (3, lists[1].clone()));
        changes.keep(run, KEY, ARCHIVE_FILE, &copy(5, &lists[3]), change(&lists[1], &lists[3])).unwrap();
        assert_eq!(is(&read(run).1), (5, lists[3].clone()));

        // An earlier Kuvo was here meanwhile and wrote the whole list: its lines are passed over.
        copy(6, &lists[2]).keep(&whole).unwrap();
        let (mut changes, kept) = read(run);
        assert_eq!(is(&kept), (6, lists[2].clone()));
        changes.keep(run, KEY, ARCHIVE_FILE, &copy(7, &lists[3]), change(&lists[2], &lists[3])).unwrap();
        assert_eq!(is(&read(run).1), (7, lists[3].clone()));

        // A line that says something else than it is: what the whole file has counts. (The last one:
        // those before it are passed over.)
        let mut wrong = fs::read_to_string(&lines).unwrap();
        let at = wrong.rfind("Conversation 2002").unwrap();
        wrong.replace_range(at..at + 17, "Conversation 2992");
        fs::write(&lines, wrong).unwrap();
        let (mut changes, kept) = read(run);
        assert_eq!(is(&kept), (6, lists[2].clone()));
        changes.keep(run, KEY, ARCHIVE_FILE, &copy(8, &lists[3]), change(&lists[2], &lists[3])).unwrap();
        assert!(!lines.exists());
        assert_eq!(is(&read(run).1), (8, lists[3].clone()));
    }

    #[test]
    fn the_lines_have_an_end() {
        let run = tempfile::tempdir().unwrap();
        let run = run.path();
        let lists = [archive(300), archive(301)];
        let mut changes = CopyChanges::default();
        changes.keep(run, KEY, ARCHIVE_FILE, &copy(1, &lists[0]), Since::Whole).unwrap();
        let mut most = 0;
        for n in 2..1000 {
            let (before, now) = (&lists[n % 2], &lists[(n + 1) % 2]);
            changes.keep(run, KEY, ARCHIVE_FILE, &copy(n as Millis, now), change(before, now)).unwrap();
            most = most.max(fs::metadata(path(run, &KEY, ARCHIVE_FILE)).map_or(0, |file| file.len()));
        }
        assert!(most <= MOST && most > 10_000, "{most}");
        assert_eq!(is(&read(run).1).0, 999);
    }
}
