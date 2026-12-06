//! One Kuvo app for each Kuvo home on a computer (Windows and Linux; macOS keeps one itself). A
//! second launch hands what it was opened with (`kuvo-code://` links) to the first and ends, and
//! the first brings its window to the front: opening Kuvo again, or a link, never makes a second
//! app beside it.
//!
//! The first listens where only this account reaches: on Windows a named pipe named for the Kuvo
//! home (a pipe isn't a file: nothing is left behind), refusing other computers; on Linux a socket
//! in the app's own folder (`~/.kuvo-code/desktop/app.sock`, the account's alone), with a lock
//! beside it that says which launch is the first.
//!
//! What's handed over is one line: the links as a JSON list. The first answers `ok`.

use std::io::{self, BufRead as _, BufReader, Read, Write};
use std::path::Path;

/// The most a launch hands over: a few links.
const MOST: u64 = 64 * 1024;

/// How long the first waits for what a launch hands it, said at once: one that connects and says
/// nothing doesn't keep the next from it.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);

/// What a launch is, among the apps for its Kuvo home.
pub enum Claim {
    /// The first: what later launches hand it comes here, as they hand it. Closed or dropped (the
    /// app is quitting), the next launch is the first.
    First(async_channel::Receiver<Vec<String>>),
    /// Another app was there first: what this one was opened with went to it, and it's in front.
    Handed,
    /// Neither could be told (its folder can't be made, the first doesn't answer): this one runs.
    Alone(String),
}

/// Whether this launch is the first for the Kuvo home whose desktop folder is `folder`
/// (`~/.kuvo-code/desktop`), handing `links` to the first where it isn't.
pub fn claim(folder: &Path, links: &[String]) -> Claim {
    match system::claim(folder, links) {
        Ok(claim) => claim,
        Err(error) => Claim::Alone(error.to_string()),
    }
}

/// Where the first listens for the Kuvo home whose desktop folder is `folder`: a socket's path, or
/// a pipe's name.
pub fn address(folder: &Path) -> std::path::PathBuf {
    system::address(folder)
}

/// What a later launch hands the first: its links, as one line.
fn said(links: &[String]) -> Vec<u8> {
    let mut line = serde_json::to_vec(links).unwrap_or_else(|_| b"[]".to_vec());
    line.push(b'\n');
    line
}

/// Hands `links` over `connection` to the first, and reads its `ok`.
fn hand(mut connection: impl Read + Write, links: &[String]) -> io::Result<()> {
    connection.write_all(&said(links))?;
    connection.flush()?;
    let mut answer = String::new();
    BufReader::new(connection.take(16)).read_line(&mut answer)?;
    if answer.trim() == "ok" { Ok(()) } else { Err(io::Error::new(io::ErrorKind::InvalidData, "the Kuvo already open didn’t take it")) }
}

/// Reads what a later launch hands over `connection` and passes it on, answering `ok` once it's
/// taken. Whether to listen on: an app that's quitting takes none, and lets its place go, so that
/// launch becomes the app.
fn heard(mut connection: impl Read + Write, to: &async_channel::Sender<Vec<String>>) -> bool {
    let mut line = String::new();
    if BufReader::new((&mut connection).take(MOST)).read_line(&mut line).is_ok()
        && let Ok(links) = serde_json::from_str::<Vec<String>>(line.trim())
        && to.send_blocking(links).is_ok()
    {
        let _ = connection.write_all(b"ok\n");
        let _ = connection.flush();
    }
    !to.is_closed()
}

#[cfg(unix)]
mod system {
    use std::fs::{self, File};
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::{Duration, Instant};

    use super::*;

    /// How long a later launch waits for the first to listen (it may be opening at the same time).
    const WAITS: Duration = Duration::from_secs(10);

    pub(super) fn address(folder: &Path) -> std::path::PathBuf {
        folder.join("app.sock")
    }

    pub(super) fn claim(folder: &Path, links: &[String]) -> io::Result<Claim> {
        fs::create_dir_all(folder)?;
        let socket = address(folder);
        // (A socket's path holds 107 bytes at most on Linux.)
        if socket.as_os_str().len() > 107 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the app’s folder’s path is too long for its socket"));
        }
        let lock = File::options().create(true).truncate(false).write(true).mode(0o600).open(folder.join("app.lock"))?;
        let started = Instant::now();
        // SAFETY: a lock on a file this holds open; taken without waiting.
        while unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            // Another is the first: handed to it, once it listens. One that's quitting takes
            // nothing and lets go of the lock: then this is the first.
            match UnixStream::connect(&socket).and_then(|connection| {
                connection.set_read_timeout(Some(WAITS))?;
                hand(connection, links)
            }) {
                Ok(()) => return Ok(Claim::Handed),
                Err(error) if started.elapsed() > WAITS => return Err(error),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        // The first: its lock held as long as it listens (the system lets go of it when it ends).
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
        let (to, from) = async_channel::unbounded();
        std::thread::Builder::new().name("kuvo-one-app".into()).spawn(move || {
            let _held = lock;
            for connection in listener.incoming() {
                // (One that can't be taken, with no files left to open: waited on, never spun on.)
                let Ok(connection) = connection else {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                };
                let _ = connection.set_read_timeout(Some(PATIENCE));
                if !heard(connection, &to) {
                    break;
                }
            }
        })?;
        Ok(Claim::First(from))
    }
}

#[cfg(windows)]
mod system {
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _};
    use std::time::{Duration, Instant};

    use sha2::{Digest as _, Sha256};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{GetLengthSid, GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION};
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, PeekNamedPipe, WaitNamedPipeW};
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    use super::*;

    const WAITS: Duration = Duration::from_secs(10);

    /// The pipe for this Kuvo home: named for its folder, so a test's home has its own.
    pub(super) fn address(folder: &Path) -> std::path::PathBuf {
        let folder = folder.to_string_lossy().to_lowercase();
        let digest = Sha256::digest(folder.as_bytes());
        let hex: String = digest[..12].iter().map(|byte| format!("{byte:02x}")).collect();
        format!(r"\\.\pipe\run.kuvo.code-{hex}").into()
    }

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain(Some(0)).collect()
    }

    /// Makes the pipe, this account's alone to open; not where there's one by its name already.
    fn make(pipe: &[u16]) -> io::Result<HANDLE> {
        // SAFETY: this process's own pseudo-handle, never closed.
        let account = account_of(unsafe { GetCurrentProcess() }).ok_or_else(|| io::Error::other("this account can’t be told"))?;
        let only = wide(std::ffi::OsStr::new(&format!("D:P(A;;GA;;;{})", written(&account))));
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: text ending in a NUL; the descriptor comes back in `descriptor`, freed below.
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(only.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let security = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
        // SAFETY: the name ends in a NUL, and the security lives through the call; remote clients
        // are refused.
        let made = unsafe { CreateNamedPipeW(pipe.as_ptr(), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 4096, 4096, 0, &security) };
        // (Read before anything else is called, which could change it.)
        let error = io::Error::last_os_error();
        // SAFETY: the descriptor made above, freed once.
        unsafe { LocalFree(descriptor) };
        if made == INVALID_HANDLE_VALUE { Err(error) } else { Ok(made) }
    }

    /// An account's SID as it's written: `S-1-5-21-…`.
    fn written(sid: &[u8]) -> String {
        let authority = sid[2..8].iter().fold(0u64, |all, byte| all << 8 | u64::from(*byte));
        let parts = sid[8..].chunks_exact(4).map(|part| format!("-{}", u32::from_le_bytes([part[0], part[1], part[2], part[3]])));
        format!("S-{}-{authority}{}", sid[0], parts.collect::<String>())
    }

    /// A pipe read until a time, never for good: what's at its other end may say nothing.
    struct Until<'a> {
        pipe: &'a File,
        until: Instant,
    }

    impl Until<'_> {
        /// How many bytes wait to be read; an error once the other end let go.
        fn waiting(&self) -> io::Result<u32> {
            let mut bytes = 0u32;
            // SAFETY: a pipe this holds open, only asked how much waits in it.
            let asked = unsafe { PeekNamedPipe(self.pipe.as_raw_handle() as _, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut bytes, std::ptr::null_mut()) };
            if asked == 0 { Err(io::Error::last_os_error()) } else { Ok(bytes) }
        }

        /// Waits for the other end to have read what it was answered and let go.
        fn let_go(&self) {
            while self.waiting().is_ok() && Instant::now() < self.until {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Read for Until<'_> {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            while self.waiting()? == 0 {
                if Instant::now() >= self.until {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.pipe.read(into)
        }
    }

    impl Write for Until<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.pipe.write(bytes)
        }

        // (A pipe's flush waits for its other end to read: `let_go` does, until a time.)
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub(super) fn claim(folder: &Path, links: &[String]) -> io::Result<Claim> {
        let address = address(folder);
        let pipe = wide(address.as_os_str());
        let started = Instant::now();
        loop {
            match make(&pipe) {
                Ok(first) => {
                    let (to, from) = async_channel::unbounded();
                    // (A handle is a pointer: carried to its thread as a number.)
                    let handle = first as usize;
                    std::thread::Builder::new().name("kuvo-one-app".into()).spawn(move || listen(handle as _, &to))?;
                    return Ok(Claim::First(from));
                }
                Err(error) if [ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY].iter().any(|there| error.raw_os_error() == Some(*there as i32)) => {}
                Err(error) => return Err(error),
            }
            // Another is the first: handed to it, where it's this account's own (a pipe's name is
            // the whole computer's, and another account could have made one by this name).
            // (Whoever holds it may learn who this is, never act as them.)
            match File::options().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(&address) {
                Ok(connection) => {
                    let mut server = 0u32;
                    // SAFETY: a pipe handle this holds open, and room for the process ID.
                    if unsafe { GetNamedPipeServerProcessId(connection.as_raw_handle() as _, &mut server) } == 0 || !ours(server) {
                        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "another account holds this app’s pipe"));
                    }
                    // (The first may then come in front of this one, which is in front now.)
                    // SAFETY: a plain call with a process ID.
                    unsafe { AllowSetForegroundWindow(server) };
                    // (One that's quitting takes nothing and lets go of the pipe: then this is the first.)
                    match hand(Until { pipe: &connection, until: Instant::now() + WAITS }, links) {
                        Ok(()) => return Ok(Claim::Handed),
                        Err(error) if started.elapsed() > WAITS => return Err(error),
                        Err(_) => std::thread::sleep(Duration::from_millis(50)),
                    }
                }
                // (Busy with another launch's: waited for; gone meanwhile: this may be the first.)
                Err(error) if started.elapsed() < WAITS && error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    // SAFETY: the name ends in a NUL.
                    unsafe { WaitNamedPipeW(pipe.as_ptr(), 2_000) };
                }
                Err(error) if started.elapsed() < WAITS && error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => std::thread::sleep(Duration::from_millis(50)),
                Err(error) => return Err(error),
            }
        }
    }

    /// Whether process `id` runs as this one's account.
    fn ours(id: u32) -> bool {
        // SAFETY: a process opened only to read its account, and closed below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
        if process.is_null() {
            return false;
        }
        let theirs = account_of(process);
        // SAFETY: the process handle opened above.
        unsafe { CloseHandle(process) };
        // SAFETY: this process's own pseudo-handle, never closed.
        theirs.is_some() && theirs == account_of(unsafe { GetCurrentProcess() })
    }

    /// The account (its SID's bytes) a process runs as.
    fn account_of(process: HANDLE) -> Option<Vec<u8>> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: an open process handle; the token comes back in `token`.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let mut size = 0u32;
        // SAFETY: asked for the size first, then given room of that size (aligned for TOKEN_USER).
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut size) };
        let mut room = vec![0u64; (size as usize).div_ceil(8)];
        let read = unsafe { GetTokenInformation(token, TokenUser, room.as_mut_ptr().cast(), size, &mut size) } != 0;
        // SAFETY: the token opened above.
        unsafe { CloseHandle(token) };
        if !read {
            return None;
        }
        // SAFETY: GetTokenInformation wrote a TOKEN_USER at the start of `room`, whose SID points
        // into `room`, alive here.
        let sid = unsafe { (*(room.as_ptr() as *const TOKEN_USER)).User.Sid };
        // SAFETY: a valid SID, as read just now.
        let length = unsafe { GetLengthSid(sid) } as usize;
        Some(unsafe { std::slice::from_raw_parts(sid as *const u8, length) }.to_vec())
    }

    /// The first's pipe: each later launch in turn, read, answered and let go.
    fn listen(pipe: HANDLE, to: &async_channel::Sender<Vec<String>>) {
        // SAFETY: the pipe this made, the file's alone from here: closed once this listens no more.
        let file = unsafe { File::from_raw_handle(pipe as _) };
        let mut failed = 0u32;
        loop {
            // SAFETY: the pipe this made; no overlapped I/O.
            let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) } != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            // (A pipe that keeps failing is waited on longer each time, never spun on.)
            failed = if connected { 0 } else { failed.saturating_add(1) };
            if failed > 0 {
                std::thread::sleep(Duration::from_millis(50 * u64::from(failed.min(100))));
            }
            if connected {
                let mut connection = Until { pipe: &file, until: Instant::now() + PATIENCE };
                if !heard(&mut connection, to) {
                    return;
                }
                // (Let go only once its answer is read: what's unread goes with the connection.)
                connection.let_go();
            }
            // SAFETY: the same pipe.
            unsafe { DisconnectNamedPipe(pipe) };
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod system {
    use super::*;

    pub(super) fn address(folder: &Path) -> std::path::PathBuf {
        folder.to_owned()
    }

    pub(super) fn claim(_folder: &Path, _links: &[String]) -> io::Result<Claim> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no single app on this system"))
    }
}
