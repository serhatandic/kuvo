//! One thing at a time changes the installed app: a setup, or a removal. A file that's there only
//! while it's held, so it counts in every session the account has, and an administrator's.

use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::fs::OpenOptionsExt as _,
    path::PathBuf,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, GENERIC_WRITE},
    Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE},
};

use crate::App;

/// Held by what changes the app now; let go when it's dropped, or its program ends, and then the
/// file goes.
#[derive(Debug)]
pub struct Lock(#[expect(dead_code, reason = "held open")] File);

impl App {
    /// Beside the folder the app is installed under (`%LOCALAPPDATA%`), which is always there.
    fn lock_file(&self) -> PathBuf {
        let local = self.folder.parent().and_then(std::path::Path::parent).unwrap_or(&self.folder);
        local.join(format!("{}.changing", crate::APP_ID))
    }

    /// Waits for nothing else to be changing this app, for at most `limit`; none where something
    /// still is.
    pub fn lock(&self, limit: Duration) -> io::Result<Option<Lock>> {
        let until = Instant::now() + limit;
        loop {
            let opened = OpenOptions::new()
                .access_mode(GENERIC_WRITE.0 | DELETE.0)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
                .open(self.lock_file());
            // (Denied, not shared: the one that held it is just going.)
            let error = match opened {
                Ok(file) => return Ok(Some(Lock(file))),
                Err(error) => error,
            };
            let held = error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32);
            let going = error.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32);
            match (held || going, Instant::now() < until) {
                (true, true) => std::thread::sleep(Duration::from_millis(50)),
                (true, false) if held => return Ok(None),
                _ => return Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_thing_at_a_time_changes_the_app_and_nothing_is_left_of_it() {
        let folder = tempfile::tempdir().unwrap();
        let app = App::in_local_data(folder.path());
        let held = app.lock(Duration::ZERO).unwrap().expect("nothing holds it");
        assert!(app.lock(Duration::from_millis(100)).unwrap().is_none());
        drop(held);
        drop(app.lock(Duration::from_secs(2)).unwrap().expect("it was let go"));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }
}
