//! Materializing and opening files shared in a conversation. Run these blocking operations off
//! the UI thread, using the client for the conversation's computer.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use kuvo_box::shown_files::{FILE_MOST, ShownFile};
use kuvo_box::{BoxClient, Error};

mod cache;

#[derive(Debug)]
pub enum OpenShownError {
    Box(Error),
    Io(io::Error),
}

impl From<Error> for OpenShownError {
    fn from(error: Error) -> Self {
        Self::Box(error)
    }
}

impl From<io::Error> for OpenShownError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl std::fmt::Display for OpenShownError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Box(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for OpenShownError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Box(error) => Some(error),
            Self::Io(error) => Some(error),
        }
    }
}

/// Opens a local file in the default app, or reveals it if opening could run it. For a remote
/// file, reads the current bytes and source mode and materializes that version in the session cache.
pub fn open_shown_file(client: &BoxClient, shown: &ShownFile) -> Result<(), OpenShownError> {
    if client.here() {
        return open_path(there_to_open(client, shown)?, false);
    }

    let root = cache_root()?;
    let (bytes, executable) = client.file_for_open(&shown.uri)?;
    let (path, reveal) = {
        let _cache = cache::LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let prepared = materialize_download(&root, shown, &bytes, executable)?;
        cache::prune(&root, prepared.0.parent());
        prepared
    };
    open_path(&path, reveal)
}

/// A Library item opened in its default app: this Mac's own file where it's on this Mac, else its
/// bytes from the computer it's on (or the record's copy once it's gone), kept in the same cache as a
/// shown file's. What could run something is revealed, as for a shown file.
pub fn open_library_item(client: &BoxClient, item: &kuvo_box::library::LibraryItem) -> Result<(), OpenShownError> {
    let path = Path::new(&item.path);
    if client.here() && item.is_here() && path.is_file() {
        return open_path(path, false);
    }
    let root = cache_root()?;
    let bytes = client.library_file(item)?;
    let shown = ShownFile {
        id: item.id.clone(),
        uri: format!("library:{}", item.id),
        path: item.path.clone(),
        name: item.name.clone(),
        caption: None,
        kind: kuvo_box::shown_files::FileKind::Other,
        computer: item.computer.as_ref().map(|computer| computer.key.clone()),
        session: Some(item.session.clone().or_else(|| item.group.clone()).unwrap_or_else(|| "library".into())),
    };
    let (path, reveal) = {
        let _cache = cache::LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let prepared = materialize_download(&root, &shown, &bytes, Some(false))?;
        cache::prune(&root, prepared.0.parent());
        prepared
    };
    open_path(&path, reveal)
}

fn materialize_download(
    root: &Path,
    shown: &ShownFile,
    bytes: &[u8],
    executable: Option<bool>,
) -> io::Result<(PathBuf, bool)> {
    // Treat an unconfirmed source mode as potentially executable.
    Ok((cache::put(root, shown, bytes)?, executable != Some(false)))
}

/// Evict old and excess remote downloads during normal app startup.
pub fn prune_download_cache() {
    if let Ok(root) = cache_root() {
        let _cache = cache::LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        cache::prune(&root, None);
    }
}

/// Saves a copy to `dest`, replacing an existing destination only after the copy is complete.
pub fn save_copy(client: &BoxClient, shown: &ShownFile, dest: &Path) -> Result<(), OpenShownError> {
    if !client.here() {
        let (bytes, _) = client.file_bytes(&shown.uri, FILE_MOST)?;
        return Ok(write_received(&bytes, dest)?);
    }
    let path = local_path(shown)?;
    if !path.exists() {
        // (In a worktree that was put away: the box keeps its files, and stays without it.)
        let (bytes, _) = client.file_bytes(&shown.uri, FILE_MOST)?;
        return Ok(write_received(&bytes, dest)?);
    }
    if let (Ok(source), Ok(target)) = (path.canonicalize(), dest.canonicalize())
        && source == target
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The destination is the source file",
        )
        .into());
    }
    if !path.metadata().map_err(source_error)?.is_file() {
        return Err(Error::NotFound.into());
    }
    let mut source = open_for_read(path).map_err(source_error)?;
    if !source.metadata()?.is_file() {
        return Err(Error::NotFound.into());
    }
    #[cfg(target_os = "macos")]
    let quarantine = read_quarantine(&source)?;
    let mut copy = copy_at(dest)?;
    io::copy(&mut source, &mut copy)?;
    #[cfg(target_os = "macos")]
    if let Some(value) = quarantine {
        set_quarantine(copy.as_file(), &value)?;
    }
    copy.persist(dest).map_err(|error| error.error)?;
    Ok(())
}

/// Its path, once it's there: a file in a worktree that was put away comes back with it.
fn there_to_open<'a>(client: &BoxClient, shown: &'a ShownFile) -> Result<&'a Path, OpenShownError> {
    let path = local_path(shown)?;
    if !path.exists() {
        client.file_to_open(&shown.uri)?;
    }
    Ok(path)
}

fn local_path(shown: &ShownFile) -> io::Result<&Path> {
    let path = Path::new(&shown.path);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected an absolute file path",
        ))
    }
}

fn open_for_read(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path)
}

fn source_error(error: io::Error) -> OpenShownError {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Error::NotFound.into(),
        _ => error.into(),
    }
}

fn cache_root() -> io::Result<PathBuf> {
    let dir = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    // (Windows has no HOME of its own: the profile folder the box's home is in.)
    let home = if cfg!(windows) { kuvo_box::place::home_folder() } else { dir("HOME") }
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Home directory"))?;
    let demo_root = std::env::var("KUVO_DEMO_MACHINE_ROOT").ok();
    let names =
        kuvo_box::install::names_for(&std::env::current_exe()?, demo_root.as_deref(), &home)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "App cache directory"))?;
    let caches = if cfg!(target_os = "macos") {
        home.join("Library/Caches")
    } else if cfg!(windows) {
        // (Windows: kept inside Kuvo's own folder, gone with it.)
        return Ok(home.join(&names.root).join("desktop").join("shown-files"));
    } else if let Some(cache) = dir("XDG_CACHE_HOME") {
        cache
    } else {
        home.join(".cache")
    };
    Ok(caches.join(names.app_id).join("shown-files"))
}

fn copy_at(dest: &Path) -> io::Result<tempfile::NamedTempFile> {
    let parent = dest
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    tempfile::NamedTempFile::new_in(parent)
}

pub(crate) fn write_received(bytes: &[u8], dest: &Path) -> io::Result<()> {
    let mut copy = copy_at(dest)?;
    copy.write_all(bytes)?;
    #[cfg(target_os = "macos")]
    quarantine(copy.as_file())?;
    // (Marked before it's in place: it's never there without its mark.)
    #[cfg(windows)]
    mark_from_elsewhere(copy.path())?;
    copy.persist(dest).map_err(|error| error.error)?;
    Ok(())
}

/// Windows: marks `path` as from elsewhere (the Mark of the Web) where it isn't, as macOS's
/// quarantine marks it, so SmartScreen and Protected View look at it before it's opened.
#[cfg(windows)]
fn mark_from_elsewhere(path: &Path) -> io::Result<()> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    if std::fs::read(&stream).is_ok_and(|mark| !mark.is_empty()) {
        return Ok(());
    }
    std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n")
}

#[cfg(target_os = "macos")]
fn quarantine(file: &File) -> io::Result<()> {
    use std::time::{SystemTime, UNIX_EPOCH};

    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let value = format!("0081;{seconds:x};Kuvo;");
    set_quarantine(file, value.as_bytes())
}

#[cfg(target_os = "macos")]
fn read_quarantine(file: &File) -> io::Result<Option<Vec<u8>>> {
    use std::os::fd::AsRawFd;

    let get = |buffer: *mut libc::c_void, size| unsafe {
        libc::fgetxattr(
            file.as_raw_fd(),
            c"com.apple.quarantine".as_ptr(),
            buffer,
            size,
            0,
            0,
        )
    };
    let size = get(std::ptr::null_mut(), 0);
    if size < 0 {
        let error = io::Error::last_os_error();
        return if matches!(
            error.raw_os_error(),
            Some(libc::ENOATTR | libc::ENOTSUP | libc::EOPNOTSUPP)
        ) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let mut value = vec![0; size as usize];
    let read = get(value.as_mut_ptr().cast(), value.len());
    if read < 0 {
        return Err(io::Error::last_os_error());
    }
    if read != size {
        return Err(io::Error::other("Quarantine changed during copy"));
    }
    Ok(Some(value))
}

#[cfg(target_os = "macos")]
fn set_quarantine(file: &File, value: &[u8]) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    let result = unsafe {
        libc::fsetxattr(
            file.as_raw_fd(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn open_path(path: &Path, source_requires_reveal: bool) -> Result<(), OpenShownError> {
    let resolved = path.canonicalize().map_err(source_error)?;
    let metadata = resolved.metadata().map_err(source_error)?;
    let reveal =
        should_reveal(path, &resolved, &metadata, source_requires_reveal).map_err(source_error)?;
    if !reveal && !metadata.is_file() {
        return Err(Error::NotFound.into());
    }
    open_or_reveal(&resolved, reveal, &metadata)
}

fn should_reveal(
    path: &Path,
    resolved: &Path,
    metadata: &fs::Metadata,
    source_requires_reveal: bool,
) -> io::Result<bool> {
    if source_requires_reveal || runnable_extension(path) || runnable_extension(resolved) {
        return Ok(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 {
            return Ok(true);
        }
    }
    #[cfg(target_os = "macos")]
    if mac_runnable_type(resolved) {
        return Ok(true);
    }
    if !metadata.is_file() {
        return Ok(false);
    }
    // Detect native binaries and shebang scripts even when their name and permissions don't
    // indicate it (for example, a downloaded file has no executable bit).
    let mut head = [0; 4];
    open_for_read(resolved)?
        .take(4)
        .read_exact(&mut head)
        .or_else(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                Ok(())
            } else {
                Err(error)
            }
        })?;
    Ok(matches!(&head[..2], b"#!" | b"MZ")
        || matches!(
            &head,
            b"\x7fELF"
                | b"\xfe\xed\xfa\xce"
                | b"\xce\xfa\xed\xfe"
                | b"\xfe\xed\xfa\xcf"
                | b"\xcf\xfa\xed\xfe"
                | b"\xca\xfe\xba\xbe"
                | b"\xbe\xba\xfe\xca"
                | b"\xca\xfe\xba\xbf"
                | b"\xbf\xba\xfe\xca"
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand_in::{Replies, StandIn};
    use kuvo_box::shown_files::FileKind;

    /// Show in Folder and Open on Windows get the path Explorer takes, never the `\\?\` one a
    /// resolved path has (#5081: Explorer opened a default folder instead).
    #[test]
    fn explorer_gets_a_plain_path() {
        assert_eq!(plain_windows_path(Path::new(r"\\?\C:\Users\sam\report.pdf")), PathBuf::from(r"C:\Users\sam\report.pdf"));
        assert_eq!(plain_windows_path(Path::new(r"\\?\UNC\nas\share\a.txt")), PathBuf::from(r"\\nas\share\a.txt"));
        assert_eq!(plain_windows_path(Path::new(r"C:\plain.txt")), PathBuf::from(r"C:\plain.txt"));
    }

    fn reveal(path: &Path) -> bool {
        let resolved = path.canonicalize().unwrap();
        should_reveal(path, &resolved, &resolved.metadata().unwrap(), false).unwrap()
    }

    #[test]
    fn runnable_names_and_file_headers_are_revealed() {
        let folder = tempfile::tempdir().unwrap();
        let bundle = folder.path().join("Example.APP");
        fs::create_dir(&bundle).unwrap();
        assert!(reveal(&bundle));
        for (name, bytes) in [
            ("signed.DMG", b"disk".as_slice()),
            ("installer.pkg", b"package".as_slice()),
            ("run.sh", b"exit".as_slice()),
            ("build.PY", b"pass".as_slice()),
            ("link.webloc", b"link".as_slice()),
            ("setup", b"#!/usr/bin/env bash".as_slice()),
            ("short", b"#!".as_slice()),
            ("binary", b"\xcf\xfa\xed\xfe".as_slice()),
            ("data.bin", b"\x7fELF".as_slice()),
        ] {
            let file = folder.path().join(name);
            fs::write(&file, bytes).unwrap();
            assert!(reveal(&file), "{name}");
        }
        let document = folder.path().join("report.pdf");
        fs::write(&document, b"%PDF").unwrap();
        assert!(!reveal(&document));
    }

    #[cfg(unix)]
    #[test]
    fn execute_permissions_and_symlink_targets_are_checked() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let folder = tempfile::tempdir().unwrap();
        let executable = folder.path().join("test");
        fs::write(&executable, "").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(reveal(&executable));

        let script = folder.path().join("tool.command");
        fs::write(&script, "exit").unwrap();
        let link = folder.path().join("report.pdf");
        symlink(script, &link).unwrap();
        assert!(reveal(&link));
    }

    #[test]
    fn macos_launchable_data_and_xml_documents_are_revealed() {
        let folder = tempfile::tempdir().unwrap();
        for extension in [
            "term",
            "terminal",
            "command",
            "tool",
            "scpt",
            "scptd",
            "workflow",
            "wflow",
            "shortcut",
            "webloc",
            "inetloc",
            "fileloc",
            "url",
            "jar",
            "action",
            "caction",
            "definition",
            "jnlp",
            "configprofile",
            "mobileconfig",
            "dist",
            "distz",
            "vncloc",
            "mailloc",
            "afploc",
            "ftploc",
            "newsloc",
        ] {
            let path = folder.path().join(format!("file.{extension}"));
            fs::write(&path, "<plist/>").unwrap();
            assert!(reveal(&path), "{extension}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_remote_extensionless_script_uses_the_source_mode() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let shown = ShownFile {
            id: "file".into(),
            uri: "file:///launch".into(),
            path: "/launch".into(),
            name: "launch".into(),
            caption: None,
            kind: FileKind::Other,
            computer: Some("remote".into()),
            session: Some("ses_1".into()),
        };
        for (mode, expected) in [(Some(false), false), (Some(true), true), (None, true)] {
            let (path, source_requires_reveal) =
                materialize_download(folder.path(), &shown, b"echo launch\n", mode).unwrap();
            let metadata = path.metadata().unwrap();
            assert_eq!(metadata.permissions().mode() & 0o111, 0);
            assert_eq!(
                should_reveal(&path, &path, &metadata, source_requires_reveal).unwrap(),
                expected
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn saving_a_local_copy_preserves_its_quarantine_attribute() {
        use std::os::fd::AsRawFd;

        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source.pdf");
        let dest = folder.path().join("copy.pdf");
        fs::write(&source, b"%PDF").unwrap();
        let source_file = File::open(&source).unwrap();
        set_quarantine(&source_file, b"0083;65abc123;Safari;").unwrap();
        let attribute = |file: &File| {
            let mut value = [0u8; 256];
            let read = unsafe {
                libc::fgetxattr(
                    file.as_raw_fd(),
                    c"com.apple.quarantine".as_ptr(),
                    value.as_mut_ptr().cast(),
                    value.len(),
                    0,
                    0,
                )
            };
            assert!(read > 0, "{}", io::Error::last_os_error());
            value[..read as usize].to_vec()
        };
        let shown = ShownFile {
            id: "file".into(),
            uri: kuvo_box::pictures::file_uri(source.to_str().unwrap()),
            path: source.to_str().unwrap().into(),
            name: "source.pdf".into(),
            caption: None,
            kind: FileKind::Pdf,
            computer: None,
            session: None,
        };
        let client = BoxClient::new(StandIn::new(Replies::Never));
        save_copy(&client, &shown, &dest).unwrap();
        assert_eq!(
            attribute(&File::open(dest).unwrap()),
            attribute(&source_file)
        );
    }

    #[test]
    fn save_copy_uses_the_conversations_box_and_leaves_existing_files_on_failure() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source.pdf");
        let dest = folder.path().join("copy.pdf");
        let path = source.to_str().unwrap();
        let shown = ShownFile {
            id: "file".into(),
            uri: kuvo_box::pictures::file_uri(path),
            path: path.into(),
            name: "source.pdf".into(),
            caption: None,
            kind: FileKind::Pdf,
            computer: None,
            session: None,
        };
        let stand_in = StandIn::new(Replies::Never);
        let client = BoxClient::new(stand_in.clone());
        fs::write(&source, "local").unwrap();
        assert!(
            matches!(save_copy(&client, &shown, &source), Err(OpenShownError::Io(error))
            if error.kind() == io::ErrorKind::InvalidInput)
        );
        save_copy(&client, &shown, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"local");

        stand_in.set_elsewhere(true);
        assert!(matches!(
            save_copy(&client, &shown, &dest),
            Err(OpenShownError::Box(Error::NotFound))
        ));
        assert_eq!(fs::read(&dest).unwrap(), b"local");
        // (The stand-in keeps its files by their address's path: `/C:/…` for a PC's.)
        let there = if cfg!(windows) { format!("/{}", path.replace('\\', "/")) } else { path.to_owned() };
        stand_in.put_file(&there, b"remote".to_vec());
        assert_eq!(client.file_info(&shown.uri).unwrap().kind, FileKind::Pdf);
        save_copy(&client, &shown, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"remote");
        assert_eq!(fs::read(&source).unwrap(), b"local");
    }

    #[test]
    fn a_file_in_a_worktree_put_away_is_asked_for_before_its_opened_and_saved_from_whats_kept() {
        let folder = tempfile::tempdir().unwrap();
        let (source, dest) = (folder.path().join("notes.txt"), folder.path().join("copy.txt"));
        let path = source.to_str().unwrap();
        let shown = ShownFile {
            id: "file".into(),
            uri: kuvo_box::pictures::file_uri(path),
            path: path.into(),
            name: "notes.txt".into(),
            caption: None,
            kind: FileKind::Text,
            computer: None,
            session: None,
        };
        let stand_in = StandIn::new(Replies::Never);
        let client = BoxClient::new(stand_in.clone());
        let asked = |stand_in: &StandIn| stand_in.seen().iter().filter(|seen| seen.path.contains("open=1")).count();
        // Gone for good: said as that.
        assert!(matches!(there_to_open(&client, &shown), Err(OpenShownError::Box(Error::NotFound))));
        assert_eq!(asked(&stand_in), 1);
        // Kept by the box: saved from there, without bringing the worktree back.
        let kept = if cfg!(windows) { format!("/{}", path.replace('\\', "/")) } else { path.to_owned() };
        stand_in.put_file(&kept, b"kept".to_vec());
        save_copy(&client, &shown, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"kept");
        assert_eq!(asked(&stand_in), 1);
        // Opened: asked for first, and only when it isn't there.
        assert_eq!(there_to_open(&client, &shown).unwrap(), source);
        assert_eq!(asked(&stand_in), 2);
        fs::write(&source, "back").unwrap();
        assert_eq!(there_to_open(&client, &shown).unwrap(), source);
        assert_eq!(asked(&stand_in), 2);
    }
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

#[cfg(target_os = "macos")]
fn mac_runnable_type(path: &Path) -> bool {
    use objc2_foundation::{NSArray, NSString, NSURL, NSURLContentTypeKey};
    use objc2_uniform_type_identifiers::*;

    let Some(path) = path.to_str() else {
        return false;
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let key = unsafe { NSURLContentTypeKey };
    let Some(kind) = url
        .resourceValuesForKeys_error(&NSArray::from_slice(&[key]))
        .ok()
        .and_then(|values| values.objectForKey(key))
        .and_then(|value| value.downcast::<UTType>().ok())
    else {
        return false;
    };
    // A few launchable types are declared as data, property lists, or plug-ins. Finder aliases
    // and other script or app types can be recognized by their conformance.
    if matches!(
        kind.identifier().to_string().as_str(),
        "com.apple.terminal.session"
            | "com.apple.terminal.settings"
            | "com.apple.automator-workflow"
            | "com.apple.automator-action"
            | "com.apple.automator-conversion-action"
            | "com.apple.automator-type-definition"
            | "com.apple.shortcut"
            | "com.apple.shortcuts.workflow-file"
            | "com.apple.configprofile"
            | "com.apple.mobileconfig"
            | "com.apple.installer-distribution-package"
            | "com.apple.installer-package-archive"
            | "com.sun.java-web-start"
    ) {
        return true;
    }
    unsafe {
        [
            UTTypeExecutable,
            UTTypeScript,
            UTTypeApplication,
            UTTypeBundle,
            UTTypeDiskImage,
            UTTypeInternetLocation,
            UTTypeInternetShortcut,
            UTTypeAliasFile,
        ]
        .iter()
        .any(|runnable| kind.conformsToType(runnable))
    }
}

fn open_or_reveal(
    path: &Path,
    reveal: bool,
    metadata: &fs::Metadata,
) -> Result<(), OpenShownError> {
    #[cfg(target_os = "macos")]
    let status = {
        use std::os::unix::fs::MetadataExt;

        let mut command = std::process::Command::new("/usr/bin/open");
        if reveal {
            command.arg("-R");
        } else {
            // Bind the launch to the default application. Asking open to choose the application
            // itself could launch the shared path if it were replaced with an app in between.
            let app = default_application(path)?;
            let now = path.symlink_metadata().map_err(source_error)?;
            if !now.is_file() || (now.dev(), now.ino()) != (metadata.dev(), metadata.ino()) {
                return Err(io::Error::other("The file changed before it could be opened").into());
            }
            command.arg("-a").arg(app);
        }
        command.arg(path).status()?
    };
    #[cfg(target_os = "linux")]
    let status = {
        let _ = metadata;
        let target = if reveal {
            path.parent().unwrap_or(path)
        } else {
            path
        };
        std::process::Command::new("xdg-open")
            .arg(target)
            .status()?
    };
    // Windows: revealed by Explorer, the file selected in its folder; opened as Explorer opens
    // it, in its type's default app (never one that runs: those are revealed instead).
    #[cfg(windows)]
    {
        let _ = metadata;
        // (A resolved path is `\\?\C:\…`, which neither Explorer nor the shell takes.)
        let path = plain_windows_path(path);
        return if reveal { reveal_in_explorer(&path) } else { open_with_default_app(&path) };
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("File opener exited with {status}")).into())
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (path, reveal, metadata);
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }
}

/// Explorer, its window on the folder with `path` selected. (Explorer's exit code says nothing:
/// it's 1 when it opened, too.)
#[cfg(windows)]
fn reveal_in_explorer(path: &Path) -> Result<(), OpenShownError> {
    use std::os::windows::process::CommandExt as _;
    let path = path.to_str().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
    // (A path can't hold a quote on Windows, so quoted as one argument it's read whole.)
    std::process::Command::new(windows_tool("explorer.exe")).raw_arg(format!("/select,\"{path}\"")).spawn()?;
    Ok(())
}

/// Opens `path` in the app its type is opened with, as a double click in Explorer would.
#[cfg(windows)]
fn open_with_default_app(path: &Path) -> Result<(), OpenShownError> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |text: &std::ffi::OsStr| text.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, file) = (wide("open".as_ref()), wide(path.as_os_str()));
    // SAFETY: both strings end in a NUL and outlive the call; no parameters or folder are given.
    let done = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
    // (Above 32 is done; at or below, its error.)
    if done as isize > 32 { Ok(()) } else { Err(io::Error::other(format!("Windows couldn’t open it (error {})", done as isize)).into()) }
}

#[cfg_attr(not(windows), allow(dead_code))]
/// `path` as Explorer and the shell take it: without the `\\?\` a resolved path starts with
/// (`\\?\UNC\server\share` is `\\server\share`).
fn plain_windows_path(path: &Path) -> PathBuf {
    let said = path.to_string_lossy();
    match said.strip_prefix(r"\\?\UNC\") {
        Some(share) => PathBuf::from(format!(r"\\{share}")),
        None => PathBuf::from(said.strip_prefix(r"\\?\").unwrap_or(&said)),
    }
}

/// A program of Windows' own, by its full path (never one a folder on PATH could stand in for).
#[cfg(windows)]
fn windows_tool(name: &str) -> PathBuf {
    let windows = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    windows.join(name)
}

#[cfg(target_os = "macos")]
fn default_application(path: &Path) -> io::Result<PathBuf> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};

    let path = path.to_str().ok_or(io::ErrorKind::InvalidData)?;
    let app = objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url)?;
        app.path().map(|name| PathBuf::from(name.to_string()))
    });
    app.filter(|app| app.is_absolute() && app != Path::new(path))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Default application"))
}
