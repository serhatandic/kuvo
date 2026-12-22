//! The programs of this account that work in a folder: started in it, or with a file of it open.

use std::{io, path::Path};

/// The name of a program that works in `root` (its links resolved), besides this one. `None` for
/// none, as on Windows, where a folder in use can't be renamed.
pub fn working_in(root: &Path) -> io::Result<Option<String>> {
    imp::working_in(root)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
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

    fn started_in(pid: i32) -> Option<PathBuf> {
        let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::uninit();
        let size = size_of::<libc::proc_vnodepathinfo>() as i32;
        // SAFETY: a writable buffer of the length and type PROC_PIDVNODEPATHINFO fills.
        let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, info.as_mut_ptr().cast(), size) };
        // SAFETY: filled whole when it returned its size.
        (read == size).then(|| path(unsafe { &info.assume_init_ref().pvi_cdir }))
    }

    fn has_open(pid: i32, root: &Path) -> bool {
        // SAFETY: a null buffer asks only for the size needed.
        let needed = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return false;
        }
        let each = size_of::<libc::proc_fdinfo>();
        let mut files = Vec::<libc::proc_fdinfo>::with_capacity(needed as usize / each + 32);
        // SAFETY: the vector's spare room is writable for the length given.
        let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, files.as_mut_ptr().cast(), (files.capacity() * each) as i32) };
        if read <= 0 {
            return false;
        }
        // SAFETY: that many whole entries were filled.
        unsafe { files.set_len(read as usize / each) };
        files.iter().filter(|file| file.proc_fdtype == PROX_FDTYPE_VNODE).any(|file| {
            let mut info = MaybeUninit::<OpenFile>::uninit();
            let size = size_of::<OpenFile>() as i32;
            // SAFETY: a writable buffer of the length and type this flavor fills.
            let read = unsafe { proc_pidfdinfo(pid, file.proc_fd, PROC_PIDFDVNODEPATHINFO, info.as_mut_ptr().cast(), size) };
            // SAFETY: filled whole when it returned its size.
            read == size && path(unsafe { &info.assume_init_ref().file }).starts_with(root)
        })
    }

    pub(super) fn working_in(root: &Path) -> io::Result<Option<String>> {
        let own = std::process::id();
        for process in crate::process::process_table()? {
            let pid = process.pid;
            if pid != own && (started_in(pid as i32).is_some_and(|at| at.starts_with(root)) || has_open(pid as i32, root)) {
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
    use super::*;
    use std::{fs, os::unix::fs::MetadataExt};

    pub(super) fn working_in(root: &Path) -> io::Result<Option<String>> {
        let own = std::process::id();
        let account = rustix::process::geteuid().as_raw();
        for process in fs::read_dir("/proc")?.flatten() {
            let Some(pid) = process.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            if pid == own || process.metadata().is_ok_and(|meta| meta.uid() != account) {
                continue;
            }
            let at = process.path();
            // (One that ended meanwhile has neither.)
            let inside = |link: &Path| fs::read_link(link).is_ok_and(|found| found.starts_with(root));
            let open = || fs::read_dir(at.join("fd")).into_iter().flatten().flatten().any(|file| inside(&file.path()));
            if inside(&at.join("cwd")) || open() {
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
}
