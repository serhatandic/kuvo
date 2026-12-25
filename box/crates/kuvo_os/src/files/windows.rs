use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    mem::{offset_of, size_of},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_DIR_NOT_EMPTY, ERROR_INVALID_NAME,
        ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    },
    Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_RENAME_INFO,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileRenameInfoEx, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        SetFileInformationByHandle,
    },
    System::WindowsProgramming::{
        FILE_RENAME_FLAG_POSIX_SEMANTICS, FILE_RENAME_FLAG_REPLACE_IF_EXISTS,
    },
};

/// Windows has no flag to fail on a link at the leaf.
pub fn no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// Windows has no pipes in folders to wait on.
pub fn no_wait(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

pub fn no_follow_no_wait(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// The open never reads through a link: the link itself opens.
pub fn not_through_link(options: &mut OpenOptions) -> &mut OpenOptions {
    options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT)
}

/// The account's Kuvo home gives files their private access list.
pub fn private_on_create(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// Windows keeps no Unix mode.
pub fn mode(_info: &Metadata) -> Option<u32> {
    None
}

pub fn set_mode(_file: &File, _mode: u32) -> io::Result<()> {
    Ok(())
}

pub fn set_mode_at(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Whether metadata from `symlink_metadata` names a real folder, not a link.
pub fn plain_directory(path: &Path, meta: &Metadata) -> bool {
    meta.is_dir() && matches!(path_is_link(path, meta), Ok(false))
}

/// Whether metadata from `symlink_metadata` names a real file, not a link.
pub fn plain_file(path: &Path, meta: &Metadata) -> bool {
    meta.is_file() && matches!(path_is_link(path, meta), Ok(false))
}

/// The read and write bits a backup keeps: read-only or not.
pub fn permission_bits(info: &Metadata) -> u16 {
    if info.permissions().readonly() {
        0o444
    } else {
        0o666
    }
}

/// Restores [`permission_bits`] on the entry itself; a link is left as it is.
pub fn set_permission_bits(path: &Path, bits: u16) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_symlink() {
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_readonly(bits & 0o200 == 0);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// Windows says no account number for a file.
pub fn owner(_info: &Metadata) -> Option<u32> {
    None
}

/// Whether a folder is closed to other accounts, as its access list says.
pub fn closed_to_others(path: &Path, _info: &Metadata, _parent: &Path) -> io::Result<bool> {
    crate::windows::is_private(path)
}

/// Windows has no inode.
pub fn inode(_info: &Metadata) -> u64 {
    0
}

/// Windows keeps no inode change time.
pub fn changed_ms(_info: &Metadata) -> Option<i64> {
    None
}

/// When the file was last written, in nanoseconds since 1970.
pub fn modified_ns(info: &Metadata) -> i128 {
    info.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos() as i128)
}

/// Windows has no execute bit: a file that's there may run.
pub fn may_run(file: &Path) -> bool {
    file.exists()
}

/// Whether a folder may be written in: whether it isn't read-only.
pub fn may_write(_folder: &Path, info: &Metadata) -> bool {
    !info.permissions().readonly()
}

pub fn is_socket(_info: &Metadata) -> bool {
    false
}

pub(super) fn link_to_folder(info: &Metadata) -> bool {
    use std::os::windows::fs::FileTypeExt;
    info.file_type().is_symlink_dir()
}

pub fn private_dirs(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)
}

pub fn symlink(target: &Path, link: &Path, folder: bool) -> io::Result<()> {
    if folder {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

// The account's Kuvo home supplies the inheritable ACL on Windows.
// A file takes its folder's ACL; a secret's folder is private (restrict_folder).
pub fn private_file(_: &File) -> io::Result<()> {
    Ok(())
}
pub fn private_from_the_start(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Only on a ReFS disk, which few have.
pub fn clone_file(_: &Path, _: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn restrict_folder(folder: &Path) -> io::Result<()> {
    crate::windows::private_folder(folder)
}

/// Nothing to do: Windows exposes no equivalent of fsync on a directory. A name is kept by the
/// move that makes it (`move_file`, `MOVEFILE_WRITE_THROUGH`, which returns once it's on the disk),
/// of a file whose own bytes were flushed before (`sync_all`, `FlushFileBuffers`).
pub fn sync_dir(_: &Path) -> io::Result<()> {
    Ok(())
}

pub fn sync_file_system(_: &Path) -> io::Result<bool> {
    Ok(false)
}

/// A file's writes on its disk (a folder has nothing to flush here).
pub fn write_out(path: &Path, folder: bool) -> io::Result<()> {
    if folder {
        return Ok(());
    }
    open_for_sync(path)?.sync_all()
}

/// Nothing left to wait for, as with `sync_dir`.
pub fn settle_disks<'a>(paths: impl IntoIterator<Item = &'a Path>) -> io::Result<Vec<&'a Path>> {
    Ok(paths.into_iter().collect())
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    // Canonicalize the parent only. The leaf may be new or a reparse point to replace.
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing file name"))?;
    let parent = super::parent(path)?;
    let mut wide: Vec<_> = parent
        .canonicalize()?
        .join(name)
        .as_os_str()
        .encode_wide()
        .collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file name contains NUL",
        ));
    }
    wide.push(0);
    Ok(wide)
}

fn retry(extra: Option<u32>, mut operation: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match operation() {
            Err(error)
                if error.raw_os_error().is_some_and(|code| {
                    let code = code as u32;
                    matches!(
                        code,
                        ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_ACCESS_DENIED
                    ) || extra == Some(code)
                }) && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10))
            }
            result => return result,
        }
    }
}

pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let source = wide(from)?;
    let target = wide(to)?;
    // A live move saw INVALID_NAME while replacing a valid journal. Retry
    // within the same window as sharing errors once both paths are resolved.
    retry(Some(ERROR_INVALID_NAME), || {
        match move_file(&source, &target, MOVEFILE_REPLACE_EXISTING) {
            Err(error)
                if matches!(
                    error.raw_os_error().map(|code| code as u32),
                    Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED)
                ) =>
            {
                // Phase 0.4 established that a reader holding FILE_SHARE_DELETE
                // can stay on the old file using the POSIX rename flags. (Nothing there yet: it's
                // `from` that's held, and that's what is waited for and said.)
                match rename_open(from, to, &target) {
                    Err(missing) if missing.kind() == io::ErrorKind::NotFound && fs::symlink_metadata(to).is_err() => Err(error),
                    result => result,
                }
            }
            result => result,
        }
    })
}

/// Whether the file at `path` can be moved or replaced now: not while another program has it open
/// without allowing that.
pub fn movable(path: &Path) -> io::Result<()> {
    retry(None, || {
        OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .map(|_| ())
    })
}

fn rename_open(from: &Path, to: &Path, target: &[u16]) -> io::Result<()> {
    // Keep delete access to the old file until the rename. This respects a
    // reader that denied delete sharing, even on filesystems supporting POSIX rename.
    let _previous = OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(to)?;
    let file = OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(from)?;
    let name = &target[..target.len() - 1];
    let name_bytes = size_of_val(name);
    let bytes =
        size_of::<FILE_RENAME_INFO>().max(offset_of!(FILE_RENAME_INFO, FileName) + name_bytes);
    let mut buffer = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: the zeroed buffer has pointer alignment and room for the struct
    // and all UTF-16 filename bytes. The file and buffer live through the call.
    unsafe {
        (*info).Anonymous.Flags =
            FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
        (*info).FileNameLength = name_bytes as u32;
        ptr::copy_nonoverlapping(
            name.as_ptr(),
            info.cast::<u8>()
                .add(offset_of!(FILE_RENAME_INFO, FileName))
                .cast::<u16>(),
            name.len(),
        );
        if SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfoEx,
            info.cast(),
            bytes as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn move_file(from: &[u16], to: &[u16], options: u32) -> io::Result<()> {
    // SAFETY: both inputs came from wide(), which returns NUL-terminated paths.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), options | MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn publish_new(from: &Path, to: &Path) -> io::Result<()> {
    let from = wide(from)?;
    let to = wide(to)?;
    retry(None, || move_file(&from, &to, 0))
}

/// Windows' `publish_new` already moves the file into place, without a second name.
pub fn publish_new_alone(from: &Path, to: &Path) -> io::Result<()> {
    publish_new(from, to)
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    retry(None, || fs::remove_file(path))
}

pub fn directory_conflict(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_ALREADY_EXISTS | ERROR_DIR_NOT_EMPTY | ERROR_ACCESS_DENIED)
    )
}

pub fn open_for_sync(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).open(path)
}

pub fn directory_id_of(meta: &Metadata) -> Option<u64> {
    use std::time::UNIX_EPOCH;
    u64::try_from(
        meta.created()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos(),
    )
    .ok()
}

/// Remove the empty folder at `path` if `wanted` says so of it, and only that very folder: never
/// one made at the same path since. Says whether it went. Here the open folder is what's deleted,
/// whatever is at its path by then.
pub fn remove_dir_if(path: &Path, wanted: impl FnOnce(&Metadata) -> bool) -> io::Result<bool> {
    use windows_sys::Win32::{
        Foundation::{ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED},
        Storage::FileSystem::{
            FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
            FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FileDispositionInfoEx,
        },
    };
    let folder = OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let opened = folder.metadata()?;
    if !opened.is_dir() || !wanted(&opened) {
        return Ok(false);
    }
    // (POSIX semantics free the name at once, though another process still has the folder open.)
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    };
    // SAFETY: the folder is open with delete access, and info is the struct this class reads, of
    // the size given; both live through the call.
    let removed = unsafe {
        SetFileInformationByHandle(
            folder.as_raw_handle(),
            FileDispositionInfoEx,
            ptr::from_ref(&info).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    } != 0;
    if removed {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    drop(folder);
    match error.raw_os_error().map(|code| code as u32) {
        // A file system without it (FAT, some shares): by its path, as ever.
        Some(ERROR_INVALID_FUNCTION | ERROR_INVALID_PARAMETER | ERROR_NOT_SUPPORTED) => {
            fs::remove_dir(path)?;
            Ok(true)
        }
        _ => Err(error),
    }
}

pub fn file_stamp(path: &Path) -> io::Result<super::FileStamp> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    };

    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    opened_file_stamp(&file)
}

pub fn open_payload(path: &Path) -> io::Result<File> {
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    single_file(file)
}

fn open_payload_allowing_links(path: &Path) -> io::Result<File> {
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    single_file_allowing_links(file)
}

fn is_link_tag(attributes: u32, tag: u32) -> bool {
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    use windows_sys::Win32::System::SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK};
    attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && matches!(tag, IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_MOUNT_POINT)
}

fn handle_info(handle: &File) -> io::Result<windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_TAG_INFO> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TAG_INFO, FileAttributeTagInfo, GetFileInformationByHandleEx,
    };
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: the handle is live and info is valid writable storage for its metadata.
    if unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn handle_is_link(handle: &File) -> io::Result<bool> {
    let info = handle_info(handle)?;
    Ok(is_link_tag(info.FileAttributes, info.ReparseTag))
}

fn path_is_link(path: &Path, meta: &fs::Metadata) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES,
    };
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(false);
    }
    let handle = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    handle_is_link(&handle)
}

fn single_file(file: File) -> io::Result<File> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file is open and info is valid writable storage for its metadata.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !file.metadata()?.is_file()
        || info.nNumberOfLinks != 1
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Managed payload is not a regular file with one link",
        ));
    }
    Ok(file)
}

fn single_file_allowing_links(file: File) -> io::Result<File> {
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    let info = handle_info(&file)?;
    if !file.metadata()?.is_file() || info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Managed payload is not a regular file"));
    }
    Ok(file)
}

fn removal_file(file: File) -> io::Result<File> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file is open and info is valid writable storage for its metadata.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !file.metadata()?.is_file()
        || info.nNumberOfLinks != 1
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Managed payload is not a regular file with one link",
        ));
    }
    Ok(file)
}

pub fn opened_file_stamp(file: &File) -> io::Result<super::FileStamp> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_ID_INFO, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut times = FILE_BASIC_INFO::default();
    let mut id = FILE_ID_INFO::default();
    // SAFETY: file is live and each buffer is valid for the requested information class.
    unsafe {
        if GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut times).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        ) == 0
            || GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut id).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    // FILETIME counts 100ns intervals since 1601.
    let nanos = |ticks| (i128::from(ticks) - 116_444_736_000_000_000) * 100;
    Ok(super::FileStamp {
        device: id.VolumeSerialNumber,
        file: u128::from_le_bytes(id.FileId.Identifier),
        created_ns: Some(nanos(times.CreationTime)),
        modified_ns: nanos(times.LastWriteTime),
        changed_ns: nanos(times.ChangeTime),
        size: file.metadata()?.len(),
    })
}

pub fn remove_tree(path: &Path) -> io::Result<()> {
    // Readers of a SQLite transcript may briefly hold a file without delete
    // sharing. As for single-file retirement, retry within the platform's
    // bounded sharing-error window, including partially removed trees.
    retry(None, || remove_tree_once(path))
}

/// One attempt at it. (What's deleted is never followed through a link.)
pub fn remove_tree_once(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::FileTypeExt;

    let kind = fs::symlink_metadata(path)?.file_type();
    if kind.is_symlink_dir() {
        fs::remove_dir(path)
    } else if kind.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Nothing to do here: Windows deletes what's marked read-only as it is.
pub fn let_delete(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// How Node reads an error's kind: libuv takes ERROR_INVALID_NAME (a name too long, a bad
/// character) for one that isn't there.
pub fn node_error_kind(error: &io::Error) -> io::ErrorKind {
    if error.raw_os_error() == Some(123) {
        io::ErrorKind::NotFound
    } else {
        error.kind()
    }
}

/// The code Node gives an error (`error.code`), as libuv maps a Windows error code to it
/// (`uv_translate_sys_error`), for the errors reading a file meets.
pub fn node_error_code(error: &io::Error) -> Option<&'static str> {
    Some(match error.raw_os_error()? {
        2 | 3 | 123 => "ENOENT",            // file or path not found, invalid name
        5 => "EPERM",                       // ERROR_ACCESS_DENIED
        32 | 33 | 170 => "EBUSY",           // sharing, lock, busy
        1921 => "ELOOP",                    // ERROR_CANT_RESOLVE_FILENAME
        206 => "ENAMETOOLONG",              // ERROR_FILENAME_EXCED_RANGE
        4 => "EMFILE",
        8 | 14 => "ENOMEM",
        21 | 23 | 31 | 1117 => "EIO",       // not ready, CRC, general failure, device
        87 | 1004 => "EINVAL",
        _ => return None,
    })
}

/// libuv's message for the error libuv maps a Windows error code to (`uv_translate_sys_error`).
pub fn libuv_words(error: &std::io::Error) -> Option<&'static str> {
    Some(match error.raw_os_error()? {
        1921 => "too many symbolic links encountered", // ERROR_CANT_RESOLVE_FILENAME
        206 => "name too long",                        // ERROR_FILENAME_EXCED_RANGE
        32 | 33 | 170 => "resource busy or locked",    // sharing, lock, busy
        8 | 14 => "not enough memory",
        4 => "too many open files",
        121 => "connection timed out", // ERROR_SEM_TIMEOUT
        87 | 1004 => "invalid argument",
        21 | 23 | 31 | 1117 => "i/o error", // not ready, CRC, general failure, device
        50 => "operation not supported on socket",
        _ => return None,
    })
}

/// Windows takes `a` and `A` for the same.
pub fn capitals_matter(_: &Path) -> bool {
    false
}

pub fn disk_space(folder: &Path) -> io::Result<super::DiskSpace> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let path: Vec<_> = folder.as_os_str().encode_wide().chain([0]).collect();
    let (mut available, mut total) = (0, 0);
    // SAFETY: path is NUL-terminated and both outputs point to writable u64s. The last output
    // parameter is optional.
    let ok =
        unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut available, &mut total, ptr::null_mut()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(super::DiskSpace { available, total })
}

/// Keep the directory from being replaced while opening its child.
pub fn open_payload_in(folder: &Path, name: &str) -> io::Result<File> {
    if Path::new(name).file_name() != Some(name.as_ref()) || name.contains(':') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let _hold = hold_directory(folder)?;
    open_payload(&folder.join(name))
}

impl super::PinnedDirectory {
    pub fn entries(&self) -> io::Result<Vec<(std::ffi::OsString, super::EntryKind)>> {
        self.check()?;
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            let meta = fs::symlink_metadata(entry.path())?;
            let kind = if path_is_link(&entry.path(), &meta)? {
                super::EntryKind::Link
            } else if meta.is_dir() {
                super::EntryKind::Directory
            } else if meta.is_file() {
                super::EntryKind::File
            } else {
                super::EntryKind::Other
            };
            entries.push((entry.file_name(), kind));
        }
        Ok(entries)
    }

    pub fn open_dir(&self, name: &str) -> io::Result<Self> {
        self.check_child(name)?;
        Self::open(&self.path.join(name))
    }

    pub fn open_entry(&self, name: &str) -> io::Result<File> {
        self.check_child(name)?;
        open_payload(&self.path.join(name))
    }

    /// Open a direct child for reading where a hard-linked file is allowed.
    pub fn open_entry_allowing_links(&self, name: &str) -> io::Result<File> {
        self.check_child(name)?;
        open_payload_allowing_links(&self.path.join(name))
    }

    pub fn open_file(&self, name: &str) -> io::Result<File> {
        self.check_child(name)?;
        open_payload(&self.path.join(name))
    }

    pub fn remove_file(&self, name: &str) -> io::Result<()> {
        self.check_child(name)?;
        fs::remove_file(self.path.join(name))
    }

    /// Recheck the target after syncing the temporary file, just before publishing.
    pub fn publish_checked(
        &self, name: &str, bytes: &[u8], replace_existing: bool, _permissions: Option<u16>, check: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        use std::io::Write;
        self.check_child(name)?;
        let mut draft = tempfile::NamedTempFile::new_in(&self.path)?;
        draft.write_all(bytes)?;
        draft.as_file().sync_all()?;
        let draft = draft.into_temp_path();
        self.check()?;
        check()?;
        let target = self.path.join(name);
        if replace_existing {
            replace(&draft, &target)
        } else {
            publish_new(&draft, &target)
        }
    }
}

pub(super) fn hold_directory(path: &Path) -> io::Result<File> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let handle = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = handle.metadata()?;
    if !meta.is_dir() || handle_is_link(&handle)? {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(handle)
}

/// Keep each directory open without delete sharing so it cannot be replaced by
/// a junction while the exact entry beneath it is being removed.
pub fn remove_plain_beneath(anchor: &Path, relative: &Path, directory: bool) -> io::Result<()> {
    use std::path::Component;
    let mut path = anchor.to_owned();
    let mut held = Vec::new();
    let mut parts = relative.components().peekable();
    loop {
        let handle = hold_directory(&path)?;
        held.push(handle);
        let Some(Component::Normal(name)) = parts.next() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        path.push(name);
        if parts.peek().is_some() {
            continue;
        }
        let meta = fs::symlink_metadata(&path)?;
        if path_is_link(&path, &meta)? {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        return if directory && meta.is_dir() {
            // std's directory retirement does not follow symbolic links.
            fs::remove_dir_all(&path)
        } else if !directory && meta.is_file() {
            fs::remove_file(&path)
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        };
    }
}

/// Deny sharing and mark the verified handle itself for deletion. Keep every parent pinned.
pub fn remove_idle_file(
    anchor: &Path,
    relative: &Path,
    expected: &super::FileStamp,
) -> io::Result<bool> {
    remove_checked_file(anchor, relative, expected, 0, false, |_| Ok(true))
}

/// Verify the contents on the same exclusive handle marked for deletion.
pub fn remove_verified_file(
    anchor: &Path,
    relative: &Path,
    expected: &super::FileStamp,
    verify: impl FnOnce(&File) -> io::Result<bool>,
) -> io::Result<bool> {
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_DATA;
    remove_checked_file(anchor, relative, expected, FILE_READ_DATA, true, verify)
}

fn remove_checked_file(
    anchor: &Path,
    relative: &Path,
    expected: &super::FileStamp,
    access: u32,
    retryable: bool,
    verify: impl FnOnce(&File) -> io::Result<bool>,
) -> io::Result<bool> {
    use std::path::Component;
    use windows_sys::Win32::{
        Foundation::ERROR_SHARING_VIOLATION,
        Storage::FileSystem::{
            FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FileDispositionInfo,
        },
    };
    let mut path = anchor.to_owned();
    let mut held = Vec::new();
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        held.push(hold_directory(&path)?);
        path.push(name);
    }
    let file = match OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | access)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
            if retryable {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "The file is in use by another program.",
                ));
            }
            return Ok(false);
        }
        result => result?,
    };
    let file = removal_file(file)?;
    if &opened_file_stamp(&file)? != expected || !verify(&file)? {
        return Ok(false);
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the exclusive handle and its disposition are live through the call.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            ptr::from_ref(&info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
}
pub use publish_new as place_exclusive;

/// Keep the Internet zone mark on recovered downloads. Resolve both names
/// through the open handles and create the draft's alternate stream exclusively.
pub fn copy_download_origin(from: &File, to: &File) -> io::Result<()> {
    fn zone(file: &File) -> io::Result<std::path::PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
        let mut buffer = vec![0u16; 32768];
        // SAFETY: file stays open and the wide buffer has the supplied capacity.
        let n = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), buffer.as_mut_ptr(), buffer.len() as u32, 0) }
            as usize;
        if n == 0 || n >= buffer.len() {
            return Err(io::Error::last_os_error());
        }
        let mut name = std::ffi::OsString::from_wide(&buffer[..n]);
        name.push(":Zone.Identifier");
        Ok(name.into())
    }
    let mut input = match File::open(zone(from)?) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    let mut output = File::create_new(zone(to)?)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()
}
