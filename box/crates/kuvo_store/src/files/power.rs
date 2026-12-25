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
}

pub fn note(step: impl FnOnce() -> Step) {
    STEPS.with_borrow_mut(|steps| {
        if let Some(steps) = steps {
            steps.push(step());
        }
    });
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
