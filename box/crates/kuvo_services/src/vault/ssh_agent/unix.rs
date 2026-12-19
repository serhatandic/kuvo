use kuvo_store::vault_ssh;
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::net::UnixListener;

pub(super) struct Folder {
    path: PathBuf,
}
impl Folder {
    pub(super) fn new(home: &Path) -> io::Result<Self> {
        let path = vault_ssh::socket_folder(home);
        if path != home.join("run/ssh-agents") {
            private(
                path.parent()
                    .ok_or_else(|| io::Error::other("Missing SSH agent parent"))?,
            )?;
        }
        private(&path)?;
        for entry in fs::read_dir(&path)?.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_socket()) {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(Self { path })
    }

    pub(super) fn listen(&self, name: &str) -> io::Result<Socket> {
        let path = self.path.join(vault_ssh::socket_name(name));
        let random = crate::vault::crypto::random::<6>().map_err(io::Error::other)?;
        let temporary = self.path.join(format!(".{}", hex::encode(*random)));
        let listener = UnixListener::bind(&temporary)?;
        let install = (|| {
            fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
            let meta = fs::symlink_metadata(&temporary)?;
            fs::rename(&temporary, &path)?;
            Ok((meta.dev(), meta.ino()))
        })();
        match install {
            Ok(identity) => Ok(Socket {
                listener,
                path,
                identity,
            }),
            Err(error) => {
                let _ = fs::remove_file(temporary);
                Err(error)
            }
        }
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.path);
    }
}

fn private(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir()
        || Some(meta.uid()) != kuvo_os::platform::user_id()
        || meta.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH agents need a private socket folder.",
        ));
    }
    Ok(())
}

pub(super) struct Socket {
    listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
}
impl Drop for Socket {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path)
            .is_ok_and(|meta| (meta.dev(), meta.ino()) == self.identity)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Socket {
    pub(super) async fn accept(&mut self) -> io::Result<kuvo_os::ipc::LocalStream> {
        Ok(Box::new(self.listener.accept().await?.0))
    }
}
