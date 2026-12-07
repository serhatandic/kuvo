//! Your account's own part of the registry (`HKEY_CURRENT_USER`), and only what Kuvo needs of it.

pub use system::{delete_tree, get, get_number, set, set_number};

#[cfg(windows)]
mod system {
    use std::io;

    use windows::{
        Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
            System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegSetValueExW},
        },
        core::HSTRING,
    };

    fn checked(status: WIN32_ERROR) -> io::Result<()> {
        if status == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(status.0 as i32)) }
    }

    fn gone(status: WIN32_ERROR) -> io::Result<()> {
        if status == ERROR_FILE_NOT_FOUND { Ok(()) } else { checked(status) }
    }

    fn write(key: &str, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> io::Result<()> {
        let mut opened = HKEY::default();
        // SAFETY: the strings end in a NUL and live through the call; the handle comes back in `opened`.
        checked(unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut opened, None) })?;
        // SAFETY: an open key, a name ending in a NUL, and the value's own bytes.
        let set = unsafe { RegSetValueExW(opened, &HSTRING::from(name), None, kind, Some(data)) };
        // SAFETY: the key opened above, closed once.
        let _ = unsafe { RegCloseKey(opened) };
        checked(set)
    }

    pub fn set(key: &str, name: &str, value: &str) -> io::Result<()> {
        let data: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        write(key, name, REG_SZ, &data)
    }

    pub fn set_number(key: &str, name: &str, value: u32) -> io::Result<()> {
        write(key, name, REG_DWORD, &value.to_le_bytes())
    }

    pub fn get(key: &str, name: &str) -> Option<String> {
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let mut bytes = 0u32;
        // SAFETY: names ending in a NUL; asked for the size first.
        checked(unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_SZ, None, None, Some(&mut bytes)) }).ok()?;
        let mut data = vec![0u16; (bytes as usize).div_ceil(2)];
        // SAFETY: room for `bytes`, as said just now.
        checked(unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_SZ, None, Some(data.as_mut_ptr().cast()), Some(&mut bytes)) }).ok()?;
        let end = data.iter().position(|unit| *unit == 0).unwrap_or(data.len());
        Some(String::from_utf16_lossy(&data[..end]))
    }

    pub fn get_number(key: &str, name: &str) -> Option<u32> {
        let (mut number, mut bytes) = (0u32, size_of::<u32>() as u32);
        // SAFETY: names ending in a NUL, and room for the four bytes asked for.
        checked(unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_DWORD, None, Some((&raw mut number).cast()), Some(&mut bytes)) }).ok()?;
        Some(number)
    }

    /// Deletes a key and all under it; one that isn't there is fine.
    pub fn delete_tree(key: &str) -> io::Result<()> {
        // SAFETY: the key's name ends in a NUL.
        gone(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) })
    }
}

#[cfg(not(windows))]
mod system {
    use std::io;

    fn none() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "only Windows has a registry")
    }

    pub fn set(_key: &str, _name: &str, _value: &str) -> io::Result<()> {
        Err(none())
    }

    pub fn set_number(_key: &str, _name: &str, _value: u32) -> io::Result<()> {
        Err(none())
    }

    pub fn get(_key: &str, _name: &str) -> Option<String> {
        None
    }

    pub fn get_number(_key: &str, _name: &str) -> Option<u32> {
        None
    }

    pub fn delete_tree(_key: &str) -> io::Result<()> {
        Err(none())
    }
}
