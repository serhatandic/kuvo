use super::*;
use rustix::fs::{FlockOperation, flock};
use std::{
    fs::{self, DirBuilder, File, Metadata, Permissions},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt, symlink},
};
use tokio::net::{UnixListener, UnixStream};

pub(super) struct Listener {
    listener: UnixListener,
    endpoint: Endpoint,
    #[cfg(target_os = "linux")]
    mounts: crate::watch::MountChanges,
    #[cfg(target_os = "linux")]
    folder: (u64, u64),
    inode: (u64, u64),
}

fn private(metadata: &Metadata) -> bool {
    metadata.uid() == rustix::process::getuid().as_raw() && metadata.mode() & 0o077 == 0
}

fn permission_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Kuvo local IPC requires a private socket and folder",
    )
}

fn check_socket(endpoint: &Endpoint) -> io::Result<Metadata> {
    let info = fs::symlink_metadata(&endpoint.path)?;
    let permitted = match endpoint.channel {
        Channel::Ssh | Channel::Keeper | Channel::VaultAgent(_) | Channel::Tools => private(&info),
        // COMPAT(2027-03-11): Legacy holders had the default umask, inside a mode-0700 directory.
        // Goes when no supported predecessor holder can remain running or be resumed.
        Channel::Holder(_) => info.uid() == rustix::process::getuid().as_raw(),
    };
    if !info.file_type().is_socket() || !permitted {
        return Err(permission_error());
    }
    Ok(info)
}

fn check_folder(path: &Path) -> io::Result<File> {
    let folder = File::open(path)?;
    let info = folder.metadata()?;
    if !info.is_dir() || !private(&info) {
        return Err(permission_error());
    }
    Ok(folder)
}

/// Unix's socket address is much shorter than a filesystem path. Keep the
/// actual socket (and a holder's records) in the box's private folder, but
/// reach long paths through a temporary, owner-only alias. The alias is needed
/// just for the bind or connect syscall, not for the lifetime of a socket.
/// Existing sockets at short paths keep exactly the same address.
fn socket_address(endpoint: &Endpoint) -> io::Result<(PathBuf, Option<tempfile::TempDir>)> {
    let path = &endpoint.path;
    let capacity = if cfg!(target_os = "macos") { 104 } else { 108 };
    if !matches!(endpoint.channel, Channel::Holder(_) | Channel::Tools)
        || path.as_os_str().as_encoded_bytes().len() < capacity
    {
        return Ok((path.clone(), None));
    }
    // TMPDIR can itself be under the long home. Use the short, system scratch
    // directory, with an owner-only random child from the start.
    let temporary = tempfile::Builder::new()
        .prefix("kuvo-holder-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    check_folder(temporary.path())?;
    let alias = temporary.path().join("s");
    symlink(path.parent().expect("validated socket filename"), &alias)?;
    Ok((
        alias.join(path.file_name().expect("validated socket filename")),
        Some(temporary),
    ))
}

pub(super) fn bind(endpoint: &Endpoint) -> io::Result<Listener> {
    let path = &endpoint.path;
    let parent = path.parent().expect("validated socket filename");
    // Arm before looking up the folder. A change during bind must count too.
    #[cfg(target_os = "linux")]
    let mounts = crate::watch::MountChanges::new();
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let folder = File::open(parent)?;
    let info = folder.metadata()?;
    if !info.is_dir() || info.uid() != rustix::process::getuid().as_raw() {
        return Err(permission_error());
    }
    if info.mode() & 0o077 != 0 {
        folder.set_permissions(Permissions::from_mode(0o700))?;
    }
    #[cfg(target_os = "linux")]
    let directory = (info.dev(), info.ino());
    // Serialize stale-socket recovery and unlinking among Rust listeners without a lock file.
    flock(&folder, FlockOperation::LockExclusive)?;
    let (address, _temporary) = socket_address(endpoint)?;
    match check_socket(endpoint) {
        Ok(_) => {
            let probe = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
            probe.set_nonblocking(true)?;
            match probe.connect(&socket2::SockAddr::unix(&address)?) {
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    fs::remove_file(path)?
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "local socket already has an owner",
                    ));
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    // The folder already prevents other users from reaching the socket. No process-wide umask.
    let listener = UnixListener::bind(&address)?;
    let info = fs::set_permissions(path, Permissions::from_mode(0o600))
        .and_then(|()| fs::symlink_metadata(path));
    match info {
        Ok(info) => Ok(Listener {
            listener,
            endpoint: endpoint.clone(),
            #[cfg(target_os = "linux")]
            mounts,
            #[cfg(target_os = "linux")]
            folder: directory,
            inode: (info.dev(), info.ino()),
        }),
        Err(error) => {
            let _ = fs::remove_file(path);
            Err(error)
        }
    }
}

pub(super) async fn connect(endpoint: &Endpoint) -> io::Result<LocalStream> {
    check_folder(endpoint.path.parent().expect("validated socket filename"))?;
    check_socket(endpoint)?;
    let (address, _temporary) = socket_address(endpoint)?;
    Ok(Box::new(UnixStream::connect(&address).await?))
}

impl Listener {
    pub(super) async fn accept(&mut self) -> io::Result<LocalStream> {
        #[cfg(not(target_os = "linux"))]
        return Ok(Box::new(self.listener.accept().await?.0));

        // Linux associates a pathname socket with the mounted inode. After
        // the temporary filesystem retires, the name can still be there but
        // every new connection gets ECONNREFUSED. Existing streams stay valid.
        #[cfg(target_os = "linux")]
        loop {
            tokio::select! {
                accepted = self.listener.accept() => return Ok(Box::new(accepted?.0)),
                () = self.mounts.changed() => {
                    let parent = self.endpoint.path.parent().expect("validated socket filename");
                    let folder = check_folder(parent)?.metadata()?;
                    if (folder.dev(), folder.ino()) != self.folder {
                        // Use the same private-folder, live-owner and stale-socket
                        // checks as at startup. Drop only unlinks our own inode.
                        *self = bind(&self.endpoint)?;
                    }
                }
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let Ok(folder) = check_folder(self.endpoint.path.parent().expect("validated socket filename"))
        else {
            return;
        };
        if flock(&folder, FlockOperation::LockExclusive).is_ok()
            && fs::symlink_metadata(&self.endpoint.path)
                .is_ok_and(|info| (info.dev(), info.ino()) == self.inode)
        {
            let _ = fs::remove_file(&self.endpoint.path);
        }
    }
}
