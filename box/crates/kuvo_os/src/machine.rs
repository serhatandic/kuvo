//! The number this machine goes by in its own system: a Mac's hardware UUID, Linux's machine ID,
//! Windows' `MachineGuid`. The last two are made as the system is installed, so a copied disk has them too.

/// None where the system doesn't say one. It names the machine wherever it's seen: only ever keep or
/// send it hashed.
pub fn number() -> Option<String> {
    read().filter(|number| number.len() >= 16 && number.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

#[cfg(target_os = "macos")]
fn read() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let (_, value) = text.lines().find_map(|line| line.split_once("\"IOPlatformUUID\""))?;
    Some(value.split_once('=')?.1.trim().trim_matches('"').to_owned())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn read() -> Option<String> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"].into_iter().find_map(|path| {
        let id = std::fs::read_to_string(path).ok()?.trim().to_ascii_lowercase();
        (id.len() >= 16 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
    })
}

#[cfg(windows)]
fn read() -> Option<String> {
    use windows_sys::{
        Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW},
        w,
    };
    let mut text = [0_u16; 128];
    let mut bytes = u32::try_from(size_of_val(&text)).ok()?;
    // SAFETY: Both names are constant and end in NUL, and `bytes` says how much `text` holds.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Cryptography"),
            w!("MachineGuid"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            text.as_mut_ptr().cast(),
            &raw mut bytes,
        )
    };
    let end = text.iter().position(|unit| *unit == 0)?;
    (status == 0).then(|| String::from_utf16_lossy(&text[..end]).to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_number_stays_the_same() {
        let number = super::number();
        assert_eq!(number, super::number());
        // (A container can have none; a Mac and Windows always do.)
        assert!(number.is_some() || cfg!(target_os = "linux"));
    }
}
