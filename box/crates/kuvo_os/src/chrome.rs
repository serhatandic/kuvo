//! Linux facilities Chrome can use for its sandbox. Recheck them for each launch.
use std::path::{Path, PathBuf};

/// A system installation owns the helper and its updates. Never install one ourselves.
#[cfg(target_os = "linux")]
pub fn helper() -> Option<PathBuf> {
    use rustix::fs::{StatVfsMountFlags, statvfs};
    use std::os::unix::fs::MetadataExt;

    if rustix::thread::no_new_privs() != Ok(false) {
        return None;
    }
    let trusted = |path: &PathBuf| {
        path.ancestors().all(|part| {
            let Ok(info) = part.symlink_metadata() else {
                return false;
            };
            info.uid() == 0
                && info.mode() & 0o022 == 0
                && if part == path {
                    info.is_file() && info.mode() & 0o4001 == 0o4001
                } else {
                    info.is_dir()
                }
        }) && statvfs(path).is_ok_and(|vfs| {
            !vfs.f_flag
                .intersects(StatVfsMountFlags::NOSUID | StatVfsMountFlags::NOEXEC)
        })
    };
    [
        "/opt/google/chrome/chrome-sandbox",
        "/usr/lib/chromium/chrome-sandbox",
        "/usr/lib64/chromium-browser/chrome-sandbox",
        "/usr/lib/chromium-browser/chrome-sandbox",
    ]
    .map(PathBuf::from)
    .into_iter()
    .find(trusted)
}

#[cfg(not(target_os = "linux"))]
pub fn helper() -> Option<PathBuf> {
    None
}

pub fn container() -> bool {
    crate::platform::ON_LINUX
        && [
            "/.dockerenv",
            "/run/.containerenv",
            "/run/systemd/container",
        ]
        .iter()
        .any(|path| Path::new(path).exists())
}

#[derive(Clone, Copy)]
pub enum Restriction {
    Ubuntu,
    Other,
}

/// Check for policy denial, not temporary exhaustion of namespaces, processes or memory.
/// This is only consulted after Chrome itself has twice reported no sandbox.
#[cfg(target_os = "linux")]
pub fn restriction() -> Option<Restriction> {
    use rustix::{
        io::Errno,
        thread::{UnshareFlags, unshare_unsafe},
    };
    use std::{fs, os::unix::process::CommandExt, process::Command};
    let setting = |path: &str| fs::read_to_string(path).ok()?.trim().parse::<u64>().ok();
    if setting("/proc/sys/user/max_user_namespaces") == Some(0)
        || setting("/proc/sys/kernel/unprivileged_userns_clone") == Some(0)
    {
        return Some(Restriction::Other);
    }

    // Use a disposable child so the resident never changes namespaces. AppArmor can
    // allow the user namespace itself and deny the capabilities needed inside it.
    let mut probe = Command::new("/bin/true");
    // SAFETY: only Linux system calls and errno access between fork and _exit.
    unsafe {
        probe.pre_exec(|| {
            let result = unshare_unsafe(UnshareFlags::NEWUSER)
                .and_then(|_| unshare_unsafe(UnshareFlags::NEWNET | UnshareFlags::NEWPID));
            libc::_exit(i32::from(matches!(
                result,
                Err(Errno::PERM | Errno::ACCESS)
            )));
        });
    }
    if probe.status().ok()?.code() != Some(1) {
        return None;
    }
    let ubuntu = rustix::thread::no_new_privs() == Ok(false)
        && !Path::new("/opt/google/chrome/chrome").exists()
        && setting("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") == Some(1)
        && fs::read_to_string("/etc/os-release").is_ok_and(|os| {
            os.lines()
                .any(|line| matches!(line, "ID=ubuntu" | "ID=\"ubuntu\""))
        });
    Some(if ubuntu {
        Restriction::Ubuntu
    } else {
        Restriction::Other
    })
}

#[cfg(not(target_os = "linux"))]
pub fn restriction() -> Option<Restriction> {
    None
}
