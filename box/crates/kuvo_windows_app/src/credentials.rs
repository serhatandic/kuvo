//! Credential Manager: what Kuvo keeps there for itself, forgotten by name.

use std::{io, slice};

use windows::{
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{CRED_ENUMERATE_FLAGS, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree},
    },
    core::{HRESULT, HSTRING},
};

/// Where the app keeps the key your other computers know it by, for the Kuvo home at `home`
/// (one for each home).
pub fn app_key(home: &str) -> String {
    format!("{}.desktop:{home}/link-identity", crate::APP_ID)
}

fn missing(error: &windows::core::Error) -> bool {
    error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0)
}

/// The name of every generic credential your account keeps.
fn names() -> io::Result<Vec<String>> {
    let (mut count, mut found) = (0u32, std::ptr::null_mut::<*mut CREDENTIALW>());
    // SAFETY: both come back written together, and are freed once, below.
    match unsafe { CredEnumerateW(None, Some(CRED_ENUMERATE_FLAGS(0)), &mut count, &mut found) } {
        Err(error) if missing(&error) => return Ok(Vec::new()),
        done => done?,
    }
    // SAFETY: `count` pointers to credentials, whose names end in a NUL, until they're freed.
    unsafe {
        let names = slice::from_raw_parts(found, count as usize)
            .iter()
            .map(|credential| &**credential)
            .filter(|credential| credential.Type == CRED_TYPE_GENERIC)
            .filter_map(|credential| credential.TargetName.to_string().ok())
            .collect();
        CredFree(found.cast());
        Ok(names)
    }
}

/// Forgets every credential whose name `ours` says is Kuvo's own; how many there were.
pub fn forget(ours: impl Fn(&str) -> bool) -> io::Result<usize> {
    let mut forgotten = 0;
    for name in names()?.iter().filter(|name| ours(name)) {
        // SAFETY: a name ending in a NUL.
        match unsafe { CredDeleteW(&HSTRING::from(name.as_str()), CRED_TYPE_GENERIC, None) } {
            Err(error) if missing(&error) => {}
            done => done?,
        }
        forgotten += 1;
    }
    Ok(forgotten)
}
