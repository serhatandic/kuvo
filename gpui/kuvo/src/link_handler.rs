//! Windows: `kuvo-code://` links opened by this app, registered for your account only, as an app
//! installed for one user registers its links (`HKEY_CURRENT_USER\Software\Classes\kuvo-code`).
//! An installed app registers itself as it opens, where nothing does or what did is gone (only
//! for the account's own home, never a test's); `kuvo --register-links` does it at once, and
//! `kuvo --unregister-links` takes it out (leaving another copy's), for the uninstaller. Linux's is the
//! `x-scheme-handler/kuvo-code` line of the desktop entry `install.sh` writes; macOS reads the
//! app's own.

use std::io;
use std::path::Path;

/// The registry key links are registered under, in your account's classes.
pub const KEY: &str = r"Software\Classes\kuvo-code";

/// The command a link runs: this app, given the link.
pub fn command(executable: &Path) -> String {
    format!("\"{}\" \"%1\"", executable.display())
}

/// Registers `executable` as what opens `kuvo-code://` links for your account.
pub fn register(executable: &Path) -> io::Result<()> {
    system::set(KEY, "", "URL:Kuvo")?;
    system::set(KEY, "URL Protocol", "")?;
    system::set(&format!(r"{KEY}\DefaultIcon"), "", &format!("\"{}\",0", executable.display()))?;
    system::set(&format!(r"{KEY}\shell\open\command"), "", &command(executable))
}

/// What opens `kuvo-code://` links for your account now: its command, none where none does.
pub fn registered() -> Option<String> {
    system::get(&format!(r"{KEY}\shell\open\command"), "")
}

/// Whether a registered `command` still names a program that's there (`"C:\…\kuvo.exe" "%1"`).
pub fn opens_a_program(command: &str) -> bool {
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next(),
        None => command.split_whitespace().next(),
    };
    program.is_some_and(|program| Path::new(program).is_file())
}

/// Takes the registration out where it's `executable`'s; another copy's stays. Whether it was.
pub fn unregister(executable: &Path) -> io::Result<bool> {
    if registered().is_none_or(|said| !said.eq_ignore_ascii_case(&command(executable))) {
        return Ok(false);
    }
    system::delete_tree(KEY)?;
    Ok(true)
}

#[cfg(windows)]
mod system {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt as _;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegSetValueExW};

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text).encode_wide().chain(Some(0)).collect()
    }

    fn checked(status: u32) -> io::Result<()> {
        if status == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(status as i32)) }
    }

    pub(super) fn set(key: &str, name: &str, value: &str) -> io::Result<()> {
        let mut opened: HKEY = std::ptr::null_mut();
        // SAFETY: the key's name ends in a NUL; the handle is written into `opened`.
        checked(unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, wide(key).as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE | KEY_READ, std::ptr::null(), &mut opened, std::ptr::null_mut()) })?;
        let data = wide(value);
        // SAFETY: an open key, a name ending in a NUL, and the value's bytes with their NUL.
        let set = unsafe { RegSetValueExW(opened, wide(name).as_ptr(), 0, REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) };
        // SAFETY: the key opened above, closed once.
        unsafe { RegCloseKey(opened) };
        checked(set)
    }

    pub(super) fn get(key: &str, name: &str) -> Option<String> {
        let mut bytes = 0u32;
        let (key, name) = (wide(key), wide(name));
        // SAFETY: names ending in a NUL; asked for the size first.
        if unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut bytes) } != ERROR_SUCCESS {
            return None;
        }
        let mut data = vec![0u16; (bytes as usize).div_ceil(2)];
        // SAFETY: room for `bytes`, as said just now.
        if unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), data.as_mut_ptr().cast(), &mut bytes) } != ERROR_SUCCESS {
            return None;
        }
        let end = data.iter().position(|unit| *unit == 0).unwrap_or(data.len());
        Some(String::from_utf16_lossy(&data[..end]))
    }

    pub(super) fn delete_tree(key: &str) -> io::Result<()> {
        // SAFETY: the key's name ends in a NUL.
        let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(key).as_ptr()) };
        if status == ERROR_FILE_NOT_FOUND { Ok(()) } else { checked(status) }
    }
}

#[cfg(not(windows))]
mod system {
    use std::io;

    fn none() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "only Windows registers links in its registry")
    }

    pub(super) fn set(_key: &str, _name: &str, _value: &str) -> io::Result<()> {
        Err(none())
    }

    pub(super) fn get(_key: &str, _name: &str) -> Option<String> {
        None
    }

    pub(super) fn delete_tree(_key: &str) -> io::Result<()> {
        Err(none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app moved or deleted leaves a registration naming a program that's gone: the next
    /// installed app to open registers itself in its place (#5081).
    #[test]
    fn a_registration_naming_a_program_thats_gone_is_seen_as_gone() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("Kuvo app").join("kuvo.exe");
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, b"MZ").unwrap();
        assert!(opens_a_program(&command(&program)));
        std::fs::remove_file(&program).unwrap();
        assert!(!opens_a_program(&command(&program)));
        assert!(!opens_a_program(""));
    }
}
