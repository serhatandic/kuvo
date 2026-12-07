use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_os::platform::Environment;
use kuvo_wire::keys::encode;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{SETTINGS, host_keys, no_redirected_path, portable_key, renews_itself};
use crate::{model::safe_token, storage::Files};

pub(crate) const MISSING: &str =
    "Some selected sign-ins or keys are no longer available. Open the checklist again.";
pub(crate) const MAX_BYTES: usize = 512 * 1024;

pub(crate) struct Prepared {
    pub digest: String,
    pub seed: Vec<u8>,
}

pub(crate) enum Consent {
    None,
    Selected(Prepared),
    Kept(String),
}

impl Consent {
    pub fn digest(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Selected(value) => Some(&value.digest),
            Self::Kept(digest) => Some(digest),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Selection(Vec<String>);

impl Selection {
    pub fn read(given: Option<Value>) -> Option<Self> {
        let Some(given) = given else {
            return Some(Self::default());
        };
        let entries = given.as_array().filter(|items| items.len() <= 300)?;
        let mut seen = HashSet::new();
        let mut ids = Vec::with_capacity(entries.len());
        for entry in entries {
            let id = entry.as_str().filter(|id| safe_token(id, 43, 43))?;
            if seen.insert(id) {
                ids.push(id.to_owned());
            }
        }
        Some(Self(ids))
    }

    pub fn empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn ids(&self) -> &[String] {
        &self.0
    }

    pub fn digest(&self) -> String {
        digest(&self.0)
    }

    pub(crate) fn ssh_hash(&self) -> [u8; 32] {
        let mut ids = self.0.clone();
        ids.sort_unstable();
        kuvo_wire::json::digest(&json!(ids))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    Key,
    SignIn,
}

/// A refused selection: the status and the message the route answers.
type Refused = (u16, &'static str);

#[derive(Serialize)]
struct Item<'a> {
    id: &'a str,
    kind: Kind,
    label: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    integration: Option<&'a str>,
    checked: bool,
}

struct Key {
    id: String,
    name: String,
}

struct SignIn {
    id: String,
    integration: String,
    label: String,
    value: Value,
}

#[derive(Default)]
struct Accounts {
    portable: Vec<SignIn>,
    renewing: usize,
}

pub(crate) struct Inventory {
    keys: Option<Vec<Key>>,
    accounts: Option<Accounts>,
}

impl Inventory {
    pub async fn read(files: &Files) -> Self {
        let keys = safe_key_names(files).ok();
        let accounts = opencode_accounts(files).await;
        Self { keys, accounts }
    }

    pub fn checklist(&self) -> Value {
        let accounts = self.accounts.as_ref();
        let sign_ins = accounts.into_iter().flat_map(|accounts| &accounts.portable);
        let keys = self.keys.iter().flatten();
        let items: Vec<_> = sign_ins
            .map(|item| Item {
                id: &item.id,
                kind: Kind::SignIn,
                label: if item.label.is_empty() {
                    &item.integration
                } else {
                    &item.label
                },
                integration: Some(&item.integration),
                checked: true,
            })
            .chain(keys.map(|key| Item {
                id: &key.id,
                kind: Kind::Key,
                label: &key.name,
                integration: None,
                checked: true,
            }))
            .collect();
        let unavailable: Vec<_> = [
            (self.keys.is_none(), "keys"),
            (accounts.is_none(), "sign-ins"),
        ]
        .into_iter()
        .filter_map(|(missing, source)| missing.then_some(source))
        .collect();
        json!({"items": items, "renewing": accounts.map_or(0, |list| list.renewing), "unavailable": unavailable})
    }

    pub fn capture(
        self,
        files: &Files,
        selection: &Selection,
    ) -> Result<Vec<u8>, (u16, &'static str)> {
        let (keys, credentials) = self.selected(files, selection)?;
        let integrations = configured_integrations(files, &keys);
        encode_seed(
            json!({"formatVersion": 1, "keys": keys, "credentials": credentials, "integrations": integrations}),
        )
    }

    fn selected(
        self,
        files: &Files,
        selection: &Selection,
    ) -> Result<(Map<String, Value>, Vec<Value>), Refused> {
        let unavailable = self.keys.is_none() || self.accounts.is_none();
        let mut keys = Map::new();
        let mut credentials = Vec::new();
        for key in self
            .keys
            .into_iter()
            .flatten()
            .filter(|key| selection.0.contains(&key.id))
        {
            let path = files.path("box/keys").join(&key.name);
            let read = || -> io::Result<String> {
                let metadata = path.symlink_metadata()?;
                if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
                    return Err(io::Error::other("key has invalid size or path"));
                }
                fs::read_to_string(path)
            };
            match read() {
                Ok(value) if !value.is_empty() => {
                    keys.insert(key.name, json!(value));
                }
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(_) => return Err((503, MISSING)),
            }
        }
        for item in self
            .accounts
            .into_iter()
            .flat_map(|list| list.portable)
            .filter(|item| selection.0.contains(&item.id))
        {
            credentials.push(json!({"integrationID": item.integration, "label": item.label, "value": item.value}));
        }
        if credentials.len() + keys.len() < selection.0.len() {
            return Err((if unavailable { 503 } else { 409 }, MISSING));
        }
        Ok((keys, credentials))
    }
}

fn encode_seed(seed: Value) -> Result<Vec<u8>, (u16, &'static str)> {
    let seed = serde_json::to_vec(&seed).expect("credential seed serializes");
    if seed.len() > MAX_BYTES {
        return Err((409, "The selected sign-ins and keys are too large to copy."));
    }
    Ok(seed)
}

pub(crate) struct SshSeed {
    pub settings: Vec<u8>,
    pub sign_ins: Vec<u8>,
    pub renewing: usize,
}

pub(crate) async fn capture_ssh(
    files: &Files,
    selection: &Selection,
) -> Result<SshSeed, (u16, &'static str)> {
    let (keys, credentials, renewing) = if selection.empty() {
        (Map::new(), Vec::new(), 0)
    } else {
        let inventory = Inventory::read(files).await;
        let renewing = inventory
            .accounts
            .as_ref()
            .map_or(0, |accounts| accounts.renewing);
        let (keys, credentials) = inventory.selected(files, selection)?;
        (keys, credentials, renewing)
    };
    let (settings, integrations) = starting_settings(files, &keys);
    let settings = encode_seed(
        json!({"formatVersion": 1, "settings": settings, "keys": keys, "integrations": integrations, "openCodeSignIns": !credentials.is_empty()}),
    )?;
    let sign_ins = encode_seed(json!({"formatVersion": 1, "credentials": credentials}))?;
    Ok(SshSeed {
        settings,
        sign_ins,
        renewing,
    })
}

fn safe_key_names(files: &Files) -> io::Result<Vec<Key>> {
    if host_keys(files) {
        return Err(io::Error::other("keys require the host store"));
    }
    no_redirected_path(&files.path("box"))?;
    no_redirected_path(&files.path("box/keys"))?;
    let mut names = files.names("box/keys").map_err(io::Error::other)?;
    names.sort_unstable();
    Ok(names
        .into_iter()
        .filter(|name| portable_key(name))
        .take(200)
        .map(|name| Key {
            id: digest(["key", name.as_str()]),
            name,
        })
        .collect())
}

/// The sign-ins in the computer's own OpenCode: the store it shares with the terminal. `None`
/// when it can't be read; no database yet is no sign-ins.
async fn opencode_accounts(files: &Files) -> Option<Accounts> {
    let home = files.root().to_owned();
    let env = std::env::vars_os().collect();
    tokio::task::spawn_blocking(move || read_accounts(&opencode_database(&home, &env)?))
        .await
        .ok()?
}

/// Where the computer's own OpenCode keeps its sign-ins: the database recorded when Kuvo's
/// OpenCode moved to it, or else where that OpenCode keeps it. Never Kuvo's retired copy.
fn opencode_database(home: &Path, env: &Environment) -> Option<PathBuf> {
    match kuvo_store::home::read_native_opencode(home) {
        Ok(Some(native)) => Some(native.database),
        Ok(None) => kuvo_store::opencode::native_database(home, env).ok(),
        // An unreadable record never falls back to another store.
        Err(_) => None,
    }
}

/// One of the store's rows: its ID, integration, label, value and sign-in method.
type Row = [Option<String>; 5];

fn read_accounts(database: &Path) -> Option<Accounts> {
    match database.try_exists() {
        Ok(true) => (),
        Ok(false) => return Some(Accounts::default()),
        Err(_) => return None,
    }
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = rusqlite::Connection::open_with_flags(database, flags).ok()?;
    connection.busy_timeout(Duration::from_secs(2)).ok()?;
    let mut query = connection
        .prepare(
            "SELECT id, integration_id, label, value, method_id FROM credential \
             WHERE active = 1 AND integration_id IS NOT NULL ORDER BY time_created, id",
        )
        .ok()?;
    // A row that doesn't fit is passed over, not taken as the whole store unreadable.
    let text = |row: &rusqlite::Row, at| row.get::<_, Option<String>>(at).ok().flatten();
    let rows = query
        .query_map([], |row| Ok::<Row, _>(std::array::from_fn(|at| text(row, at))))
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let mut result = Accounts::default();
    for [row, integration, label, value, method] in rows {
        let (Some(row), Some(integration), Some(value)) = (row, integration, value) else {
            continue;
        };
        // An MCP server's sign-in belongs to its integration, not to a provider.
        if integration.starts_with("mcp_") || !safe_integration(&integration) {
            continue;
        }
        let value = serde_json::from_str::<Value>(&value).unwrap_or_default();
        if !portable(&integration, &value, method.as_deref()) {
            result.renewing += 1;
        } else if result.portable.len() < 100 {
            result.portable.push(SignIn {
                id: digest(["sign-in", integration.as_str(), row.as_str()]),
                integration,
                label: label.unwrap_or_default(),
                value,
            });
        }
    }
    Some(result)
}

/// Only what stays valid on two computers at once travels: a provider's API key, and GitHub
/// Copilot's token, which doesn't rotate. A sign-in that renews itself would sign the other
/// computer out on its next refresh, and a connection to another tool's sign-in (Claude Code,
/// Codex) belongs to that tool; each computer signs in to those itself.
fn portable(integration: &str, value: &Value, method: Option<&str>) -> bool {
    let text = |name: &str| value[name].as_str().is_some_and(|text| !text.is_empty());
    let shared = [method, value["methodID"].as_str()]
        .into_iter()
        .flatten()
        .any(|method| method.contains("sharing") || method.contains("external"));
    !shared
        && !renews_itself(integration, value)
        && match value["type"].as_str().unwrap_or_default() {
            "key" | "api" => text("key"),
            "oauth" => integration == "github-copilot" && text("refresh"),
            _ => false,
        }
}

fn safe_integration(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn list(value: &Value) -> &[Value] {
    value["data"]
        .as_array()
        .or_else(|| value.as_array())
        .map_or(&[], Vec::as_slice)
}

fn starting_settings(
    files: &Files,
    selected: &Map<String, Value>,
) -> (Map<String, Value>, Vec<Value>) {
    let original = files
        .read::<Value>(SETTINGS)
        .ok()
        .flatten()
        .unwrap_or_default();
    let mut settings = Map::new();
    if let Some(model) = original["model"].as_str().filter(|model| safe_model(model)) {
        settings.insert("model".into(), json!(model));
    }
    let servers = configured_servers(&original);
    let mcp_catalog = files
        .read_carried::<Value>("mcp-catalog.json")
        .ok()
        .flatten()
        .unwrap_or_default();
    let mac_only = list(&mcp_catalog["macOnly"]);
    let mut kept: Map<String, Value> = servers
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| !mac_only.iter().any(|entry| entry.as_str() == Some(name)))
        .filter_map(|(name, entry)| {
            local_server(entry, selected).map(|config| (name.clone(), config))
        })
        .collect();
    let mut integrations = Vec::new();
    for entry in selected_integrations(files, selected) {
        let Some(id) = entry["id"].as_str() else {
            continue;
        };
        if !servers[id].is_object() {
            continue;
        }
        let disabled = servers[id]["disabled"] == true;
        if !kept.contains_key(id)
            && let Some(mut config) = entry["settings"].as_object().cloned()
        {
            if disabled {
                config.insert("disabled".into(), json!(true));
            }
            kept.insert(id.into(), Value::Object(config));
        }
        if kept.contains_key(id) {
            integrations.push(if disabled {
                json!({"id": id, "disabled": true})
            } else {
                json!({"id": id})
            });
        }
    }
    if !kept.is_empty() {
        settings.insert("mcp".into(), Value::Object(kept));
    }
    (settings, integrations)
}

fn safe_model(model: &str) -> bool {
    fn name(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)
    }
    model.split_once('/').is_some_and(|(provider, model)| {
        !provider.is_empty()
            && provider.bytes().all(name)
            && (1..=150).contains(&model.len())
            && model.bytes().all(|byte| name(byte) || byte == b':')
    })
}

fn local_server(entry: &Value, selected: &Map<String, Value>) -> Option<Value> {
    let command = entry["command"]
        .as_array()
        .filter(|command| command.len() == 1)?;
    if entry["type"] != "local"
        || !command[0].as_str().is_some_and(|name| {
            (1..=100).contains(&name.len())
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        })
    {
        return None;
    }
    let environment = entry["environment"]
        .as_object()
        .filter(|env| !env.is_empty())?;
    let env: Option<Map<String, Value>> = environment
        .iter()
        .map(|(name, text)| {
            let name_ok = (1..=100).contains(&name.len())
                && name.as_bytes()[0].is_ascii_uppercase()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_');
            let reference = text.as_str()?.strip_prefix("{file:")?.strip_suffix('}')?;
            let (folder, key) = reference.rsplit_once('/')?;
            (name_ok && !folder.contains(['{', '}']) && selected.contains_key(key)).then(|| {
                (
                    name.clone(),
                    json!(format!("{{file:~/.kuvo-code/box/keys/{key}}}")),
                )
            })
        })
        .collect();
    let mut config = json!({"type": "local", "command": command, "environment": env?});
    if entry["disabled"] == true {
        config["disabled"] = json!(true);
    }
    Some(config)
}

fn configured_servers(settings: &Value) -> &Value {
    let mcp = &settings["mcp"];
    if mcp["servers"].is_object() {
        &mcp["servers"]
    } else {
        mcp
    }
}

fn configured_integrations(files: &Files, keys: &Map<String, Value>) -> Vec<Value> {
    let settings = files
        .read::<Value>(SETTINGS)
        .ok()
        .flatten()
        .unwrap_or_default();
    let configured = configured_servers(&settings);
    selected_integrations(files, keys)
        .into_iter()
        .filter_map(|entry| {
            let id = entry["id"].as_str()?;
            let saved = configured[id].as_object()?;
            Some(if saved.get("disabled") == Some(&Value::Bool(true)) {
                json!({"id": id, "disabled": true})
            } else {
                json!({"id": id})
            })
        })
        .collect()
}

fn selected_integrations(files: &Files, keys: &Map<String, Value>) -> Vec<Value> {
    let catalog = files
        .read_carried::<Value>("integrations.json")
        .ok()
        .flatten()
        .unwrap_or_default();
    catalog["integrations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let vars = entry["variables"]
                .as_object()
                .filter(|vars| !vars.is_empty())?;
            if entry["macOnly"] == true
                || !vars
                    .values()
                    .all(|value| value.as_str().is_some_and(|key| keys.contains_key(key)))
            {
                return None;
            }
            Some(entry.clone())
        })
        .collect()
}

fn digest<T: Serialize>(value: T) -> String {
    encode(&Sha256::digest(
        serde_json::to_vec(&value).expect("selection ID serializes"),
    ))
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    const SCHEMA: &str = "CREATE TABLE credential (id text PRIMARY KEY, integration_id text, \
        label text NOT NULL, value text NOT NULL, connector_id text, method_id text, \
        active integer, time_created integer NOT NULL, time_updated integer NOT NULL);";

    /// A temporary Kuvo home whose OpenCode moved to `database`, as the move records it.
    fn home_with(database: &Path) -> (tempfile::TempDir, Files) {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().join("home");
        fs::create_dir_all(home.join("data")).unwrap();
        let record = json!({"version": 1, "database": database, "sessions": [], "complete": true});
        fs::write(
            home.join("data/opencode-native-migration.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        (folder, Files::new(home))
    }

    fn store(database: &Path, rows: &[(&str, &str, &str, Value, bool)]) {
        fs::create_dir_all(database.parent().unwrap()).unwrap();
        let connection = rusqlite::Connection::open(database).unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        for (at, (id, integration, label, value, active)) in rows.iter().enumerate() {
            connection
                .execute(
                    "INSERT INTO credential VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, ?6, ?6)",
                    rusqlite::params![id, integration, label, value.to_string(), active, at as i64],
                )
                .unwrap();
        }
    }

    fn labels(checklist: &Value) -> Vec<&str> {
        checklist["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["kind"] == "sign-in")
            .map(|item| item["label"].as_str().unwrap())
            .collect()
    }

    fn unavailable(checklist: &Value) -> bool {
        checklist["unavailable"].as_array().unwrap().contains(&json!("sign-ins"))
    }

    #[tokio::test]
    async fn only_static_keys_in_opencodes_store_are_offered() {
        let scratch = tempfile::tempdir().unwrap();
        let database = scratch.path().join("native/opencode/opencode.db");
        store(&database, &[
            ("crd_key", "anthropic", "Work", json!({"type": "key", "key": "fake-key-one"}), true),
            ("crd_old", "anthropic", "Old", json!({"type": "key", "key": "fake-key-two"}), false),
            ("crd_oauth", "openai", "ChatGPT", json!({"type": "oauth", "methodID": "chatgpt-browser", "refresh": "fake-refresh", "access": "fake-access"}), true),
            ("crd_shared", "anthropic", "Claude Code", json!({"type": "oauth", "methodID": "claude-code-sharing", "access": "fake-access"}), true),
            ("crd_copilot", "github-copilot", "Copilot", json!({"type": "oauth", "refresh": "fake-stable", "access": "fake-access"}), true),
            ("crd_mcp", "mcp_0123456789abcdef", "tracker", json!({"type": "oauth", "refresh": "fake-refresh"}), true),
            ("crd_external", "openai", "From the shell", json!({"type": "key", "key": "fake-key-three", "methodID": "external-env"}), true),
        ]);
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .execute_batch(
                "INSERT INTO credential VALUES ('crd_column', 'anthropic', 'Shared', \
                 '{\"type\":\"key\",\"key\":\"fake-key-four\"}', NULL, 'claude-code-sharing', 1, 90, 90); \
                 INSERT INTO credential VALUES (NULL, 'anthropic', 'No ID', \
                 '{\"type\":\"key\",\"key\":\"fake-key-five\"}', NULL, NULL, 1, 91, 91);",
            )
            .unwrap();
        drop(connection);
        let (_home, files) = home_with(&database);
        let inventory = Inventory::read(&files).await;
        let checklist = inventory.checklist();
        assert_eq!(labels(&checklist), ["Work", "Copilot"]);
        assert_eq!(checklist["renewing"], 4, "ChatGPT and the shared sign-ins are each computer's own");
        assert!(!unavailable(&checklist));
        assert!(!checklist.to_string().contains("fake-"), "the checklist never shows a secret");

        let work = checklist["items"][0]["id"].as_str().unwrap().to_owned();
        let selection = Selection::read(Some(json!([work]))).unwrap();
        let (_, credentials) = Inventory::read(&files).await.selected(&files, &selection).unwrap();
        assert_eq!(credentials, [json!({"integrationID": "anthropic", "label": "Work", "value": {"type": "key", "key": "fake-key-one"}})]);
    }

    #[tokio::test]
    async fn a_missing_store_is_no_sign_ins() {
        let scratch = tempfile::tempdir().unwrap();
        let (_home, files) = home_with(&scratch.path().join("never-made/opencode.db"));
        let checklist = Inventory::read(&files).await.checklist();
        assert_eq!(labels(&checklist), Vec::<&str>::new());
        assert_eq!(checklist["renewing"], 0);
        assert!(!unavailable(&checklist), "no store is no sign-ins, not a failure");
    }

    #[tokio::test]
    async fn an_unreadable_record_is_no_store_at_all() {
        let scratch = tempfile::tempdir().unwrap();
        let database = scratch.path().join("native/opencode/opencode.db");
        store(&database, &[("crd_key", "anthropic", "Work", json!({"type": "key", "key": "fake-key"}), true)]);
        let (_home, files) = home_with(&database);
        fs::write(files.path("data/opencode-native-migration.json"), "not a record").unwrap();
        let checklist = Inventory::read(&files).await.checklist();
        assert_eq!(labels(&checklist), Vec::<&str>::new());
        assert!(unavailable(&checklist));
    }

    #[test]
    fn before_the_move_it_reads_where_the_computers_opencode_keeps_it() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let account = scratch.path().join("account");
        fs::create_dir_all(&home).unwrap();
        let database = account.join(".local/share/opencode/opencode.db");
        store(&database, &[("crd_key", "anthropic", "Terminal", json!({"type": "key", "key": "fake-key"}), true)]);
        // (Where the account's folder is: `USERPROFILE` on Windows.)
        let env = Environment::from(["HOME", "USERPROFILE"].map(|name| (name.into(), account.clone().into_os_string())));
        let found = opencode_database(&home, &env).unwrap();
        assert_eq!(found, database);
        let accounts = read_accounts(&found).unwrap();
        assert_eq!(accounts.portable.iter().map(|item| item.label.as_str()).collect::<Vec<_>>(), ["Terminal"]);
    }

    #[tokio::test]
    async fn the_retired_engine_is_never_read() {
        let scratch = tempfile::tempdir().unwrap();
        let database = scratch.path().join("native/opencode/opencode.db");
        store(&database, &[("crd_key", "anthropic", "Native", json!({"type": "key", "key": "fake-native"}), true)]);
        let (_home, files) = home_with(&database);
        // The retired engine's address, with a listener there, and its own sign-in store.
        let engine = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = engine.local_addr().unwrap().port();
        fs::create_dir_all(files.path("run")).unwrap();
        fs::write(files.path("run/engine.json"), json!({"port": port, "password": "fake"}).to_string()).unwrap();
        store(
            &files.path("data/opencode/opencode.db"),
            &[("crd_retired", "openai", "Retired", json!({"type": "key", "key": "fake-retired"}), true)],
        );
        let checklist = Inventory::read(&files).await.checklist();
        assert_eq!(labels(&checklist), ["Native"]);
        engine.set_nonblocking(true).unwrap();
        assert_eq!(
            engine.accept().map(|_| ()).unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "the retired engine was asked"
        );
    }
}
