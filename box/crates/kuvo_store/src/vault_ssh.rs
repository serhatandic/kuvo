//! Each agent gets a stable private socket name. Registrations carry its
//! process identity or an exact conversation, never a working directory.
use crate::files;
use kuvo_os::process::ProcessIdentity;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Registration {
    Holder {
        holder: String,
        process: ProcessIdentity,
        session: Option<String>,
    },
    Thread {
        holder: String,
        process: ProcessIdentity,
        session: String,
    },
    OpenCode {
        id: String,
        process: Option<ProcessIdentity>,
    },
    /// The box's own git, cloning a project the person asked for onto this computer. No
    /// conversation is behind it, so it signs only where a grant needs none (a key every bot may
    /// use as its own), while `process` (the box) runs and until the clone ends.
    Clone {
        id: String,
        process: ProcessIdentity,
    },
}

pub fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn holder_id(id: &str) -> bool {
    id.len() == 12
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn session_id(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|rest| {
        (1..=80).contains(&rest.len())
            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

impl Registration {
    pub fn name(&self) -> io::Result<String> {
        match self {
            Self::Holder {
                holder, session, ..
            } if holder_id(holder) && session.as_deref().is_none_or(session_id) => {
                Ok(format!("holder-{holder}"))
            }
            Self::Thread {
                holder, session, ..
            } if holder_id(holder) && session_id(session) => Ok(format!(
                "thread-{holder}-{}",
                &digest(session.as_bytes())[..24]
            )),
            Self::OpenCode { id, .. } if holder_id(id) => Ok(format!("opencode-{id}")),
            Self::Clone { id, .. } if holder_id(id) => Ok(format!("clone-{id}")),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid SSH agent registration",
            )),
        }
    }

    pub fn process(&self) -> Option<&ProcessIdentity> {
        match self {
            Self::Holder { process, .. } | Self::Thread { process, .. } | Self::Clone { process, .. } => Some(process),
            Self::OpenCode { process, .. } => process.as_ref(),
        }
    }
}

pub fn notes(home: &Path) -> PathBuf {
    home.join("run/ssh-for")
}

pub fn socket_folder(home: &Path) -> PathBuf {
    let own = home.join("run/ssh-agents");
    let fits = |path: &Path| {
        path.as_os_str().as_bytes().len() + 22 <= kuvo_os::platform::SOCKET_PATH_LIMIT
    };
    if !cfg!(target_os = "macos") || fits(&own) {
        return own;
    }
    // Unix's sun_path is short, especially on a Mac. This already-documented
    // Kuvo temporary directory is keyed by the actual installation and uid.
    Path::new("/private/tmp")
        .join(format!(
            "kuvo-ssh-{}",
            kuvo_os::platform::user_id().unwrap_or_default()
        ))
        .join(&digest(home.as_os_str().as_bytes())[..12])
}

pub fn path_supported(home: &Path) -> bool {
    socket_folder(home).as_os_str().as_bytes().len() + 22 <= kuvo_os::platform::SOCKET_PATH_LIMIT
}

pub fn socket_name(note: &str) -> String {
    format!("{}.sock", &digest(note.as_bytes())[..16])
}

pub fn socket(home: &Path, note: &str) -> PathBuf {
    socket_folder(home).join(socket_name(note))
}

/// Registers before the agent starts. The resident watches these private
/// files and creates the listener. The path survives resident handover.
pub fn register(home: &Path, registration: &Registration) -> io::Result<PathBuf> {
    if !path_supported(home) { return Err(io::Error::other("Kuvo's run folder is too long for an SSH socket.")); }
    let name = registration.name()?;
    let file = notes(home).join(&name);
    let bytes = serde_json::to_vec(registration)?;
    if !std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file())
        || files::read(&file)?.as_deref() != Some(bytes.as_slice())
    {
        files::write_secret(&file, &bytes)?;
    }
    Ok(socket(home, &name))
}

pub fn retire(home: &Path, name: &str) {
    if !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        let _ = files::remove_file_synced(&notes(home).join(name));
        let _ = files::remove_file_synced(&socket(home, name));
    }
}

/// Clean every registration that belongs to this holder, including any
/// thread whose socket was configured when starting or resuming it.
pub fn retire_holder(home: &Path, id: &str) {
    if !holder_id(id) {
        return;
    }
    retire(home, &format!("holder-{id}"));
    let prefix = format!("thread-{id}-");
    for name in files::list_of(&notes(home)) {
        if let Some(name) = name.to_str().filter(|name| name.starts_with(&prefix)) {
            retire(home, name);
        }
    }
}

/// If the vault resident is ready, wait briefly for it to receive the
/// registration. No wait when a holder is launched in isolation.
pub async fn ready(home: &Path, socket: &Path) {
    if !files::read(&home.join("run/ssh-agents-ready"))
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<ProcessIdentity>(&bytes).ok())
        .is_some_and(|process| process.state() == kuvo_os::process::ProcessState::Live)
    {
        return;
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        loop {
            if std::fs::symlink_metadata(socket)
                .is_ok_and(|m| m.file_type().is_socket() && m.permissions().mode() & 0o777 == 0o600)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await;
}
