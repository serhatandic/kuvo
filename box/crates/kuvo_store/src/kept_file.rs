//! A private file that one owner saves whole, written only when what it says has changed.
use crate::files::{self, FileStamp};
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct KeptFile {
    path: PathBuf,
    /// What it says and which file that is: one replaced or removed since is written again.
    last: Mutex<Option<([u8; 32], FileStamp)>>,
}

impl KeptFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path, last: Mutex::default() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// Saves `bytes`, or does nothing when the file says them already. Whether it was written.
    pub fn save(&self, bytes: &[u8]) -> io::Result<bool> {
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let there = files::file_stamp(&self.path)?;
        let same = match (&*last, &there) {
            (Some((said, stamp)), Some(there)) if stamp == there => *said == digest,
            // Not known since the start, or somebody else's: compared with what's there.
            (_, Some(there)) => there.size == bytes.len() as u64 && files::read(&self.path)?.as_deref() == Some(bytes),
            (_, None) => false,
        };
        let stamp = if same {
            there
        } else {
            *last = None;
            files::write_secret(&self.path, bytes)?;
            files::file_stamp(&self.path)?
        };
        *last = stamp.map(|stamp| (digest, stamp));
        Ok(!same)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_file_is_written_only_when_it_says_something_else() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("one/kept.json");
        let kept = KeptFile::new(path.clone());
        assert!(kept.save(b"one").unwrap());
        assert!(!kept.save(b"one").unwrap());
        assert!(kept.save(b"two").unwrap());
        // After a restart it's compared with what's there.
        let again = KeptFile::new(path.clone());
        assert!(!again.save(b"two").unwrap());
        // What another wrote, or removed, is put right.
        std::fs::write(&path, b"six").unwrap();
        // (Later than the last save, also where the disk's clock moves only every few milliseconds.)
        let saved = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(saved + std::time::Duration::from_secs(1)).unwrap();
        assert!(again.save(b"two").unwrap());
        std::fs::remove_file(&path).unwrap();
        assert!(again.save(b"two").unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
    }
}
