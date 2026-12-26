//! An announcement word for word as it was told, kept so that after a restart the next one says
//! only what changed: this computer's own, with who was told it (`run/agents-told.jsonl`), and
//! each other computer's (`run/peers/<key>/agents-told.jsonl`). A line is a change from the text
//! before it. Nothing waits for the disk: a line lost to a power cut makes the next change start
//! from something else than the other has, and that one asks for all of it.
use super::*;
use crate::copy_delta;

pub(super) const FILE: &str = "agents-told.jsonl";
const MOST: u64 = 256 * 1024;

#[derive(Serialize, Deserialize)]
struct Line {
    /// Which computers have it, each at its revision.
    to: BTreeMap<String, Millis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whole: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delta: Option<Value>,
}

/// An announcement's revision, and its text without it.
pub(super) fn split(value: &Value) -> (Option<Millis>, Vec<u8>) {
    let mut value = value.clone();
    let at = value.as_object_mut().and_then(|fields| fields.shift_remove("at")).and_then(|at| at.as_i64());
    (at, serde_json::to_vec(&value).expect("announcement serializes"))
}

/// The text now, without its revision.
#[derive(Default)]
pub(super) struct Word {
    pub bytes: Vec<u8>,
    pub to: BTreeMap<String, Millis>,
    /// How much of the file is read or written here.
    length: u64,
}

impl Word {
    pub fn read(path: &Path) -> Self {
        let mut word = Self::default();
        for line in fs::read(path).unwrap_or_default().split_inclusive(|byte| *byte == b'\n') {
            let next = line.strip_suffix(b"\n").and_then(|line| serde_json::from_slice::<Line>(line).ok()).and_then(|line| {
                let bytes = match (line.whole, line.delta) {
                    (Some(whole), _) => serde_json::to_vec(&whole).ok()?,
                    (None, Some(delta)) => copy_delta::apply(&word.bytes, delta)?,
                    (None, None) => std::mem::take(&mut word.bytes),
                };
                Some((bytes, line.to))
            });
            let Some((bytes, to)) = next else { break };
            word = Self { bytes, to, length: word.length + line.len() as u64 };
        }
        word
    }

    /// The announcement that `change` makes of the one `key` has, if it was made from it.
    pub fn changed(&self, key: &str, mut change: Value) -> Option<Value> {
        if change["base"].as_i64().is_none_or(|base| self.to.get(key) != Some(&base)) {
            return None;
        }
        let bytes = copy_delta::apply(&self.bytes, change["delta"].take())?;
        let mut whole = serde_json::from_slice::<Value>(&bytes).ok().filter(Value::is_object)?;
        whole["at"] = change["at"].take();
        Some(whole)
    }

    /// Notes that `to` have `bytes` now, and nobody the text before. Where it can't be kept, it's
    /// here until the next restart.
    pub fn say(&mut self, path: &Path, bytes: Vec<u8>, to: BTreeMap<String, Millis>) -> io::Result<()> {
        let same = self.bytes == bytes;
        if same && self.to == to {
            return Ok(());
        }
        let delta = if same { None } else { copy_delta::between(&self.bytes, &bytes) };
        let line = |whole: bool| -> io::Result<Vec<u8>> {
            let mut line = serde_json::to_vec(&Line {
                to: to.clone(),
                whole: whole.then(|| serde_json::from_slice(&bytes)).transpose()?,
                delta: delta.clone().filter(|_| !whole),
            })?;
            line.push(b'\n');
            Ok(line)
        };
        let keep = || -> io::Result<u64> {
            if self.length > 0 && (same || delta.is_some()) {
                let line = line(false)?;
                let after = self.length + line.len() as u64;
                if after <= MOST && kuvo_store::files::append_unflushed(path, self.length, &line).is_ok() {
                    return Ok(after);
                }
            }
            let line = line(true)?;
            kuvo_store::files::write_atomic_unflushed(path, &line)?;
            Ok(line.len() as u64)
        };
        let kept = keep();
        *self = Self { bytes, to, length: *kept.as_ref().unwrap_or(&0) };
        kept.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(rows: usize, working: usize) -> Vec<u8> {
        let list: Vec<_> = (0..rows).map(|n| json!({"session": format!("ses_{n:020}"), "name": format!("Conversation {n}")})).collect();
        serde_json::to_vec(&json!({"list": list, "computer": {"working": working}})).unwrap()
    }

    #[test]
    fn a_change_is_a_line_and_is_there_after_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(FILE);
        let mut word = Word::read(&path);
        let to = |at: Millis| BTreeMap::from([("one".to_owned(), at)]);
        word.say(&path, text(500, 0), to(1)).unwrap();
        let whole = fs::metadata(&path).unwrap().len();
        for n in 1..=5 {
            word.say(&path, text(500, n), to(n as Millis + 1)).unwrap();
        }
        word.say(&path, text(500, 5), to(9)).unwrap();
        let after = fs::metadata(&path).unwrap().len();
        assert!(after - whole < 6 * 300, "{} bytes for six lines", after - whole);
        word.say(&path, text(500, 5), to(9)).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), after, "nothing for the same");
        let read = Word::read(&path);
        assert_eq!((read.bytes, read.to), (text(500, 5), to(9)));

        // Cut off anywhere, it's an earlier text whole, and goes on from there.
        let kept = fs::read(&path).unwrap();
        for cut in [kept.len() - 1, whole as usize + 40, whole as usize, 100, 0] {
            fs::write(&path, &kept[..cut]).unwrap();
            let mut read = Word::read(&path);
            assert!(read.bytes.is_empty() || (0..=5).any(|n| read.bytes == text(500, n)));
            read.say(&path, text(500, 8), to(20)).unwrap();
            let read = Word::read(&path);
            assert_eq!((read.bytes, read.to), (text(500, 8), to(20)), "cut at {cut}");
        }
    }

    #[test]
    fn it_never_grows_past_its_limit() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(FILE);
        let mut word = Word::default();
        let mut most = 0;
        for n in 0..1500 {
            word.say(&path, text(300, n), BTreeMap::from([("one".to_owned(), n as Millis)])).unwrap();
            most = most.max(fs::metadata(&path).unwrap().len());
        }
        assert!(most > MOST / 2 && most <= MOST, "{most}");
        assert_eq!(Word::read(&path).bytes, text(300, 1499));
    }
}
