//! The app as it runs: which programs of its folder are open, and closing them as a person would.

use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM},
        System::{
            Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
            Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess},
        },
        UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE},
    },
    core::{BOOL, PWSTR},
};

use crate::App;

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle this opened, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn program_of(id: u32) -> Option<PathBuf> {
    // SAFETY: a process opened only to ask where its program is.
    let process = Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id) }.ok()?);
    let mut path = vec![0u16; 32_768];
    let mut length = path.len() as u32;
    // SAFETY: an open process, and room of the length given.
    unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut length) }.ok()?;
    Some(String::from_utf16_lossy(&path[..length as usize]).into())
}

/// Whether `path` is inside `folder`, as Windows compares them (letters' case aside).
pub fn inside(path: &Path, folder: &Path) -> bool {
    let mut path = path.components();
    let same = |a: &std::ffi::OsStr, b: &std::ffi::OsStr| a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase();
    folder.components().all(|part| path.next().is_some_and(|own| same(own.as_os_str(), part.as_os_str()))) && path.next().is_some()
}

fn named(program: &Path, name: &str) -> bool {
    program.file_name().is_some_and(|own| own.eq_ignore_ascii_case(name))
}

/// `folder`, and where it really is: Windows says a running program's path with every junction
/// followed (a profile moved to another disk).
fn spellings(folder: &Path) -> Vec<PathBuf> {
    let real = folder.canonicalize().ok().map(|real| {
        let text = real.to_string_lossy().into_owned();
        PathBuf::from(text.strip_prefix(r"\\?\UNC\").map(|share| format!(r"\\{share}")).or_else(|| text.strip_prefix(r"\\?\").map(str::to_owned)).unwrap_or(text))
    });
    [Some(folder.to_owned()), real].into_iter().flatten().collect()
}

/// A window `id` shows, where it shows one.
pub fn window_of(id: u32) -> Option<HWND> {
    windows_of(&[id]).first().copied()
}

fn windows_of(ids: &[u32]) -> Vec<HWND> {
    struct Search<'a> {
        ids: &'a [u32],
        found: Vec<HWND>,
    }
    unsafe extern "system" fn each(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: the search given to `EnumWindows` below, alive until it returns.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let mut id = 0u32;
        // SAFETY: a window the system just named; plain questions about it.
        if unsafe { GetWindowThreadProcessId(window, Some(&mut id)) } != 0 && search.ids.contains(&id) && unsafe { IsWindowVisible(window) }.as_bool() {
            search.found.push(window);
        }
        true.into()
    }
    let mut search = Search { ids, found: Vec::new() };
    // SAFETY: `search` outlives the call, which hands it only to `each`.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut search as isize)) };
    search.found
}

/// The processes running a program in `folder` (a plain path), but for this one.
pub fn running_in(folder: &Path) -> io::Result<Vec<u32>> {
    // SAFETY: a snapshot of the computer's processes, closed by `Handle`.
    let snapshot = Handle(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }?);
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut found = Vec::new();
    let folders = spellings(folder);
    // SAFETY: the snapshot is open, and the entry says its size.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) };
    while more.is_ok() {
        let id = entry.th32ProcessID;
        if id != std::process::id() && program_of(id).is_some_and(|program| folders.iter().any(|folder| inside(&program, folder))) {
            found.push(id);
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
    Ok(found)
}

/// Ends what runs a program in `folder`: only once Kuvo is being taken away, and it didn't end.
pub fn end_in(folder: &Path) -> io::Result<()> {
    for id in running_in(folder)? {
        end_one(folder, id);
    }
    Ok(())
}

/// Ends process `id`, where it runs a program in `folder`.
pub fn end_one(folder: &Path, id: u32) {
    // SAFETY: a process opened to end it, where it may be.
    if let Ok(process) = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, id) } {
        let process = Handle(process);
        // (Asked again now that it's open: its number can't go to another program meanwhile.)
        if program_of(id).is_some_and(|program| spellings(folder).iter().any(|folder| inside(&program, folder))) {
            // SAFETY: as above.
            let _ = unsafe { TerminateProcess(process.0, 1) };
        }
    }
}

impl App {
    /// The processes running a program of this app, but for this one.
    pub fn running(&self) -> io::Result<Vec<u32>> {
        running_in(&self.folder)
    }

    /// The app's own programs that are open, with their paths: a version's, and never its launcher.
    pub(crate) fn open_programs(&self) -> Vec<(u32, PathBuf)> {
        let running = self.running().unwrap_or_default().into_iter().filter_map(|id| Some((id, program_of(id)?)));
        running.filter(|(_, program)| self.version_of(program).is_some() && named(program, crate::PROGRAM)).collect()
    }

    /// Whether its launcher runs.
    pub(crate) fn launcher_runs(&self) -> bool {
        self.running().unwrap_or_default().into_iter().filter_map(program_of).any(|program| self.version_of(&program).is_none() && named(&program, crate::LAUNCHER))
    }

    /// The versions that are open, by their folders' names.
    pub(crate) fn open_versions(&self) -> Vec<std::ffi::OsString> {
        let own = std::env::current_exe().ok();
        self.running()
            .unwrap_or_default()
            .into_iter()
            .filter_map(program_of)
            .chain(own)
            .filter_map(|program| Some(program.parent()?.file_name()?.to_owned()))
            .collect()
    }

    /// Waits until no version of this app runs; whether that came within `limit`.
    pub fn wait_closed(&self, limit: Duration) -> io::Result<bool> {
        let until = Instant::now() + limit;
        while !self.running()?.is_empty() {
            if Instant::now() >= until {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(true)
    }

    /// Asks the app's windows to close, as their close button does.
    fn ask_to_close(windows: &[HWND]) {
        for window in windows {
            // SAFETY: a window's own close message; one that has gone is fine.
            let _ = unsafe { PostMessageW(Some(*window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }

    /// Whether the app itself is open (not only its launcher).
    pub fn is_open(&self) -> io::Result<bool> {
        running_in(&self.versions()).map(|running| !running.is_empty())
    }

    /// Closes the app, and waits until nothing of it runs; whether that came within `limit`. Each
    /// window is asked once, one that comes meanwhile too.
    pub fn close(&self, limit: Duration) -> io::Result<bool> {
        let until = Instant::now() + limit;
        let mut asked = Vec::new();
        loop {
            let running = self.running()?;
            if running.is_empty() {
                return Ok(true);
            }
            let new: Vec<HWND> = windows_of(&running).into_iter().filter(|window| !asked.contains(window)).collect();
            Self::ask_to_close(&new);
            asked.extend(new);
            if Instant::now() >= until {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Closes the app's other windows from one of its own, and waits for them; whether they went
    /// within `limit`. (The launcher that waits for this one has no window, and isn't waited for.)
    pub fn close_windows(&self, limit: Duration) -> io::Result<bool> {
        let until = Instant::now() + limit;
        let open: Vec<u32> = self.running()?.into_iter().filter(|id| window_of(*id).is_some()).collect();
        Self::ask_to_close(&windows_of(&open));
        while self.running()?.iter().any(|id| open.contains(id)) {
            if Instant::now() >= until {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(true)
    }

    /// Ends what of the app still runs: only once Kuvo is being taken away, and it wouldn't close.
    pub(crate) fn end(&self) -> io::Result<()> {
        end_in(&self.folder)?;
        self.wait_closed(Duration::from_secs(10)).map(drop)
    }
}
