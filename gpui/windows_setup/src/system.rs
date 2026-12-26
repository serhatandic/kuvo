//! What the setup asks Windows about this PC.

use std::{ffi::OsString, io, os::windows::ffi::OsStringExt as _, path::Path, process::Command};

use kuvo_installed_app::App;
use windows::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::{
            SystemInformation::{GetLocalTime, GetSystemWindowsDirectoryW, OSVERSIONINFOW},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::HSTRING,
};

/// Keep later loads under the same rule as the program's imports.
pub fn use_system_libraries() {
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
    // SAFETY: a documented search flag, set once on entering the program.
    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_err() {
        std::process::exit(1);
    }
}

/// Windows 11's first build; everything before it is Windows 10 or older.
const WINDOWS_11: u32 = 22_000;

/// What this PC runs, where it isn't Windows 11 or newer: "Windows 10", as people call it.
pub fn older_windows() -> Option<String> {
    let mut version = OSVERSIONINFOW { dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
    // SAFETY: the structure says its size; this always answers, and with the real version.
    let _ = unsafe { RtlGetVersion(&mut version) };
    (version.dwBuildNumber < WINDOWS_11).then(|| match version.dwMajorVersion {
        10 => "Windows 10".to_owned(),
        _ => "an older Windows".to_owned(),
    })
}

/// How many bytes this account may still write on the disk `folder` is on.
pub fn free_bytes(folder: &Path) -> io::Result<u64> {
    let mut free = 0u64;
    // SAFETY: a path ending in a NUL, and room for the answer.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder.as_os_str()), Some(&mut free), None, None) }?;
    Ok(free)
}

/// Today, as Windows writes an install's date.
pub fn today() -> String {
    // SAFETY: a plain question.
    let now = unsafe { GetLocalTime() };
    format!("{:04}{:02}{:02}", now.wYear, now.wMonth, now.wDay)
}

/// Whether this runs as an administrator (someone chose "Run as administrator").
fn elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: this process's own token, opened to ask about it and closed below.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let (mut elevation, mut size) = (TOKEN_ELEVATION::default(), size_of::<TOKEN_ELEVATION>() as u32);
        let asked = GetTokenInformation(token, TokenElevation, Some((&raw mut elevation).cast()), size, &mut size);
        let _ = CloseHandle(token);
        asked.is_ok() && elevation.TokenIsElevated != 0
    }
}

/// Opens the installed app, as its Start menu entry does: never as an administrator, even where
/// the setup was run as one.
pub fn open(app: &App) -> io::Result<()> {
    let mut command = if elevated() {
        let mut folder = vec![0u16; 1024];
        // SAFETY: room of the length given.
        let length = unsafe { GetSystemWindowsDirectoryW(Some(&mut folder)) } as usize;
        let mut explorer = Command::new(Path::new(&OsString::from_wide(&folder[..length.min(folder.len())])).join("explorer.exe"));
        explorer.arg(app.launcher());
        explorer
    } else {
        Command::new(app.launcher())
    };
    command.current_dir(app.folder().parent().unwrap_or(app.folder())).spawn().map(drop)
}
