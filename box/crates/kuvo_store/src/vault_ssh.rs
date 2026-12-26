//! Each agent gets a stable private socket name. Registrations carry its
//! process identity or an exact conversation, never a working directory.
use crate::files;
use kuvo_os::process::ProcessIdentity;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::{
    io,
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

#[cfg(unix)]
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

#[cfg(unix)]
pub fn path_supported(home: &Path) -> bool {
    socket_folder(home).as_os_str().as_bytes().len() + 22 <= kuvo_os::platform::SOCKET_PATH_LIMIT
}

#[cfg(unix)]
pub fn socket_name(note: &str) -> String {
    format!("{}.sock", &digest(note.as_bytes())[..16])
}

#[cfg(unix)]
pub fn socket(home: &Path, note: &str) -> PathBuf {
    socket_folder(home).join(socket_name(note))
}

// The resident and the holder independently derive the same pipe from
// this installation's private IPC key, the account SID and the registration.
#[cfg(windows)]
pub fn pipe(home: &Path, name: &str) -> io::Result<kuvo_os::ipc::Endpoint> {
    use kuvo_os::ipc::{Channel, Endpoint};
    let text = std::fs::read_to_string(home.join("run/socket.key"))?;
    let mut key = [0; 32];
    hex::decode_to_slice(text.trim(), &mut key)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid local socket key"))?;
    Endpoint::new(home, &key, Channel::VaultAgent(name.into()))
}

#[cfg(windows)]
pub fn path_supported(_: &Path) -> bool {
    // A pipe's name has a fixed length independent of the installation path.
    true
}

/// Registers before the agent starts. The resident watches these private
/// files and creates the listener. The path survives resident handover.
pub fn register(home: &Path, registration: &Registration) -> io::Result<PathBuf> {
    if !path_supported(home) { return Err(io::Error::other("Kuvo's run folder is too long for an SSH socket.")); }
    let name = registration.name()?;
    #[cfg(unix)]
    let path = socket(home, &name);
    #[cfg(windows)]
    let path = pipe(home, &name)?.path().to_owned();
    let file = notes(home).join(&name);
    let bytes = serde_json::to_vec(registration)?;
    if !std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file())
        || files::read(&file)?.as_deref() != Some(bytes.as_slice())
    {
        // An incomplete registration authorizes nobody. Only this live process uses it.
        files::private_folder(&notes(home))?;
        files::write_atomic_unflushed(&file, &bytes)?;
    }
    Ok(path)
}

pub fn retire(home: &Path, name: &str) {
    if !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        let _ = files::remove_file_synced(&notes(home).join(name));
        #[cfg(unix)]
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
    ready_within(home, socket, std::time::Duration::from_secs(2)).await;
}

/// The same, for as long as `limit`: whether the agent listens.
pub async fn ready_within(home: &Path, socket: &Path, limit: std::time::Duration) -> bool {
    if !files::read(&home.join("run/ssh-agents-ready"))
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<ProcessIdentity>(&bytes).ok())
        .is_some_and(|process| process.state() == kuvo_os::process::ProcessState::Live)
    {
        return false;
    }
    tokio::time::timeout(limit, async {
        loop {
            if listening(socket) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .is_ok()
}

#[cfg(unix)]
fn listening(socket: &Path) -> bool {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    std::fs::symlink_metadata(socket)
        .is_ok_and(|m| m.file_type().is_socket() && m.permissions().mode() & 0o777 == 0o600)
}

#[cfg(windows)]
fn listening(socket: &Path) -> bool {
    kuvo_os::windows::pipe_ready(socket)
}

/// Git for Windows otherwise defaults to its bundled Unix-socket client.
/// Respect an explicit GIT_SSH (and Git's higher priority sshCommand).
pub fn set_agent(env: &mut kuvo_os::platform::Environment, path: PathBuf) {
    env.insert("SSH_AUTH_SOCK".into(), path.into_os_string());
    #[cfg(windows)]
    if !env.keys().any(|key| key.eq_ignore_ascii_case("GIT_SSH"))
        && let Some(ssh) = native_ssh()
    {
        env.insert("GIT_SSH".into(), ssh.into_os_string());
    }
}

#[cfg(windows)]
pub fn native_ssh() -> Option<PathBuf> {
    let ssh = kuvo_os::windows::system_directory()
        .ok()?
        .join("OpenSSH")
        .join("ssh.exe");
    ssh.is_file().then_some(ssh)
}
