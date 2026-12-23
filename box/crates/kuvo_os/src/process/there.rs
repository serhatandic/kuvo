//! The programs of this account that work in a folder: started in it, or with a file of it open.

use std::{io, path::Path};

/// The name of a program that works in `root` (its links resolved), besides this one. `None` for
/// none, as on Windows, where a folder in use can't be renamed. Linux can hide programs with
/// different credentials. An unexplained failure to inspect a program is an error: it may work there.
pub fn working_in(root: &Path) -> io::Result<Option<String>> {
    imp::working_in(root)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use crate::process::{ProcessIdentity, ProcessInfo, process_table};
    use std::{ffi::OsStr, mem::MaybeUninit, os::unix::ffi::OsStrExt, path::PathBuf};

    const PROC_PIDFDVNODEPATHINFO: i32 = 2;
    const PROX_FDTYPE_VNODE: u32 = 1;

    /// Darwin's `vnode_fdinfowithpath` (sys/proc_info.h), which libc leaves out.
    #[repr(C)]
    struct OpenFile {
        open_flags: u32,
        status: u32,
        offset: i64,
        kind: i32,
        guard_flags: u32,
        file: libc::vnode_info_path,
    }

    unsafe extern "C" {
        fn proc_pidfdinfo(pid: i32, fd: i32, flavor: i32, buffer: *mut libc::c_void, size: i32) -> i32;
    }

    fn path(info: &libc::vnode_info_path) -> PathBuf {
        // SAFETY: the kernel's own path buffer, read as the bytes it is and only up to its end.
        let bytes = unsafe { std::slice::from_raw_parts(info.vip_path.as_ptr().cast::<u8>(), size_of_val(&info.vip_path)) };
        let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
        PathBuf::from(OsStr::from_bytes(&bytes[..end]))
    }

    /// What `ask` says of a process, in bytes: none once it has ended, or where there's nothing to say.
    fn asked(ask: impl FnOnce() -> i32) -> io::Result<Option<i32>> {
        // SAFETY: this thread's own error number. (Nothing to say and a refusal are both 0: only
        // the second one sets it.)
        unsafe { *libc::__error() = 0 };
        match ask() {
            said @ 1.. => Ok(Some(said)),
            _ => match io::Error::last_os_error() {
                error if matches!(error.raw_os_error(), Some(0 | libc::ESRCH)) => Ok(None),
                error => Err(error),
            },
        }
    }

    fn started_in(pid: i32) -> io::Result<Option<PathBuf>> {
        let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::uninit();
        let size = size_of::<libc::proc_vnodepathinfo>() as i32;
        // SAFETY: a writable buffer of the length and type PROC_PIDVNODEPATHINFO fills.
        let read = asked(|| unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, info.as_mut_ptr().cast(), size) })?;
        match read {
            None => Ok(None),
            // SAFETY: filled whole when it returned its size.
            Some(read) if read == size => Ok(Some(path(unsafe { &info.assume_init_ref().pvi_cdir }))),
            Some(_) => Err(io::Error::other("macOS said only a part of where a program is.")),
        }
    }

    fn has_open(pid: i32, root: &Path) -> io::Result<bool> {
        // SAFETY: a null buffer asks only for the size needed.
        let needed = asked(|| unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) })?;
        let Some(needed) = needed else { return Ok(false) };
        let each = size_of::<libc::proc_fdinfo>();
        let mut files = Vec::<libc::proc_fdinfo>::with_capacity(needed as usize / each + 32);
        // SAFETY: the vector's spare room is writable for the length given.
        let read = asked(|| unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, files.as_mut_ptr().cast(), (files.capacity() * each) as i32) })?;
        let Some(read) = read else { return Ok(false) };
        // SAFETY: that many whole entries were filled.
        unsafe { files.set_len(read as usize / each) };
        for file in files.iter().filter(|file| file.proc_fdtype == PROX_FDTYPE_VNODE) {
            let mut info = MaybeUninit::<OpenFile>::uninit();
            let size = size_of::<OpenFile>() as i32;
            // SAFETY: a writable buffer of the length and type this flavor fills.
            let read = unsafe { proc_pidfdinfo(pid, file.proc_fd, PROC_PIDFDVNODEPATHINFO, info.as_mut_ptr().cast(), size) };
            if read == size {
                // SAFETY: filled whole when it returned its size.
                if path(unsafe { &info.assume_init_ref().file }).starts_with(root) {
                    return Ok(true);
                }
                continue;
            }
            let error = io::Error::last_os_error();
            // (Closed meanwhile, or deleted. Or one of the system's own that it names to nobody:
            // Kuvo can read all of a folder it looks at here, so it's none of that folder's.)
            if !matches!(error.raw_os_error(), Some(libc::ESRCH | libc::EBADF | libc::ENOENT | libc::EPERM)) {
                return Err(error);
            }
        }
        Ok(false)
    }

    pub(super) fn works_in(pid: i32, root: &Path) -> io::Result<bool> {
        Ok(started_in(pid)?.is_some_and(|at| at.starts_with(root)) || has_open(pid, root)?)
    }

    /// The programs of this account. This one is always among them: a list without it is one that
    /// macOS didn't give.
    pub(super) fn listed(table: io::Result<Vec<ProcessInfo>>) -> io::Result<Vec<ProcessInfo>> {
        let table = table?;
        if !table.iter().any(|process| process.pid == std::process::id()) {
            return Err(io::Error::other("macOS didn't say which programs run."));
        }
        Ok(table)
    }

    /// Whether a program that couldn't be looked at still is one of this account's. (One that ended
    /// meanwhile isn't, nor one that became root's as it started, as `ps` does.)
    pub(super) fn still_ours(identity: &ProcessIdentity) -> io::Result<bool> {
        Ok(listed(process_table())?.iter().any(|now| now.identity == *identity))
    }

    pub(super) fn working_in(root: &Path) -> io::Result<Option<String>> {
        let own = std::process::id();
        for process in listed(process_table())? {
            let pid = process.pid;
            if pid == own {
                continue;
            }
            let works = match works_in(pid as i32, root) {
                Err(error) if still_ours(&process.identity)? => return Err(error),
                Err(_) => false,
                Ok(works) => works,
            };
            if works {
                let mut name = [0u8; 256];
                // SAFETY: a writable buffer of the length given.
                let read = unsafe { libc::proc_name(pid as i32, name.as_mut_ptr().cast(), name.len() as u32) };
                return Ok(Some(String::from_utf8_lossy(&name[..read.max(0) as usize]).into_owned()));
            }
        }
        Ok(None)
    }
}

#[cfg(target_os = "linux")]
mod imp {
    pub(super) fn working_in(root: &super::Path) -> super::io::Result<Option<String>> {
        super::proc::working_in(super::Path::new("/proc"), root)
    }
}

/// Linux's own folder of what runs.
#[cfg(any(target_os = "linux", all(test, unix)))]
mod proc {
    use super::*;
    use std::{cell::OnceCell, fs, os::unix::fs::MetadataExt};

    /// Linux checks cwd and fd links with PTRACE_MODE_READ_FSCREDS. Even when fd belongs to us,
    /// the program's real, effective or saved IDs can differ from our filesystem IDs, or its
    /// permitted capabilities can exceed our effective ones. Only check after an actual refusal.
    fn different_credentials(processes: &Path, at: &Path) -> bool {
        fn field<'a>(status: &'a str, name: &str) -> Option<&'a str> {
            status.lines().find_map(|line| line.strip_prefix(name)).map(str::trim)
        }
        let (Ok(ours), Ok(theirs)) = (fs::read(processes.join("self/status")), fs::read(at.join("status"))) else {
            return false;
        };
        let (ours, theirs) = (String::from_utf8_lossy(&ours), String::from_utf8_lossy(&theirs));
        for name in ["Uid:", "Gid:"] {
            if let Some(id) = field(&ours, name).and_then(|ids| ids.split_whitespace().nth(3)?.parse::<u32>().ok())
                && let Some(ids) = field(&theirs, name)
                && ids.split_whitespace().take(3).any(|other| other.parse::<u32>().is_ok_and(|other| other != id))
            {
                return true;
            }
        }
        let bits = |value: &str| u64::from_str_radix(value, 16).ok();
        let effective = field(&ours, "CapEff:").and_then(bits);
        let permitted = field(&theirs, "CapPrm:").and_then(bits);
        matches!((effective, permitted), (Some(ours), Some(theirs)) if theirs & !ours != 0)
    }

    /// None once the process has ended, or the file was closed.
    fn unless_ended<T>(read: io::Result<T>) -> io::Result<Option<T>> {
        match read {
            Ok(read) => Ok(Some(read)),
            Err(error) if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(super) fn working_in(processes: &Path, root: &Path) -> io::Result<Option<String>> {
        let own = std::process::id();
        let account = rustix::process::geteuid().as_raw();
        for process in fs::read_dir(processes)? {
            let process = process?;
            let Some(pid) = process.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            let at = process.path();
            // (Another account's. Or one that hides itself from its own, as an SSH agent does: then
            // what it has open is root's, as it is for one that ended and wasn't waited for.)
            let Some(files) = unless_ended(fs::metadata(at.join("fd")))? else { continue };
            if pid == own || files.uid() != account {
                continue;
            }
            // A protected link says nothing about the other links. Still check every readable one.
            let protected = OnceCell::new();
            let inside = |link: &Path| match unless_ended(fs::read_link(link)) {
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied
                    && *protected.get_or_init(|| different_credentials(processes, &at)) => Ok(false),
                result => result.map(|found| found.is_some_and(|found| found.starts_with(root))),
            };
            let open = || -> io::Result<bool> {
                let files = match unless_ended(fs::read_dir(at.join("fd"))) {
                    Err(error) if error.kind() == io::ErrorKind::PermissionDenied && protected.get() == Some(&true) => return Ok(false),
                    result => result?,
                };
                for file in files.into_iter().flatten() {
                    if let Some(file) = unless_ended(file)? && inside(&file.path())? {
                        return Ok(true);
                    }
                }
                Ok(false)
            };
            let works = match inside(&at.join("cwd")).and_then(|inside| Ok(inside || open()?)) {
                Err(error) if unless_ended(fs::metadata(at.join("fd")))?.is_some_and(|files| files.uid() == account) => return Err(error),
                // (It ended, or became another account's as it started.)
                Err(_) => false,
                Ok(works) => works,
            };
            if works {
                let name = fs::read_to_string(at.join("comm")).unwrap_or_default();
                return Ok(Some(name.trim().to_owned()));
            }
        }
        Ok(None)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod imp {
    use super::*;

    pub(super) fn working_in(_: &Path) -> io::Result<Option<String>> {
        Ok(None)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn a_program_started_in_a_folder_or_with_its_file_open_works_there() {
        let folder = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(folder.path()).unwrap();
        std::fs::create_dir(root.join("web")).unwrap();
        std::fs::write(root.join("notes"), "one").unwrap();
        assert_eq!(working_in(&root).unwrap(), None);
        for (at, input) in [(root.join("web"), Stdio::null()), ("/".into(), std::fs::File::open(root.join("notes")).unwrap().into())] {
            let mut child = Command::new("/bin/sleep").arg("60").current_dir(&at).stdin(input).spawn().unwrap();
            let found = working_in(&root);
            child.kill().unwrap();
            child.wait().unwrap();
            assert_eq!(found.unwrap().as_deref(), Some("sleep"), "{}", at.display());
        }
        assert_eq!(working_in(&root).unwrap(), None);
    }

    /// Another account's program can't be looked at: that's never "it isn't there".
    #[cfg(target_os = "macos")]
    #[test]
    fn a_program_that_cant_be_looked_at_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        assert!(imp::works_in(1, folder.path()).is_err());
        let mut ended = Command::new("/usr/bin/true").spawn().unwrap();
        ended.wait().unwrap();
        assert!(!imp::works_in(ended.id() as i32, folder.path()).unwrap(), "one that ended is nowhere");
    }

    /// `top` is root's once it runs, whoever starts it: as one that's caught starting, it's no
    /// reason to say that this account's programs can't be looked at.
    #[cfg(target_os = "macos")]
    #[test]
    fn one_that_became_roots_as_it_started_is_none_of_this_accounts() {
        use std::io::Write;
        let folder = tempfile::tempdir().unwrap();
        // (It ends by itself once nobody reads what it says.)
        let mut top = Command::new("/bin/sh")
            .args(["-c", "read go && exec /usr/bin/top -l 0 -s 1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let identity = crate::process::ProcessIdentity::read(top.id()).unwrap().unwrap();
        assert!(!imp::works_in(top.id() as i32, folder.path()).unwrap());
        assert!(imp::still_ours(&identity).unwrap());
        top.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while imp::works_in(top.id() as i32, folder.path()).is_ok() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(imp::works_in(top.id() as i32, folder.path()).is_err());
        assert!(!imp::still_ours(&identity).unwrap());
        drop(top.stdout.take());
        top.wait().unwrap();
    }

    /// Where macOS lists no programs, it isn't known that none works there.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_list_without_this_program_is_an_error() {
        let table = crate::process::process_table().unwrap();
        assert!(imp::listed(Ok(table.clone())).is_ok());
        assert!(imp::listed(Ok(table.into_iter().filter(|process| process.pid != std::process::id()).collect())).is_err());
        assert!(imp::listed(Ok(Vec::new())).is_err());
    }

    // macOS lets a test deny readlink on a symlink itself, as Linux does on protected proc links.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_protected_program_does_not_hide_an_open_file_or_block_an_unused_folder() {
        use rustix::fs::{AtFlags, CWD, Mode, chmodat};
        use std::{fs, os::unix::fs::symlink};
        let (folder, processes) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let look = || proc::working_in(processes.path(), folder.path());
        let one = processes.path().join("4000001");
        fs::create_dir_all(one.join("fd")).unwrap();
        fs::create_dir(processes.path().join("self")).unwrap();
        let ids = "Uid:\t501 501 501 501\nGid:\t20 20 20 20\n";
        fs::write(processes.path().join("self/status"), format!("{ids}CapEff:\t0\n")).unwrap();
        fs::write(one.join("comm"), "helper\n").unwrap();
        for link in ["cwd", "fd/3"] {
            let path = one.join(link);
            symlink(processes.path(), &path).unwrap();
            chmodat(CWD, &path, Mode::empty(), AtFlags::SYMLINK_NOFOLLOW).unwrap();
            assert_eq!(fs::read_link(path).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
        for status in [
            format!("{ids}CapPrm:\t0000000800000000\nCapEff:\t0000000800000000\n"),
            format!("{ids}CapPrm:\t0000000000800000\nCapEff:\t0\n"),
            ids.replace("20 20 20 20", "20 20 42 20"),
        ] {
            fs::write(one.join("status"), status).unwrap();
            assert_eq!(look().unwrap(), None);
        }
        symlink(folder.path().join("notes"), one.join("fd/4")).unwrap();
        assert_eq!(look().unwrap().as_deref(), Some("helper"));
        fs::remove_file(one.join("fd/4")).unwrap();
        fs::write(one.join("status"), format!("{ids}CapPrm:\t0\n")).unwrap();
        assert_eq!(look().unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        fs::remove_file(one.join("status")).unwrap();
        assert_eq!(look().unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_process_whose_files_cant_be_listed_is_an_error_and_one_that_ended_isnt() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (folder, processes) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let look = || proc::working_in(processes.path(), folder.path());
        let one = processes.path().join("4000001");
        std::fs::create_dir_all(processes.path().join("4000000")).unwrap();
        std::fs::create_dir_all(one.join("fd")).unwrap();
        symlink("/", one.join("cwd")).unwrap();
        std::fs::write(one.join("comm"), "editor\n").unwrap();
        assert_eq!(look().unwrap(), None);
        symlink(folder.path().join("notes"), one.join("fd/3")).unwrap();
        assert_eq!(look().unwrap().as_deref(), Some("editor"));
        std::fs::set_permissions(one.join("fd"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let said = look();
        std::fs::set_permissions(one.join("fd"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(said.is_err());
    }
}
