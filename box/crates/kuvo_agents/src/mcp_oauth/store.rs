//! Where the box keeps your sign-ins to MCP servers on the web: one small interface, so the vault
//! can take them over once it works on every computer (#5099). Today a private file in the box's
//! own folder, `keys/mcp-oauth.json` (0600, written whole and atomically), by each sign-in's name
//! (`sign_ins::integration_id`).

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fmt, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// The registered client a sign-in was made with: refreshing needs it.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Client {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

/// One server's sign-in.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    /// The MCP server's address it was made for.
    pub server: String,
    /// Empty once the server turned it down for good (a refresh refused): signed in again, it's
    /// replaced.
    pub access: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<String>,
    /// When the access token runs out (ms), where the server said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<Client>,
    /// Where it's refreshed; found again from the server where unknown (one taken from OpenCode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint: Option<String>,
    /// The resource it was asked for (RFC 8707), asked again as it's refreshed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// When you signed in or it was last refreshed (ms).
    pub signed_at: u64,
    /// When OpenCode made the sign-in it was taken from (ms), for one taken from OpenCode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_open_code: Option<u64>,
}

impl Grant {
    pub fn usable(&self) -> bool {
        !self.access.is_empty()
    }
}

/// Never its tokens or client secret.
impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grant")
            .field("server", &self.server)
            .field("usable", &self.usable())
            .field("refreshes", &self.refresh.is_some())
            .field("expires", &self.expires)
            .field("signed_at", &self.signed_at)
            .field("from_open_code", &self.from_open_code)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").field("id", &self.id).field("secret", &self.secret.as_ref().map(|_| "…")).finish()
    }
}

/// Where sign-ins are kept.
pub trait SignInStore: Send + Sync + 'static {
    fn get(&self, integration: &str) -> io::Result<Option<Grant>>;
    fn put(&self, integration: &str, grant: &Grant) -> io::Result<()>;
    fn remove(&self, integration: &str) -> io::Result<()>;
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    version: u32,
    #[serde(default)]
    servers: BTreeMap<String, Grant>,
}

/// The box's private file.
pub struct FileStore {
    file: PathBuf,
    /// One change at a time: each rewrites the whole file.
    one: Mutex<()>,
}

pub const FILE: &str = "keys/mcp-oauth.json";

impl FileStore {
    pub fn new(home: &Path) -> Self {
        Self { file: home.join(FILE), one: Mutex::new(()) }
    }

    fn read(&self) -> io::Result<Kept> {
        match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Kept { version: 1, ..Kept::default() }),
            Err(error) => Err(error),
        }
    }

    fn change(&self, change: impl FnOnce(&mut BTreeMap<String, Grant>)) -> io::Result<()> {
        let _one = self.one.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut kept = self.read()?;
        change(&mut kept.servers);
        kept.version = 1;
        let bytes = serde_json::to_vec_pretty(&kept).map_err(io::Error::other)?;
        kuvo_store::files::write_secret(&self.file, &bytes)
    }
}

impl SignInStore for FileStore {
    fn get(&self, integration: &str) -> io::Result<Option<Grant>> {
        let _one = self.one.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.read()?.servers.remove(integration))
    }

    fn put(&self, integration: &str, grant: &Grant) -> io::Result<()> {
        self.change(|servers| {
            servers.insert(integration.to_owned(), grant.clone());
        })
    }

    fn remove(&self, integration: &str) -> io::Result<()> {
        if !self.file.exists() {
            return Ok(());
        }
        self.change(|servers| {
            servers.remove(integration);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_is_kept_privately_and_never_shown() {
        let home = tempfile::tempdir().unwrap();
        let store = FileStore::new(home.path());
        assert!(store.get("mcp_a").unwrap().is_none());
        let grant = Grant { server: "https://a.example/mcp".into(), access: "secret-access".into(), refresh: Some("secret-refresh".into()), client: Some(Client { id: "c".into(), secret: Some("secret-client".into()) }), signed_at: 1, ..Grant::default() };
        store.put("mcp_a", &grant).unwrap();
        assert_eq!(store.get("mcp_a").unwrap(), Some(grant.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(home.path().join(FILE)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let shown = format!("{grant:?} {:?}", grant.client);
        assert!(!shown.contains("secret-"), "{shown}");
        store.remove("mcp_a").unwrap();
        assert!(store.get("mcp_a").unwrap().is_none());
    }
}
