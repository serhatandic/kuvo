//! What stands for a file or a folder in an entry's digest: once it's another, a yes no longer counts.

use std::{
    collections::HashSet,
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use sha2::{Digest, Sha256};

use kuvo_store::folders::real;

/// Above this a script counts by its size and times instead of what's in it.
const LARGEST_SCRIPT: u64 = 32 << 20;
/// How many files and folders one may have below it. Where there are more, nothing stands for it.
const MOST_BELOW: usize = 500_000;

/// A file the project names. A link out of it (`roots`) stands for where it leads.
pub(super) fn named(path: &Path, roots: &[&Path]) -> Vec<u8> {
    let real = real(path);
    if roots.iter().any(|root| real.starts_with(root)) { file(&real) } else { format!("link {}", real.display()).into_bytes() }
}

/// What a file has in it, wherever it is.
fn file(path: &Path) -> Vec<u8> {
    let Ok(meta) = fs::metadata(path) else { return b"gone".to_vec() };
    if !meta.is_file() || meta.len() > LARGEST_SCRIPT {
        return stamp(&meta);
    }
    fs::read(path).map_or_else(|_| stamp(&meta), |bytes| Sha256::digest(bytes).to_vec())
}

/// A file or folder that can't be read as it should be. None where nothing can stand for it.
pub(super) fn any(path: &Path, roots: &[&Path]) -> Option<Vec<u8>> {
    if path.is_dir() { below(path, roots) } else { Some(file(path)) }
}

/// The names, sizes and times of all that's in `folder` and the folders in it, for one with too much
/// to read at each start. Git's own folder is left out: it changes with every command. None where
/// it's too much for this too.
pub(super) fn below(folder: &Path, roots: &[&Path]) -> Option<Vec<u8>> {
    at_most(folder, roots, MOST_BELOW)
}

fn at_most(folder: &Path, roots: &[&Path], most: usize) -> Option<Vec<u8>> {
    let mut hash = Sha256::new();
    let mut part = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    let start = real(folder);
    // (By where they are: a link can lead back up, and the same folder counts once.)
    let mut seen = HashSet::from([start.clone()]);
    let mut next = vec![(PathBuf::new(), start)];
    let mut count = 0;
    while let Some((name, folder)) = next.pop() {
        part(b"folder");
        part(name.as_os_str().as_encoded_bytes());
        let entries = match fs::read_dir(&folder).and_then(Iterator::collect::<io::Result<Vec<_>>>) {
            Ok(entries) => entries,
            Err(error) => {
                part(error.kind().to_string().as_bytes());
                continue;
            }
        };
        count += entries.len();
        if count > most {
            return None;
        }
        let mut entries: Vec<_> = entries.into_iter().map(|entry| (entry.file_name(), entry)).filter(|(name, _)| name != ".git").collect();
        entries.sort_by(|one, other| one.0.cmp(&other.0));
        for (file, entry) in entries {
            let (within, mut path) = (name.join(&file), folder.join(&file));
            part(within.as_os_str().as_encoded_bytes());
            let Ok(mut meta) = entry.metadata() else {
                part(b"gone");
                continue;
            };
            if meta.is_symlink() {
                path = real(&path);
                part(path.as_os_str().as_encoded_bytes());
                let inside = roots.iter().any(|root| path.starts_with(root));
                let Some(there) = fs::metadata(&path).ok().filter(|_| inside) else { continue };
                meta = there;
            }
            if !meta.is_dir() {
                part(&stamp(&meta));
            } else if seen.insert(path.clone()) {
                next.push((within, path));
            }
        }
    }
    Some(hash.finalize().to_vec())
}

/// A file's size and times. (Also when it was last changed in any way, where the system says: a program
/// that unpacks a file may give it any other time.)
fn stamp(meta: &Metadata) -> Vec<u8> {
    let at = meta.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).map(|at| at.as_nanos());
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        (meta.ctime(), meta.ctime_nsec())
    };
    #[cfg(not(unix))]
    let changed = meta.created().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).map(|at| at.as_nanos());
    format!("{} {at:?} {changed:?}", meta.len()).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_with_more_than_can_be_told_has_nothing_that_stands_for_it() {
        let root = tempfile::tempdir().unwrap();
        for at in 0..3 {
            fs::write(root.path().join(at.to_string()), "").unwrap();
        }
        assert!(at_most(root.path(), &[], 3).is_some());
        assert_eq!(at_most(root.path(), &[], 2), None);
    }

    /// `KUVO_FOLDER=… cargo test -p kuvo_agents how_long -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn how_long_a_folder_takes() {
        let folder = PathBuf::from(std::env::var_os("KUVO_FOLDER").expect("KUVO_FOLDER"));
        for _ in 0..5 {
            let from = std::time::Instant::now();
            assert!(below(&folder, &[&folder]).is_some());
            println!("{:?}", from.elapsed());
        }
    }
}
