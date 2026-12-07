//! One thing at a time changes the installed app: an install, an update, or a removal.

use std::{
    fs::{self, File, TryLockError},
    io,
    os::unix::fs::{MetadataExt as _, OpenOptionsExt as _},
    path::PathBuf,
    time::{Duration, Instant},
};

use crate::{APP_ID, App};

/// Held by what changes the app now. Its file goes when it's let go of; one left by a program that
/// was killed holds nothing.
#[derive(Debug)]
pub struct Lock {
    path: PathBuf,
    _file: File,
}

impl Drop for Lock {
    fn drop(&mut self) {
        // (While it's still held: whoever waits on this file sees it's gone and makes another.)
        let _ = fs::remove_file(&self.path);
    }
}

impl App {
    /// Beside the app's folder, which is made and removed under it.
    fn lock_file(&self) -> PathBuf {
        self.folder.with_file_name(format!("{APP_ID}.changing"))
    }

    /// Waits for nothing else to be changing this app, for at most `limit`; none where something
    /// still is.
    pub fn lock(&self, limit: Duration) -> io::Result<Option<Lock>> {
        let path = self.lock_file();
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let until = Instant::now() + limit;
        loop {
            let file = File::options().create(true).truncate(false).write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path)?;
            match file.try_lock() {
                Ok(()) => {
                    // (The one that held it may have removed this very file just before.)
                    let held = file.metadata()?;
                    if fs::symlink_metadata(&path).is_ok_and(|there| (there.dev(), there.ino()) == (held.dev(), held.ino())) {
                        return Ok(Some(Lock { path, _file: file }));
                    }
                }
                Err(TryLockError::WouldBlock) if Instant::now() >= until => return Ok(None),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(50)),
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_thing_at_a_time_changes_the_app_and_nothing_is_left_of_it() {
        let home = tempfile::tempdir().unwrap();
        let app = App::in_home(home.path());
        let held = app.lock(Duration::ZERO).unwrap().expect("nothing holds it");
        assert!(app.lock(Duration::from_millis(100)).unwrap().is_none());
        drop(held);
        drop(app.lock(Duration::from_secs(2)).unwrap().expect("it was let go"));
        assert_eq!(fs::read_dir(home.path().join(".local/share")).unwrap().count(), 0);
        // (One a killed program left behind holds nothing.)
        fs::write(app.lock_file(), "").unwrap();
        assert!(app.lock(Duration::ZERO).unwrap().is_some());
    }
}
