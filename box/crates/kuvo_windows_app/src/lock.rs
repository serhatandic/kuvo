//! One thing at a time changes the installed app: a setup, or a removal.

use std::{
    io,
    marker::PhantomData,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0},
        System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
    core::HSTRING,
};

use crate::App;

/// Held by what changes the app now; let go when it's dropped, or its program ends. (Its thread's
/// own, as Windows' is.)
#[derive(Debug)]
pub struct Lock(HANDLE, PhantomData<*const ()>);

impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: taken by this thread, let go and closed once.
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

impl App {
    /// Waits for nothing else to be changing this app, for at most `limit`; none where something
    /// still is.
    pub fn lock(&self, limit: Duration) -> io::Result<Option<Lock>> {
        // (Named for its folder, so a test's app never waits for the account's own. FNV-1a.)
        let folder = self.folder.to_string_lossy().to_lowercase();
        let name = folder.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
        // SAFETY: a name ending in a NUL; the handle is closed by `Lock`, or just below.
        let mutex = unsafe { CreateMutexW(None, false, &HSTRING::from(format!(r"Local\{}.changing-{name:016x}", crate::APP_ID))) }?;
        let until = Instant::now() + limit;
        loop {
            // SAFETY: an open mutex, waited for a moment at a time.
            match unsafe { WaitForSingleObject(mutex, 50) } {
                // (Abandoned: what held it ended without saying so. It's this one's now.)
                WAIT_OBJECT_0 | WAIT_ABANDONED => return Ok(Some(Lock(mutex, PhantomData))),
                _ if Instant::now() < until => {}
                _ => {
                    // SAFETY: opened above, never taken.
                    let _ = unsafe { CloseHandle(mutex) };
                    return Ok(None);
                }
            }
        }
    }
}
