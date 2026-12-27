use std::{
    fs::{self, DirBuilder, File, Metadata, OpenOptions, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

/// The open fails on a link at the leaf.
pub fn no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(libc::O_NOFOLLOW)
}

/// The open doesn't wait for a pipe's writer.
pub fn no_wait(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(libc::O_NONBLOCK)
}

/// The open fails on a link at the leaf and doesn't wait for a pipe's writer.
pub fn no_follow_no_wait(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
}

/// The open never reads through a link: here it fails on one; on Windows the link itself opens.
pub fn not_through_link(options: &mut OpenOptions) -> &mut OpenOptions {
    no_follow_no_wait(options)
}

/// A file the open makes is the account's alone.
pub fn private_on_create(options: &mut OpenOptions) -> &mut OpenOptions {
    options.mode(0o600)
}

/// Whether metadata from `symlink_metadata` names a real folder, not a link.
pub fn plain_directory(_path: &Path, meta: &Metadata) -> bool {
    meta.is_dir()
}

/// Whether metadata from `symlink_metadata` names a real file, not a link.
pub fn plain_file(_path: &Path, meta: &Metadata) -> bool {
    meta.is_file()
}

/// The file's Unix mode, where the system keeps one.
pub fn mode(info: &Metadata) -> Option<u32> {
    Some(info.mode())
}

pub fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    file.set_permissions(Permissions::from_mode(mode))
}

pub fn set_mode_at(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, Permissions::from_mode(mode))
}

/// The read and write bits a backup keeps: here the mode's; on Windows, read-only or not.
pub fn permission_bits(info: &Metadata) -> u16 {
    (info.mode() & 0o777) as u16
}

/// Restores [`permission_bits`] on the entry itself, never through a link.
pub fn set_permission_bits(path: &Path, bits: u16) -> io::Result<()> {
    let file = no_follow_no_wait(File::options().read(true)).open(path)?;
    file.set_permissions(Permissions::from_mode(bits.into()))?;
    file.sync_all()
}

/// A replacement should keep the file's access list and extended
/// attributes. The descriptors stay pinned while macOS copies metadata.
#[cfg(target_os="macos")]
pub fn copy_access_and_attributes(from:&Path,target:&File)->io::Result<()> {
    use std::os::fd::AsRawFd;
    let source=crate::files::open_plain(from)?;
    // SAFETY: the descriptors are live for the call. A null state asks
    // copyfile to manage its own state. No data or owner bits are copied.
    let code=unsafe{libc::fcopyfile(source.as_raw_fd(),target.as_raw_fd(),std::ptr::null_mut(),libc::COPYFILE_ACL|libc::COPYFILE_XATTR)};
    if code!=0{return Err(io::Error::last_os_error())}
    target.sync_all()
}

/// The account that owns the file, where the system says one.
pub fn owner(info: &Metadata) -> Option<u32> {
    Some(info.uid())
}

/// Whether a folder is closed to other accounts: no group or other bits, and the owner of the
/// folder it's in.
pub fn closed_to_others(_path: &Path, info: &Metadata, parent: &Path) -> io::Result<bool> {
    Ok(info.mode() & 0o077 == 0 && info.uid() == fs::metadata(parent)?.uid())
}

/// The file's inode, 0 where the system has none.
pub fn inode(info: &Metadata) -> u64 {
    info.ino()
}

/// When the file's inode last changed, in milliseconds, where the system keeps it.
pub fn changed_ms(info: &Metadata) -> Option<i64> {
    Some(info.ctime() * 1000 + info.ctime_nsec() / 1_000_000)
}

/// When the file was last written, in nanoseconds since 1970.
pub fn modified_ns(info: &Metadata) -> i128 {
    i128::from(info.mtime()) * 1_000_000_000 + i128::from(info.mtime_nsec())
}

/// Whether this account may run `file`, as `access(X_OK)` says.
pub fn may_run(file: &Path) -> bool {
    rustix::fs::access(file, rustix::fs::Access::EXEC_OK).is_ok()
}

/// Whether this account may write in `folder`, as `access(W_OK)` says.
pub fn may_write(folder: &Path, _info: &Metadata) -> bool {
    rustix::fs::access(folder, rustix::fs::Access::WRITE_OK).is_ok()
}

/// A socket names a live endpoint and carries nothing to copy.
pub fn is_socket(info: &Metadata) -> bool {
    use std::os::unix::fs::FileTypeExt;
    info.file_type().is_socket()
}

pub(super) fn link_to_folder(_info: &Metadata) -> bool {
    false
}

pub fn private_dirs(folder: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)
}

pub fn symlink(target: &Path, link: &Path, _folder: bool) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

pub fn private_file(file: &File) -> io::Result<()> {
    file.set_permissions(Permissions::from_mode(0o600))
}

/// Makes `file` one only this account can use: there, empty, where it wasn't.
pub fn private_from_the_start(file: &Path) -> io::Result<()> {
    match fs::metadata(file) {
        Ok(found) if found.mode() & 0o077 == 0 => Ok(()),
        Ok(_) => fs::set_permissions(file, Permissions::from_mode(0o600)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(file) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
                _ => Ok(()),
            }
        }
        Err(error) => Err(error),
    }
}

/// By its name: opening and closing a database's file here would drop SQLite's locks on it.
pub fn set_modified(path: &Path, time: std::time::SystemTime) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let since = time.duration_since(std::time::UNIX_EPOCH).map_err(io::Error::other)?;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut times: [libc::timespec; 2] = [libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT }; 2];
    times[1].tv_sec = since.as_secs().try_into().map_err(io::Error::other)?;
    times[1].tv_nsec = since.subsec_nanos().into();
    // SAFETY: the path ends in a zero byte and there are two times, as utimensat reads.
    if unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn restrict_folder(folder: &Path) -> io::Result<()> {
    let metadata = fs::metadata(folder)?;
    // SAFETY: geteuid takes no arguments and has no memory preconditions.
    let uid = unsafe { libc::geteuid() };
    if uid != 0 && metadata.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the folder belongs to another account",
        ));
    }
    if metadata.mode() & 0o077 != 0 {
        fs::set_permissions(folder, Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

#[cfg(target_os = "macos")]
pub fn place_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    rename_mac(from, to, libc::RENAME_EXCL)
}

#[cfg(target_os = "macos")]
pub fn exchange(from: &Path, to: &Path) -> io::Result<()> {
    rename_mac(from, to, libc::RENAME_SWAP)
}

#[cfg(target_os = "linux")]
pub fn exchange(from: &Path, to: &Path) -> io::Result<()> {
    rename_linux(from, to, libc::RENAME_EXCHANGE)
}

#[cfg(target_os = "linux")]
pub fn place_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    rename_linux(from, to, libc::RENAME_NOREPLACE)
}

#[cfg(target_os = "linux")]
fn rename_linux(from: &Path, to: &Path, flags: libc::c_uint) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: Both arguments are NUL-terminated paths kept alive for the call.
    if unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            flags,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn rename_mac(from: &Path, to: &Path, flags: libc::c_uint) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: Both arguments are NUL-terminated paths kept alive for the call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn publish_new(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)
}

/// `publish_new` that never gives the file a second name, even for a moment: renamed into place
/// only where nothing is there yet. A file system that can't rename that way (an old kernel, some
/// network shares) gets the link, which the caller's draft drops at once.
pub fn publish_new_alone(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    match place_exclusive(from, to) {
        Err(error) if matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)) => {}
        placed => return placed,
    }
    fs::hard_link(from, to)
}

/// Whether the file at `path` can be moved or replaced now: a program that has it open never keeps
/// it from that here.
pub fn movable(path: &Path) -> io::Result<()> {
    fs::symlink_metadata(path).map(|_| ())
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

/// Hands the names in a folder to its disk, as `write_out` does: on a Mac the disk keeps them once
/// `settle_disks` has waited for it. On Linux this `fsync` of the folder is the whole flush.
pub fn sync_dir(folder: &Path) -> io::Result<()> {
    write_out(folder, true)
}

/// Flushes everything written to the file system `path` is on, in one call where the system has
/// one (Linux's `syncfs`). False where it hasn't: the caller flushes each file instead.
pub fn sync_file_system(path: &Path) -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        rustix::fs::syncfs(File::open(path)?)?;
        Ok(true)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        Ok(false)
    }
}

/// Hands a file's or a folder's writes to its disk. A Mac's disk may still hold them in its own
/// cache until `settle_disks`, which waits once for all of them: asking it to empty that cache
/// for every file of a large tree takes many minutes. Elsewhere this is the whole flush.
pub fn write_out(path: &Path, _folder: bool) -> io::Result<()> {
    write_out_file(&File::open(path)?, || {})
}

/// Like `write_out`, retaining the writer's handle for delayed write errors.
pub fn write_out_file(file: &File, flushed: impl FnOnce()) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let result = rustix::fs::fsync(file).map_err(io::Error::from);
    #[cfg(not(target_os = "macos"))]
    let result = file.sync_all();
    result.map(|()| flushed())
}

/// After `write_out`s and `sync_dir`s: the disks holding `paths` keep everything they were handed,
/// each waited for once (`F_FULLFSYNC`, which empties the disk's own cache). On Linux there is
/// nothing left to wait for: each `fsync` before this returned once the disk kept it. Says which
/// of `paths` stand for all the disks waited for.
pub fn settle_disks<'a>(paths: impl IntoIterator<Item = &'a Path>) -> io::Result<Vec<&'a Path>> {
    #[cfg(target_os = "macos")]
    {
        let waited = one_on_each_volume(paths)?;
        for path in &waited {
            rustix::fs::fcntl_fullfsync(File::open(path)?)?;
        }
        Ok(waited)
    }
    #[cfg(not(target_os = "macos"))]
    Ok(paths.into_iter().collect())
}

/// The first of `paths` on each volume that has something to keep.
#[cfg(target_os = "macos")]
fn one_on_each_volume<'a>(paths: impl IntoIterator<Item = &'a Path>) -> io::Result<Vec<&'a Path>> {
    let mut seen = std::collections::HashSet::new();
    let mut found = vec![];
    for path in paths {
        if let Some(volume) = writable_volume(path)?
            && seen.insert(volume)
        {
            found.push(path);
        }
    }
    Ok(found)
}

/// The volume `path` is on, or `None` where nothing can be written to it, as on a Mac's own system,
/// which `/` is on. (Its device and its file system's number, as neither tells all apart: the
/// system's volume and the one with the data are on the same device. One taken for two costs a
/// wait; two taken for one could lose a name.)
#[cfg(target_os = "macos")]
pub fn writable_volume(path: &Path) -> io::Result<Option<(u64, u64)>> {
    let stats = rustix::fs::statvfs(path)?;
    let read_only = stats.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY);
    Ok(if read_only { None } else { Some((fs::metadata(path)?.dev(), stats.f_fsid)) })
}

/// A Mac's clone of `from` (a file, a link, or a folder with everything in it) made at `to` in
/// one call, sharing its blocks. False where the disk can't (not APFS, another volume).
#[cfg(target_os = "macos")]
pub fn clone_entry(from: &Path, to: &Path) -> io::Result<bool> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    const CLONE_NOFOLLOW: u32 = 0x0001;
    let name = |path: &Path| {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path holds a NUL"))
    };
    let (from, to) = (name(from)?, name(to)?);
    // SAFETY: both are NUL-terminated paths that outlive the call.
    if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), CLONE_NOFOLLOW) } == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOTSUP | libc::EXDEV) => Ok(false),
        _ => Err(error),
    }
}

/// A private clone of the file `from`, made at `to`, sharing its blocks until either changes. An
/// error where the disk can't.
#[cfg(target_os = "macos")]
pub fn clone_file(from: &Path, to: &Path) -> io::Result<File> {
    use std::os::darwin::fs::MetadataExt as _;
    // (A locked file's clone is locked too: it could be neither changed nor removed.)
    const LOCKED: u32 = libc::UF_IMMUTABLE | libc::UF_APPEND | libc::SF_IMMUTABLE | libc::SF_APPEND;
    if fs::symlink_metadata(from)?.st_flags() & LOCKED != 0 || !clone_entry(from, to)? {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let made = fs::set_permissions(to, Permissions::from_mode(0o600)).and_then(|()| {
        let file = OpenOptions::new().read(true).write(true).open(to)?;
        file.set_modified(std::time::SystemTime::now())?;
        Ok(file)
    });
    made.inspect_err(|_| drop(fs::remove_file(to)))
}

#[cfg(not(target_os = "macos"))]
pub fn clone_file(from: &Path, to: &Path) -> io::Result<File> {
    let from = no_follow_no_wait(OpenOptions::new().read(true)).open(from)?;
    let file = private_on_create(OpenOptions::new().read(true).write(true).create_new(true)).open(to)?;
    let cloned = rustix::fs::ioctl_ficlone(&file, &from).map_err(io::Error::from);
    cloned.inspect_err(|_| drop(fs::remove_file(to))).map(|()| file)
}

pub fn directory_conflict(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::EEXIST | libc::ENOTEMPTY))
}

pub fn open_for_sync(path: &Path) -> io::Result<File> {
    File::open(path)
}

pub fn file_stamp(path: &Path) -> io::Result<super::FileStamp> {
    Ok(stamp(&fs::metadata(path)?))
}

pub fn open_payload(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    single_file(file)
}

pub(super) fn hold_directory(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(open(path, flags, Mode::empty())?.into())
}

impl super::PinnedDirectory {
    pub fn entries(&self) -> io::Result<Vec<(std::ffi::OsString, super::EntryKind)>> {
        use rustix::fs::{self as rfs, AtFlags, FileType};
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let mut entries = Vec::new();
        for entry in rfs::Dir::read_from(&self.handle)? {
            let entry = entry?;
            let raw = entry.file_name();
            if matches!(raw.to_bytes(), b"." | b"..") {
                continue;
            }
            let stat = rfs::statat(&self.handle, raw, AtFlags::SYMLINK_NOFOLLOW)?;
            let kind = match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory => super::EntryKind::Directory,
                FileType::RegularFile => super::EntryKind::File,
                FileType::Symlink => super::EntryKind::Link,
                _ => super::EntryKind::Other,
            };
            entries.push((OsString::from_vec(raw.to_bytes().to_vec()), kind));
        }
        Ok(entries)
    }

    pub fn open_dir(&self, name: &str) -> io::Result<Self> {
        use rustix::fs::{Mode, OFlags, openat};
        if Path::new(name).file_name() != Some(name.as_ref()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let handle: File = openat(&self.handle, name, flags, Mode::empty())?.into();
        Ok(Self { handle, path: self.path.join(name) })
    }

    pub fn open_entry(&self, name: &str) -> io::Result<File> {
        use rustix::fs::{Mode, OFlags, openat};
        if Path::new(name).file_name() != Some(name.as_ref()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        single_file(openat(&self.handle, name, flags, Mode::empty())?.into())
    }

    /// Open a direct child for reading where a hard-linked file is allowed.
    pub fn open_entry_allowing_links(&self, name: &str) -> io::Result<File> {
        use rustix::fs::{Mode, OFlags, openat};
        if Path::new(name).file_name() != Some(name.as_ref()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        single_file_allowing_links(openat(&self.handle, name, flags, Mode::empty())?.into())
    }

    pub fn open_file(&self, name: &str) -> io::Result<File> {
        use rustix::fs::{Mode, OFlags, openat};
        self.check_child(name)?;
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        single_file(openat(&self.handle, name, flags, Mode::empty())?.into())
    }

    pub fn remove_file(&self, name: &str) -> io::Result<()> {
        use rustix::fs::{AtFlags, unlinkat};
        self.check_child(name)?;
        unlinkat(&self.handle, name, AtFlags::empty())?;
        Ok(())
    }

    /// Recheck the target after syncing the temporary file, just before publishing.
    pub fn publish_checked(
        &self, name: &str, bytes: &[u8], replace: bool, permissions: Option<u16>, check: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, openat, renameat_with, unlinkat};
        use std::io::{Read, Write};
        self.check_child(name)?;
        let mut nonce = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let draft = format!(".kuvo-write-{}", hex::encode(nonce));
        let dir = &self.handle;
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let mut file = File::from(openat(dir, draft.as_str(), flags, Mode::from_raw_mode(0o600))?);
        let result = (|| -> io::Result<()> {
            file.write_all(bytes)?;
            if let Some(bits) = permissions {
                set_mode(&file, u32::from(bits & 0o777))?;
            }
            super::note_wait(&self.path);
            file.sync_all()?;
            self.check()?;
            check()?;
            let flags = if replace { RenameFlags::empty() } else { RenameFlags::NOREPLACE };
            #[cfg(debug_assertions)]
            super::said::writing(&self.path.join(name), bytes);
            renameat_with(dir, draft.as_str(), dir, name, flags)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = unlinkat(dir, draft.as_str(), AtFlags::empty());
        }
        result?;
        super::note_wait(&self.path);
        dir.sync_all()
    }
}

/// Open one fixed child without following a link at either the folder or the file.
pub fn open_payload_in(folder: &Path, name: &str) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    if Path::new(name).file_name() != Some(name.as_ref()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let parent = open(folder, flags | OFlags::DIRECTORY, Mode::empty())?;
    single_file(openat(parent, name, flags | OFlags::NONBLOCK, Mode::empty())?.into())
}

fn single_file(file: File) -> io::Result<File> {
    single_file_with(file, false)
}

fn single_file_allowing_links(file: File) -> io::Result<File> {
    single_file_with(file, true)
}

fn single_file_with(file: File, allow_hard_links: bool) -> io::Result<File> {
    let meta = file.metadata()?;
    if !meta.is_file() || (!allow_hard_links && meta.nlink() != 1) {
        let message = if allow_hard_links {
            "Managed payload is not a regular file"
        } else {
            "Managed payload is not a regular file with one link"
        };
        return Err(io::Error::new(io::ErrorKind::InvalidData, message));
    }
    Ok(file)
}

pub fn opened_file_stamp(file: &File) -> io::Result<super::FileStamp> {
    Ok(stamp(&file.metadata()?))
}

fn stamp(meta: &Metadata) -> super::FileStamp {
    use std::time::UNIX_EPOCH;

    let created_ns = meta
        .created()
        .ok()
        .map(|time| match time.duration_since(UNIX_EPOCH) {
            Ok(elapsed) => elapsed.as_nanos() as i128,
            Err(before) => -(before.duration().as_nanos() as i128),
        });
    let nanos = |secs, nanos| i128::from(secs) * 1_000_000_000 + i128::from(nanos);
    super::FileStamp {
        device: meta.dev(),
        file: u128::from(meta.ino()),
        created_ns,
        modified_ns: nanos(meta.mtime(), meta.mtime_nsec()),
        changed_ns: nanos(meta.ctime(), meta.ctime_nsec()),
        size: meta.len(),
    }
}

pub fn remove_tree(path: &Path) -> io::Result<()> {
    remove_tree_once(path)
}

/// One attempt at it. (What's deleted is never followed through a link.)
pub fn remove_tree_once(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Gives its owner the right to delete what's at `path`, never through a link: a folder closed to
/// writing opens, and on a Mac what's locked is unlocked (a file with another name elsewhere isn't,
/// as that name would be too).
pub fn let_delete(path: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(path)?;
    let name = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()))?;
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt as _;
        let locked = libc::UF_IMMUTABLE | libc::UF_APPEND;
        // SAFETY: a path that ends with its null, and plain flags.
        if info.st_flags() & locked != 0 && (info.is_dir() || info.nlink() == 1) && unsafe { libc::lchflags(name.as_ptr(), info.st_flags() & !locked) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let mode = info.mode() & 0o7777;
    // SAFETY: a path that ends with its null, and plain flags.
    if info.is_dir() && mode & 0o700 != 0o700 && unsafe { libc::fchmodat(libc::AT_FDCWD, name.as_ptr(), (mode | 0o700) as libc::mode_t, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// How Node reads an error's kind: as the system says.
pub fn node_error_kind(error: &io::Error) -> io::ErrorKind {
    error.kind()
}

/// The code Node gives an error (`error.code`, "EACCES"), for the errors reading a file meets.
pub fn node_error_code(error: &io::Error) -> Option<&'static str> {
    Some(match error.raw_os_error()? {
        libc::EACCES => "EACCES",
        libc::EPERM => "EPERM",
        libc::ENOENT => "ENOENT",
        libc::EISDIR => "EISDIR",
        libc::ENOTDIR => "ENOTDIR",
        libc::ELOOP => "ELOOP",
        libc::ENAMETOOLONG => "ENAMETOOLONG",
        libc::EMFILE => "EMFILE",
        libc::ENFILE => "ENFILE",
        libc::EIO => "EIO",
        libc::EBUSY => "EBUSY",
        libc::EAGAIN => "EAGAIN",
        libc::EINVAL => "EINVAL",
        libc::ENOMEM => "ENOMEM",
        libc::ENXIO => "ENXIO",
        libc::EOVERFLOW => "EOVERFLOW",
        libc::ETIMEDOUT => "ETIMEDOUT",
        _ => return None,
    })
}

/// libuv's message for an error number (`uv_strerror`), as Node's errors carry it.
pub fn libuv_words(error: &std::io::Error) -> Option<&'static str> {
    Some(match error.raw_os_error()? {
        libc::E2BIG => "argument list too long",
        libc::EACCES => "permission denied",
        libc::EAGAIN => "resource temporarily unavailable",
        libc::EBADF => "bad file descriptor",
        libc::EBUSY => "resource busy or locked",
        libc::ECANCELED => "operation canceled",
        libc::EEXIST => "file already exists",
        libc::EFAULT => "bad address in system call argument",
        libc::EFBIG => "file too large",
        libc::EILSEQ => "illegal byte sequence",
        libc::EINTR => "interrupted system call",
        libc::EINVAL => "invalid argument",
        libc::EIO => "i/o error",
        libc::EISDIR => "illegal operation on a directory",
        libc::ELOOP => "too many symbolic links encountered",
        libc::EMFILE => "too many open files",
        libc::ENAMETOOLONG => "name too long",
        libc::ENFILE => "file table overflow",
        libc::ENODEV => "no such device",
        libc::ENOENT => "no such file or directory",
        libc::ENOMEM => "not enough memory",
        libc::ENOSPC => "no space left on device",
        libc::ENOSYS => "function not implemented",
        libc::ENOTDIR => "not a directory",
        libc::ENOTEMPTY => "directory not empty",
        libc::ENOTSUP => "operation not supported on socket",
        libc::ENXIO => "no such device or address",
        libc::EOVERFLOW => "value too large for defined data type",
        libc::EPERM => "operation not permitted",
        libc::EROFS => "read-only file system",
        libc::ETIMEDOUT => "connection timed out",
        _ => return None,
    })
}

/// Whether the disk `path` is on tells `a` and `A` apart. (Not known: as if it didn't, so what may be
/// the same counts as the same.)
#[cfg(target_os = "macos")]
pub fn capitals_matter(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let there = path.ancestors().find(|at| at.exists()).unwrap_or(Path::new("/"));
    let Ok(name) = std::ffi::CString::new(there.as_os_str().as_bytes()) else { return false };
    // SAFETY: a path that ends in a null byte, only read.
    unsafe { libc::pathconf(name.as_ptr(), libc::_PC_CASE_SENSITIVE) == 1 }
}
#[cfg(not(target_os = "macos"))]
pub fn capitals_matter(_: &Path) -> bool {
    true
}

pub fn disk_space(folder: &Path) -> io::Result<super::DiskSpace> {
    let stats = rustix::fs::statvfs(folder)?;
    let unit = if stats.f_frsize > 0 {
        stats.f_frsize
    } else {
        stats.f_bsize
    };
    Ok(super::DiskSpace {
        available: stats.f_bavail.saturating_mul(unit),
        total: stats.f_blocks.saturating_mul(unit),
    })
}

/// Remove an exact entry beneath a trusted directory, opening each intermediate
/// directory without following links. A replacement symlink cannot redirect the
/// removal between discovery and deletion.
pub fn remove_plain_beneath(anchor: &Path, relative: &Path, directory: bool) -> io::Result<()> {
    use rustix::{
        fd::AsFd,
        fs::{self as rfs, AtFlags, FileType, Mode, OFlags},
    };
    use std::path::Component;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut parent = rfs::open(anchor, flags, Mode::empty())?;
    let mut parts = relative.components().peekable();
    loop {
        let Some(Component::Normal(name)) = parts.next() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if parts.peek().is_some() {
            parent = rfs::openat(&parent, name, flags, Mode::empty())?;
            continue;
        }
        let stat = rfs::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let kind = FileType::from_raw_mode(stat.st_mode);
        if directory && kind == FileType::Directory {
            fn clear(fd: impl AsFd) -> io::Result<()> {
                let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                for entry in rfs::Dir::read_from(&fd)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    if matches!(name.to_bytes(), b"." | b"..") {
                        continue;
                    }
                    let stat = rfs::statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
                    if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
                        let child = rfs::openat(&fd, name, flags, Mode::empty())?;
                        clear(&child)?;
                        rfs::unlinkat(&fd, name, AtFlags::REMOVEDIR)?;
                    } else {
                        // unlinkat removes a link itself, never its target.
                        rfs::unlinkat(&fd, name, AtFlags::empty())?;
                    }
                }
                Ok(())
            }
            let child = rfs::openat(&parent, name, flags, Mode::empty())?;
            clear(&child)?;
            rfs::unlinkat(&parent, name, AtFlags::REMOVEDIR)?;
        } else if !directory && kind == FileType::RegularFile {
            rfs::unlinkat(&parent, name, AtFlags::empty())?;
        } else {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        return Ok(());
    }
}

/// Keep the directory pinned through unlink. Never recurse or follow a replacement link.
pub fn remove_idle_file(
    anchor: &Path,
    relative: &Path,
    expected: &super::FileStamp,
) -> io::Result<bool> {
    remove_after_check(anchor, relative, expected, idle, |_| Ok(true), |_| Ok(()))
}

/// Recheck the claimed file through its pinned parent before unlinking it.
pub fn remove_verified_file(
    anchor: &Path,
    relative: &Path,
    expected: &super::FileStamp,
    verify: impl FnOnce(&File) -> io::Result<bool>,
) -> io::Result<bool> {
    remove_after_check(anchor, relative, expected, |_, _| Ok(true), verify, |_| Ok(()))
}

fn remove_after_check(
    anchor: &Path,
    relative: &Path,
    expected: &super::FileStamp,
    idle: impl Fn(&Path, File) -> io::Result<bool>,
    verify: impl FnOnce(&File) -> io::Result<bool>,
    before_unlink: impl FnOnce(&std::ffi::OsStr) -> io::Result<()>,
) -> io::Result<bool> {
    use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags};
    use std::path::Component;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let directory = flags | OFlags::DIRECTORY;
    let nofollow = AtFlags::SYMLINK_NOFOLLOW;
    let name = relative.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let mut parent = rfs::open(anchor, directory, Mode::empty())?;
    let root = rfs::fstat(&parent)?;
    // Keep every directory open. A replacement ancestor can contain the very
    // same downloads directory, so checking only its final inode isn't enough.
    let mut parents = Vec::new();
    for part in relative
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .components()
    {
        let Component::Normal(part) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let child = rfs::openat(&parent, part, directory, Mode::empty())?;
        parents.push((parent, part, rfs::fstat(&child)?));
        parent = child;
    }
    let same_directory = |current: rfs::Stat, pinned: &rfs::Stat| {
        FileType::from_raw_mode(current.st_mode) == FileType::Directory
            && current.st_dev == pinned.st_dev
            && current.st_ino == pinned.st_ino
    };
    let still_here = || -> io::Result<bool> {
        if !same_directory(rfs::statat(rfs::CWD, anchor, nofollow)?, &root) {
            return Ok(false);
        }
        for (fd, part, pinned) in &parents {
            if !same_directory(rfs::statat(fd, *part, nofollow)?, pinned) {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let open = |leaf: &std::ffi::OsStr| -> io::Result<File> {
        Ok(rfs::openat(&parent, leaf, flags | OFlags::NONBLOCK, Mode::empty())?.into())
    };
    let original = open(name)?;
    let meta = original.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || &stamp(&meta) != expected
        || !idle(&anchor.join(relative), original)?
    {
        return Ok(false);
    }
    // Unix unlinks by name. Claim this entry under a private random name first,
    // so a writer reopening the original name cannot lose the new file. Recheck
    // the claimed inode and its users. Restore without replacing on any doubt.
    use std::io::Read;
    let mut nonce = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let private = format!(".kuvo-remove-{}", hex::encode(nonce));
    let move_entry = |from: &std::ffi::OsStr, to: &std::ffi::OsStr| {
        rfs::renameat_with(&parent, from, &parent, to, rfs::RenameFlags::NOREPLACE)
    };
    if !still_here()? {
        return Ok(false);
    }
    move_entry(name, private.as_ref())?;
    let remove = || -> io::Result<bool> {
        let file = open(private.as_ref())?;
        let moved = file.metadata()?;
        let mut after = stamp(&moved);
        after.changed_ns = expected.changed_ns; // rename changes ctime
        if !moved.is_file()
            || moved.nlink() != 1
            || &after != expected
            || !idle(&anchor.join(relative).with_file_name(&private), file)?
        {
            return Ok(false);
        }
        let claimed = open(private.as_ref())?;
        if !verify(&claimed)? {
            return Ok(false);
        }
        let now = claimed.metadata()?;
        if now.nlink() != 1 || stamp(&now) != stamp(&moved) {
            return Ok(false);
        }
        before_unlink(private.as_ref())?;
        if !still_here()? {
            return Ok(false);
        }
        // Check and unlink the same private name relative to the same descriptor.
        let entry = rfs::statat(&parent, private.as_str(), nofollow)?;
        if FileType::from_raw_mode(entry.st_mode) != FileType::RegularFile
            || entry.st_nlink != 1
            || entry.st_dev as u64 != now.dev()
            || entry.st_ino != now.ino()
        {
            return Ok(false);
        }
        rfs::unlinkat(&parent, private.as_str(), AtFlags::empty())?;
        Ok(true)
    };
    let result = remove();
    if !matches!(result, Ok(true)) {
        move_entry(private.as_ref(), name)?;
    }
    result
}

#[cfg(target_os = "macos")]
fn idle(path: &Path, file: File) -> io::Result<bool> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    drop(file); // Don't count the descriptor used to check the stamp.
    unsafe extern "C" {
        fn proc_listpidspath(
            kind: u32,
            info: u32,
            path: *const libc::c_char,
            flags: u32,
            buffer: *mut libc::c_void,
            size: i32,
        ) -> i32;
    }
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut pid = 0i32;
    // SAFETY: a live C path and space for one pid. PROC_ALL_PIDS, include even readers.
    let bytes = unsafe {
        proc_listpidspath(
            1,
            0,
            path.as_ptr(),
            0,
            (&raw mut pid).cast(),
            size_of::<i32>() as i32,
        )
    };
    Ok(bytes == 0)
}

#[cfg(target_os = "linux")]
fn idle(_: &Path, file: File) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    // Linux grants an exclusive lease only if nobody else has the file open, even
    // programs whose descriptors we can't read in /proc. Closing releases it at once.
    // A racing open mustn't send the default SIGIO (which terminates the process).
    const F_SETSIG: libc::c_int = 10; // Linux fcntl.h, missing from libc.
    let fd = file.as_raw_fd();
    // SAFETY: both commands take an integer argument and file owns fd throughout.
    unsafe {
        if libc::fcntl(fd, F_SETSIG, libc::SIGURG) < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::fcntl(fd, libc::F_SETLEASE, libc::F_WRLCK) < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::WouldBlock { Ok(false) } else { Err(error) };
        }
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
#[test]
fn a_download_open_here_before_a_rename_stays_until_closed() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let original = home.path().join("original");
    let name = Path::new("renamed");
    fs::write(&original, b"download")?;
    let held = File::open(&original)?;
    fs::rename(original, home.path().join(name))?;
    let expected = opened_file_stamp(&held)?;
    assert!(!remove_idle_file(home.path(), name, &expected)?);
    assert_eq!(fs::read(home.path().join(name))?, b"download");
    drop(held);
    let writer = OpenOptions::new().write(true).open(home.path().join(name))?;
    assert!(!remove_idle_file(home.path(), name, &expected)?);
    drop(writer);
    assert!(remove_idle_file(home.path(), name, &expected)?);
    assert!(!home.path().join(name).try_exists()?);
    Ok(())
}

#[test]
fn download_folder_moved_during_idle_check_is_not_cleaned() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let folder = home.join("browser/downloads");
    let outside = home.join("outside");
    fs::create_dir_all(&folder).unwrap();
    let name = Path::new("browser/downloads/report");
    fs::write(home.join(name), "mine").unwrap();
    let expected = file_stamp(&home.join(name)).unwrap();
    let result = remove_after_check(
        home,
        name,
        &expected,
        |path, _| {
            if path != home.join(name) {
                // A folder move during the second open-file check.
                fs::rename(&folder, &outside)?;
                fs::create_dir(&folder)?;
            }
            Ok(true)
        },
        |_| Ok(true),
        |_| Ok(()),
    );
    assert!(!matches!(result, Ok(true)));
    assert_eq!(fs::read(outside.join("report")).unwrap(), b"mine");
}

#[test]
fn download_directory_swap_after_check_preserves_both_files() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = scratch.path();
    let folder = home.join("browser/downloads");
    let outside = home.join("outside");
    fs::create_dir_all(&folder)?;
    let name = Path::new("browser/downloads/report");
    fs::write(home.join(name), "original")?;
    let expected = file_stamp(&home.join(name))?;
    let result = remove_after_check(
        home,
        name,
        &expected,
        |_, _| Ok(true),
        |_| Ok(true),
        |private| {
            fs::rename(&folder, &outside)?;
            fs::create_dir(&folder)?;
            fs::write(folder.join(private), "replacement")
        },
    )?;
    assert!(!result);
    assert_eq!(fs::read(outside.join("report"))?, b"original");
    let replacement = fs::read_dir(folder)?.next().unwrap()?;
    assert_eq!(fs::read(replacement.path())?, b"replacement");
    Ok(())
}

#[test]
fn download_parent_swap_preserving_the_downloads_inode_stops_removal() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = scratch.path();
    let browser = home.join("browser");
    let folder = browser.join("downloads");
    let outside = home.join("outside");
    fs::create_dir_all(&folder)?;
    let name = Path::new("browser/downloads/report");
    fs::write(home.join(name), "original")?;
    let expected = file_stamp(&home.join(name))?;
    let result = remove_after_check(
        home,
        name,
        &expected,
        |path, _| {
            if path != home.join(name) {
                fs::rename(&browser, &outside)?;
                fs::create_dir(&browser)?;
                fs::rename(outside.join("downloads"), &folder)?;
            }
            Ok(true)
        },
        |_| Ok(true),
        |_| Ok(()),
    )?;
    assert!(!result);
    assert_eq!(fs::read(home.join(name))?, b"original");
    Ok(())
}

/// Preserve the operating system's warning on a downloaded file across Undo.
pub fn copy_download_origin(from: &File, to: &File) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let name = c"com.apple.quarantine";
        let mut value = [0u8; 4096];
        // SAFETY: name is terminated, both descriptors are held, and the buffer
        // holds the advertised number of bytes throughout each call.
        let length = unsafe {
            libc::fgetxattr(
                from.as_raw_fd(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        if length < 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(libc::ENOATTR) {
                Ok(())
            } else {
                Err(error)
            };
        }
        // SAFETY: length is the successful read's size within value.
        if unsafe {
            libc::fsetxattr(
                to.as_raw_fd(),
                name.as_ptr(),
                value.as_ptr().cast(),
                length as usize,
                0,
                0,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (from, to);
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn each_disk_a_save_is_on_is_waited_for_once() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().canonicalize().unwrap();
        // The folders up to the root, whichever comes first: one of them, on the volume with the data.
        for up in [folder.ancestors().collect::<Vec<_>>(), folder.ancestors().collect::<Vec<_>>().into_iter().rev().collect()] {
            let waited = settle_disks(up).unwrap();
            assert_eq!(waited.len(), 1, "{waited:?}");
            assert_eq!(writable_volume(waited[0]).unwrap(), writable_volume(&folder).unwrap());
        }
        assert!(writable_volume(&folder).unwrap().is_some());
        // Another volume on the way is waited for too.
        let dev = Path::new("/dev");
        assert_eq!(one_on_each_volume([dev, &folder, dev, &folder]).unwrap(), [dev, &folder]);
    }
}
