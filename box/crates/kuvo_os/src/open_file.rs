//! Which files to reveal in their folder when the desktop opens a shared document.
//! The desktop also asks macOS for its installed type and checks the file's mode and header.
use std::path::Path;

pub fn runnable(path: &Path, resolved: &Path) -> bool {
    if runnable_extension(path) || runnable_extension(resolved) {
        return true;
    }
    #[cfg(windows)]
    {
        dangerous_association(path) || (path != resolved && dangerous_association(resolved))
    }
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
fn dangerous_association(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let Some(ext) = path.extension() else {
        return false;
    };
    let name: Vec<u16> = std::iter::once(u16::from(b'.'))
        .chain(ext.encode_wide())
        .chain([0])
        .collect();
    // SAFETY: name is a NUL-terminated extension and stays alive for the call.
    unsafe { windows_sys::Win32::UI::Shell::AssocIsDangerous(name.as_ptr()) != 0 }
}

#[cfg(target_os = "linux")]
pub fn linux_runnable_type(path: &Path) -> bool {
    use std::io::Read;
    use std::process::{Command, Stdio};

    // Desktop MIME helpers may start other programs. Bound the whole query and
    // keep only a single short type. The file's mode, name and header stand alone.
    let Ok(mut query) = Command::new("timeout")
        .args(["-s", "KILL", "2", "xdg-mime", "query", "filetype"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let mut mime = String::new();
    let read = query
        .stdout
        .take()
        .unwrap()
        .take(256)
        .read_to_string(&mut mime);
    if !query.wait().is_ok_and(|status| status.success()) || read.is_err() {
        return false;
    }
    runnable_mime(&mime)
}

#[cfg(target_os = "linux")]
fn runnable_mime(mime: &str) -> bool {
    matches!(
        mime.trim(),
        "application/x-executable"
            | "application/x-pie-executable"
            | "application/x-sharedlib"
            | "application/x-ms-dos-executable"
            | "application/x-msdownload"
            | "application/x-desktop"
            | "application/x-shellscript"
            | "application/x-sh"
            | "application/x-bat"
            | "application/x-python-bytecode"
            | "application/java-archive"
            | "application/x-java-archive"
            | "application/x-appimage"
            | "application/vnd.microsoft.portable-executable"
            | "text/x-shellscript"
            | "text/x-python"
            | "text/x-ruby"
            | "text/x-perl"
    )
}

fn runnable_extension(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        extension.as_deref(),
        Some(
            "app"
                | "bundle"
                | "dmg"
                | "iso"
                | "pkg"
                | "mpkg"
                | "exe"
                | "msi"
                | "com"
                | "scr"
                | "appimage"
                | "command"
                | "tool"
                | "sh"
                | "bash"
                | "zsh"
                | "fish"
                | "csh"
                | "ksh"
                | "py"
                | "pyw"
                | "pyz"
                | "pyzw"
                | "pyc"
                | "rbw"
                | "ahk"
                | "rb"
                | "pl"
                | "php"
                | "lua"
                | "js"
                | "mjs"
                | "cjs"
                | "scpt"
                | "scptd"
                | "applescript"
                | "bat"
                | "cmd"
                | "ps1"
                | "vbs"
                | "vbe"
                | "wsf"
                | "jar"
                | "jnlp"
                // Windows' own that run something, or install or change it.
                | "hta"
                | "cpl"
                | "msc"
                | "msp"
                | "mst"
                | "reg"
                | "pif"
                | "psm1"
                | "psd1"
                | "jse"
                | "ws"
                | "wsh"
                | "inf"
                | "scf"
                | "chm"
                | "appx"
                | "appxbundle"
                | "msix"
                | "msixbundle"
                | "appref-ms"
                | "application"
                | "gadget"
                | "settingcontent-ms"
                | "library-ms"
                | "search-ms"
                | "diagcab"
                | "xbap"
                | "sct"
                | "wsc"
                | "vhd"
                | "vhdx"
                | "img"
                | "website"
                | "theme"
                | "themepack"
                | "rdp"
                | "xll"
                | "appinstaller"
                | "ps1xml"
                | "psc1"
                | "msh"
                | "msh1"
                | "msh2"
                | "mshxml"
                | "ins"
                | "isp"
                | "shb"
                | "shs"
                | "job"
                | "ade"
                | "adp"
                | "mde"
                // Terminal, Automator, Shortcuts and CoreTypes declarations include runnable
                // types that don't inherit from UTTypeExecutable or UTTypeScript.
                | "term"
                | "terminal"
                | "mobileconfig"
                | "configprofile"
                | "workflow"
                | "wflow"
                | "shortcut"
                | "action"
                | "caction"
                | "definition"
                | "dist"
                | "distz"
                | "webloc"
                | "inetloc"
                | "fileloc"
                | "vncloc"
                | "mailloc"
                | "afploc"
                | "ftploc"
                | "newsloc"
                | "url"
                | "lnk"
                | "desktop"
        )
    )
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn the_desktop_type_can_identify_a_program_without_a_known_extension() {
    assert!(runnable_mime("application/x-pie-executable\n"));
    assert!(runnable_mime("text/x-python"));
    assert!(!runnable_mime("image/vnd.adobe.photoshop"));
    assert!(!runnable_mime("application/octet-stream"));
}
