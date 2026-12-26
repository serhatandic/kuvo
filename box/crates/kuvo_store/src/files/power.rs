//! What a disk still holds after the power is cut at any moment of a save (for tests): the saves
//! note each file and folder they hand to the disk, each name they change and each time they wait
//! for the disk to keep what it was handed. A cut leaves what such a wait covered, and of the rest
//! anything or nothing. It trusts the calls themselves to do what they say, and
//! `kuvo_os::files::writable_volume` to tell volumes apart.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// A file's bytes handed to the disk.
    Bytes(PathBuf, Vec<u8>),
    /// A folder's names handed to the disk.
    Names(PathBuf),
    Renamed(PathBuf, PathBuf),
    Removed(PathBuf),
    /// A folder left as the disk keeps it already, from a save before.
    Kept(PathBuf),
    /// The disks these are on keep all they were handed.
    Settled(Vec<PathBuf>),
}

impl Step {
    pub fn settles(&self) -> bool {
        matches!(self, Self::Settled(waited) if !waited.is_empty())
    }
}

/// Whether waiting for the disks `waited` are on covers what `folder` holds.
fn covers(waited: &[PathBuf], folder: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        let volume = |path: &Path| kuvo_os::files::writable_volume(path).unwrap();
        volume(folder).is_none_or(|one| waited.iter().any(|path| volume(path) == Some(one)))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = folder;
        !waited.is_empty()
    }
}

thread_local! {
    static STEPS: RefCell<Option<Vec<Step>>> = const { RefCell::new(None) };
    static STOP: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

pub fn note(step: impl FnOnce() -> Step) {
    STEPS.with_borrow_mut(|steps| {
        if let Some(steps) = steps {
            steps.push(step());
            if STOP.get() == Some(steps.len()) {
                println!("stop here");
                std::io::stdin().read_line(&mut String::new()).unwrap();
                panic!("the parent did not kill the writer");
            }
        }
    });
}

fn publish(folder: &Path) -> Vec<Step> {
    let stage = tempfile::tempdir_in(folder).unwrap();
    use std::io::Write;
    let mut drafts = Vec::new();
    for name in ["agent", "transcript", "rollback"] {
        let draft = super::NewPayload::create(&stage, name).unwrap();
        draft.file().write_all(name.as_bytes()).unwrap();
        drafts.push(draft);
    }
    record(|| super::publish_new_with_header(stage, drafts, &folder.join("header"), b"listed").unwrap())
}

#[cfg(unix)]
#[test]
fn a_power_cut_cannot_leave_a_visible_header_without_its_whole_contents() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().canonicalize().unwrap();
    let steps = publish(&folder);
    let header = folder.join("header");
    // A rename can survive immediately, even before the folder flush. At that
    // instant every earlier name must already survive losing all pending writes.
    let visible = steps.iter().position(|s| matches!(s, Step::Renamed(_, to) if to == &header)).unwrap();
    let before = &steps[..visible];
    assert_eq!(before.iter().filter(|s| matches!(s, Step::Names(p) if p == &folder)).count(), 1);
    for file in ["agent", "transcript", "rollback"] {
        check(before, &folder.join(file), None, Some(file.as_bytes())).unwrap();
        let mut missing = before.to_owned();
        missing.retain(|s| !matches!(s, Step::Bytes(path, _) if path.ends_with(file)));
        assert!(check(&missing, &folder.join(file), None, Some(file.as_bytes())).is_err());
    }
    check(&steps, &header, None, Some(b"listed")).unwrap();
    let mut missing = before.to_owned();
    missing.retain(|s| !matches!(s, Step::Names(p) if p == &folder));
    assert!(check(&missing, &folder.join("transcript"), None, Some(b"transcript")).is_err());
}

#[test]
fn a_conflict_keeps_the_existing_file_and_never_lists_the_set() {
    use std::io::Write;
    let root = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir_in(root.path()).unwrap();
    let draft = super::NewPayload::create(&stage, "transcript").unwrap();
    draft.file().write_all(b"new").unwrap();
    let transcript = root.path().join("transcript");
    std::fs::write(&transcript, b"already here").unwrap();
    let header = root.path().join("header");
    assert!(super::publish_new_with_header(stage, vec![draft], &header, b"listed").is_err());
    assert_eq!(std::fs::read(transcript).unwrap(), b"already here");
    assert!(!header.exists());
}

#[test]
fn killing_a_publisher_at_every_step_never_lists_a_partial_set() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    const CUT: &str = "KUVO_TEST_STOP_AT_PUBLICATION";
    if let Ok(stop) = std::env::var(CUT) {
        STOP.set(Some(stop.parse().unwrap()));
        publish(&std::env::current_dir().unwrap());
        return;
    }
    let mut listed = false;
    for stop in 1.. {
        let root = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["killing_a_publisher_at_every_step_never_lists_a_partial_set", "--nocapture"])
            .current_dir(root.path()).env(CUT, stop.to_string())
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let output = child.stdout.take().unwrap();
        let (sent, event) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let stopped = BufReader::new(output).lines().any(|line| line.unwrap().contains("stop here"));
            let _ = sent.send(stopped);
        });
        let stopped = event.recv_timeout(std::time::Duration::from_secs(30));
        if !matches!(stopped, Ok(false)) {
            let _ = child.kill();
        }
        let status = child.wait().unwrap();
        reader.join().unwrap();
        let stopped = stopped.expect("the publisher stalled");
        assert_eq!(status.success(), !stopped);
        let header = root.path().join("header");
        if header.exists() {
            assert_eq!(std::fs::read(header).unwrap(), b"listed");
            for file in ["agent", "transcript", "rollback"] {
                assert_eq!(std::fs::read(root.path().join(file)).unwrap(), file.as_bytes());
            }
            listed |= stopped;
        }
        if !stopped {
            assert!(listed);
            break;
        }
    }
}

/// The steps `save` takes on this thread.
pub fn record(save: impl FnOnce()) -> Vec<Step> {
    STEPS.set(Some(vec![]));
    save();
    STEPS.take().unwrap()
}

/// A file as a name may find it: its bytes, and whether the disk keeps them.
type File = (Vec<u8>, bool);

/// Check a save of `file` from `old` to `new` (each its whole contents, or no file) against a cut
/// after each of its steps: it's never partly there, and once the save has returned it's `new`,
/// in folders whose own names are kept up to the root.
pub fn check(steps: &[Step], file: &Path, old: Option<&[u8]>, new: Option<&[u8]>) -> Result<(), String> {
    // By name, as the running system sees them; those not listed are as they were.
    let mut files: BTreeMap<PathBuf, File> = BTreeMap::new();
    let mut live: Option<File> = old.map(|bytes| (bytes.to_vec(), true));
    // What a cut may leave under the name: what the disk keeps, and each change since.
    let mut maybe = vec![live.clone()];
    let mut handed = false;
    let (mut names, mut kept) = (BTreeSet::<PathBuf>::new(), BTreeSet::<PathBuf>::new());
    for (at, step) in steps.iter().enumerate() {
        match step {
            Step::Bytes(path, bytes) if path == file => live = Some((bytes.clone(), false)),
            Step::Bytes(path, bytes) => {
                files.insert(path.clone(), (bytes.clone(), false));
            }
            Step::Renamed(from, to) if to == file => {
                live = Some(files.remove(from).ok_or_else(|| format!("step {at}: named before its bytes were written out"))?);
                maybe.push(live.clone());
                handed = false;
            }
            Step::Renamed(from, _) | Step::Removed(from) if from == file => {
                live = None;
                maybe.push(None);
                handed = false;
            }
            Step::Renamed(from, to) => {
                if let Some(bytes) = files.remove(from) {
                    files.insert(to.clone(), bytes);
                }
            }
            Step::Removed(path) => {
                files.remove(path);
            }
            Step::Names(folder) => {
                handed |= Some(folder.as_path()) == file.parent();
                names.insert(folder.clone());
            }
            Step::Kept(folder) => {
                kept.insert(folder.clone());
            }
            // (Everything of one save's own is in folders on one disk.)
            Step::Settled(waited) => {
                if covers(waited, file.parent().unwrap()) {
                    files.values_mut().chain(&mut live).for_each(|(_, kept)| *kept = true);
                    if handed {
                        maybe = vec![live.clone()];
                    }
                }
                let (mut covered, left): (BTreeSet<_>, _) = std::mem::take(&mut names).into_iter().partition(|folder| covers(waited, folder));
                kept.append(&mut covered);
                names = left;
            }
        }
        for found in &maybe {
            match found {
                Some((_, false)) => return Err(format!("step {at}: a cut can leave the name on bytes that never reached the disk")),
                found => {
                    let found = found.as_ref().map(|(bytes, _)| bytes.as_slice());
                    if found != old && found != new {
                        return Err(format!("step {at}: a cut can leave neither what was there nor what was saved"));
                    }
                }
            }
        }
    }
    if maybe.iter().any(|found| found.as_ref().map(|(bytes, _)| bytes.as_slice()) != new) || live.is_some_and(|(_, kept)| !kept) {
        return Err("a cut once it has returned can lose it".into());
    }
    match file.ancestors().skip(1).find(|folder| !kept.contains(*folder)) {
        Some(folder) => Err(format!("a cut can lose what {} holds", folder.display())),
        None => Ok(()),
    }
}

/// Check the save, and that each folder it hands to the disk and its last wait are needed: with
/// any one of them left out, a cut can lose the save.
pub fn check_each_is_needed(steps: &[Step], file: &Path, old: Option<&[u8]>, new: Option<&[u8]>) {
    check(steps, file, old, new).unwrap();
    let last = steps.iter().rposition(Step::settles).expect("the disk is waited for");
    for (at, step) in steps.iter().enumerate() {
        if at == last || matches!(step, Step::Names(_)) {
            let mut without = steps.to_vec();
            without.remove(at);
            assert!(check(&without, file, old, new).is_err(), "nothing is lost without step {at}, {step:?}, of {steps:?}");
        }
    }
}
