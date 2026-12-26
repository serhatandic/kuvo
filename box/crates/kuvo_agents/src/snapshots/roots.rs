//! Which trees a store of snapshots keeps, and until when.
//!
//! `kuvo-snapshot-roots.json` holds them all. A capture adds a line to
//! `kuvo-snapshot-roots-changes.jsonl` beside it, and the whole file takes the lines in when the
//! store is compacted, or when they grow long. A line has the revision it makes: one the whole file
//! is at already, or past, is over.
use super::*;

const WHOLE: &str = "kuvo-snapshot-roots.json";
pub(super) const CHANGES: &str = "kuvo-snapshot-roots-changes.jsonl";
/// Some 500 captures.
const MOST_CHANGES: u64 = 64 * 1024;
/// A capture's time is told to the end of its hour, so the same files again change nothing for as
/// long. (Each message's own time decides whether it can still be undone.)
const HOUR: u64 = 60 * 60 * 1000;

/// The newest capture of each distinct tree. The revision changes with them and on a join, so an
/// in-flight compaction cannot discard new objects.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Roots {
    pub version: u8,
    pub revision: u64,
    #[serde(default)]
    pub compacted: bool,
    #[serde(default)]
    pub compacted_at: u64,
    #[serde(default)]
    pub joined: u64,
    pub trees: BTreeMap<String, u64>,
    /// Last captured tree for each worktree index, used to rebuild its cache
    /// after compaction without forgetting files that have become ignored.
    #[serde(default)]
    pub indexes: BTreeMap<String, String>,
    /// How much of the lines beside the file is in this.
    #[serde(skip)]
    changes: u64,
}

impl Default for Roots {
    fn default() -> Self {
        Self { version: 1, revision: 0, compacted: false, compacted_at: 0, joined: 0,
            trees: BTreeMap::new(), indexes: BTreeMap::new(), changes: 0 }
    }
}

#[derive(Serialize, Deserialize)]
struct Captured {
    revision: u64,
    tree: String,
    at: u64,
    index: String,
}

impl Roots {
    pub fn read(store: &Path) -> io::Result<Self> {
        let mut roots: Self = match kuvo_store::files::read(&store.join(WHOLE))? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            None => Self::default(),
        };
        if roots.version != 1 {
            return Err(io::Error::new(ErrorKind::InvalidData, "Unknown snapshot history format."));
        }
        let lines = kuvo_store::files::read(&store.join(CHANGES))?.unwrap_or_default();
        let lines = kuvo_store::files::complete_journal_prefix(&lines);
        for line in lines.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
            let line: Captured = serde_json::from_slice(line).map_err(io::Error::other)?;
            if line.revision > roots.revision {
                roots.revision = line.revision;
                roots.add(line.tree, line.at, line.index);
            }
        }
        roots.changes = lines.len() as u64;
        Ok(roots)
    }

    fn add(&mut self, tree: String, at: u64, index: String) {
        self.trees.entry(tree.clone()).and_modify(|old| *old = (*old).max(at)).or_insert(at);
        self.indexes.insert(index, tree);
    }

    /// `index`'s files were captured as `tree`, and that's saved. `whole`: in the whole file, where
    /// an earlier Kuvo may still have to read it.
    pub fn captured(&mut self, store: &Path, tree: &str, at: u64, index: &str, whole: bool) -> io::Result<()> {
        let at = at.div_ceil(HOUR) * HOUR;
        if self.trees.get(tree).is_some_and(|known| *known >= at) && self.indexes.get(index).is_some_and(|known| known == tree) {
            return Ok(());
        }
        self.revision += 1;
        self.add(tree.to_owned(), at, index.to_owned());
        let mut line = serde_json::to_vec(&Captured { revision: self.revision, tree: tree.to_owned(), at, index: index.to_owned() })?;
        line.push(b'\n');
        if whole || self.changes + line.len() as u64 > MOST_CHANGES {
            return self.write(store);
        }
        kuvo_store::files::append_journal_line(&store.join(CHANGES), &mut self.changes, &line)
    }

    /// The whole file, with what the lines said.
    pub fn write(&mut self, store: &Path) -> io::Result<()> {
        kuvo_store::files::write_atomic(&store.join(WHOLE), &serde_json::to_vec(self)?)?;
        if self.changes > 0 {
            // (Left there by a crash, they're over by their revision.)
            remove_if_there(&store.join(CHANGES))?;
            self.changes = 0;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 500_000 * HOUR + 1;

    fn tree(n: usize) -> String {
        format!("{n:040x}")
    }

    #[test]
    fn a_capture_is_one_line_however_many_there_are() {
        let folder = tempfile::tempdir().unwrap();
        let store = folder.path();
        let mut roots = Roots::default();
        for n in 0..2500 {
            roots.trees.insert(tree(n), NOW);
        }
        roots.write(store).unwrap();
        let whole = fs::read(store.join(WHOLE)).unwrap();
        let mut roots = Roots::read(store).unwrap();
        roots.captured(store, &tree(9000), NOW, "one", false).unwrap();
        roots.captured(store, &tree(9001), NOW, "two", false).unwrap();
        // The same files again, within the hour.
        roots.captured(store, &tree(9001), NOW + 1000, "two", false).unwrap();
        assert_eq!(fs::read(store.join(WHOLE)).unwrap(), whole);
        assert!(fs::metadata(store.join(CHANGES)).unwrap().len() < 300);

        // A line a power cut broke off is written over, and nothing before it is lost.
        std::io::Write::write_all(&mut fs::OpenOptions::new().append(true).open(store.join(CHANGES)).unwrap(), b"{\"revi").unwrap();
        let mut again = Roots::read(store).unwrap();
        assert!(again == roots);
        again.captured(store, &tree(9002), NOW, "one", false).unwrap();
        let mut again = Roots::read(store).unwrap();
        assert_eq!((again.trees.len(), again.indexes["one"].as_str()), (2503, tree(9002).as_str()));

        // The whole file takes them in; found again beside it after a crash, they're over.
        let lines = fs::read(store.join(CHANGES)).unwrap();
        again.trees.remove(&tree(9000));
        again.revision += 1;
        again.write(store).unwrap();
        assert!(!store.join(CHANGES).exists());
        fs::write(store.join(CHANGES), lines).unwrap();
        let mut after = Roots::read(store).unwrap();
        assert!(!after.trees.contains_key(&tree(9000)));
        after.captured(store, &tree(9003), NOW, "one", false).unwrap();
        assert!(Roots::read(store).unwrap().trees.contains_key(&tree(9003)));
    }

    #[test]
    fn the_lines_never_grow_past_their_limit_and_an_earlier_kuvo_finds_the_whole_file() {
        let folder = tempfile::tempdir().unwrap();
        let store = folder.path();
        let mut roots = Roots::default();
        let mut most = 0;
        for n in 0..1200 {
            roots.captured(store, &tree(n), NOW, "one", false).unwrap();
            most = most.max(fs::metadata(store.join(CHANGES)).map_or(0, |file| file.len()));
        }
        assert!(most > MOST_CHANGES / 2 && most <= MOST_CHANGES, "{most}");
        assert!(Roots::read(store).unwrap() == roots || Roots::read(store).unwrap().trees == roots.trees);
        // While an update is on trial.
        roots.captured(store, &tree(5000), NOW, "one", true).unwrap();
        assert!(!store.join(CHANGES).exists());
        let whole: Roots = serde_json::from_slice(&fs::read(store.join(WHOLE)).unwrap()).unwrap();
        assert_eq!(whole.trees.len(), 1201);
    }
}
