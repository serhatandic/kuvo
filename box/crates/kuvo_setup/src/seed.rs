//! Accept a credential seed over the local installer command.

use std::{collections::HashSet, fs, io, path::Path, time::Duration};

use kuvo_agents::opencode::{NativeSignInSession, NativeSignIns};
use kuvo_store::{
    home::Home,
    layout,
    locks::{OnBusy, OwnedLock, StaleLock},
};
use reqwest::Method;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{lease, model::Link, preferences, storage::Files};

pub(crate) mod source;

const MARK: &str = "run/seeded.json";
const SETTINGS: &str = kuvo_store::settings::FILE;
const INVALID: &str =
    "box seed takes JSON on its standard input: {credentials: [{integrationID, label, value}]}.";
const KEYS_FAILED: &str = "The selected keys could not be saved.";
const INTEGRATIONS_FAILED: &str = "The selected integrations could not be saved.";

#[derive(Serialize)]
pub struct Answer {
    status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    taken: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keys: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

/// A selected copy can write only while the SSH command holds the proven account lock.
pub struct SshSeedCopy {
    files: Files,
    account: crate::ssh::LocalReservation,
    given: Value,
    copy: OwnedLock,
}

#[derive(Serialize)]
pub struct SshSeedReport {
    keys: usize,
    taken: usize,
}

impl SshSeedCopy {
    pub const MAX_BYTES: usize = source::MAX_BYTES;

    pub fn read(home: &Home, input: &[u8]) -> Result<Self, crate::Error> {
        let given: Value = serde_json::from_slice(input)
            .map_err(|_| crate::Error::Invalid("SSH credential copy"))?;
        if input.len() > source::MAX_BYTES
            || given["formatVersion"] != 1
            || !given["keys"].is_object()
            || !given["settings"].is_object()
        {
            return Err(crate::Error::Invalid("SSH credential copy"));
        }
        let copy = Self::open(home, given)?;
        crate::installer::open_staged_home_at(home, Some(&copy.account))?;
        Ok(copy)
    }

    pub fn resume_rollback(home: &Home) -> Result<Self, crate::Error> {
        Self::open(home, Value::Null)
    }

    fn open(home: &Home, given: Value) -> Result<Self, crate::Error> {
        let account = crate::ssh::LocalReservation::inherited(home.root())?
            .ok_or(crate::Error::Invalid("SSH account reservation"))?;
        account.check_seed(home.root())?;
        let files = Files::new(home.root().to_owned());
        let copy = lock(&files).map_err(|source| crate::Error::File {
            action: "claiming credential copy at",
            path: home.root().into(),
            source,
        })?;
        let copy = Self {
            files,
            account,
            given,
            copy,
        };
        copy.check()?;
        Ok(copy)
    }

    fn check(&self) -> Result<(), crate::Error> {
        for relative in ["", "run", "bin", "box"] {
            let path = self.files.path(relative);
            let checked = if relative == "bin" {
                selected_release_or_own(&path)
            } else {
                no_redirected_path(&path)
            };
            checked.map_err(|source| crate::Error::File {
                action: "checking SSH credential copy at",
                path: self.files.path(relative),
                source,
            })?;
        }
        self.account.check_seed(self.files.root())?;
        for name in [
            crate::actor::LINK,
            "run/setup-card.json",
            "bin/kuvo-link.js",
        ] {
            let path = self.files.path(name);
            match path.symlink_metadata() {
                Ok(_) => return Err(crate::Error::Conflict),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(source) => {
                    return Err(crate::Error::File {
                        action: "checking the SSH installation at",
                        path,
                        source,
                    });
                }
            }
        }
        Ok(())
    }

    pub fn settings(&self) -> Result<usize, crate::Error> {
        self.check()?;
        let keys = self.given["keys"]
            .as_object()
            .ok_or(crate::Error::Invalid("SSH credential keys"))?;
        let kept = take_keys(&self.files, keys).map_err(|source| crate::Error::File {
            action: "copying selected keys at",
            path: self.files.path("box/keys"),
            source,
        })?;
        let settings_guard = settings_lock(&self.files).map_err(|source| crate::Error::File {
            action: "claiming SSH settings at",
            path: self.files.path(SETTINGS),
            source,
        })?;
        no_redirected_path(&self.files.path(SETTINGS)).map_err(|source| crate::Error::File {
            action: "checking SSH settings at",
            path: self.files.path(SETTINGS),
            source,
        })?;
        if let Some(settings) = kuvo_store::settings::load(self.files.root(), false).map_err(|source| crate::Error::File { action: "reading settings at", path: self.files.path(SETTINGS), source })? {
            let settings = Value::Object(settings);
            let mcp = &settings["mcp"];
            let servers = if mcp["servers"].is_object() {
                &mcp["servers"]
            } else {
                mcp
            };
            let integrations = &self.given["integrations"];
            let missing = integrations.as_array().into_iter().flatten().any(|entry| {
                entry["id"]
                    .as_str()
                    .is_some_and(|id| servers.get(id).is_none())
            });
            drop(settings_guard);
            if missing {
                take_integrations(&self.files, keys, integrations)?;
            }
            return Ok(kept);
        }
        let mut selected = self.given["settings"].clone();
        name_key_paths(
            &mut selected,
            &self.files.path("box/keys").to_string_lossy(),
        );
        let settings: Map<String, Value> = ["model", "mcp"]
            .into_iter()
            .filter_map(|name| {
                selected
                    .get(name)
                    .map(|value| (name.to_owned(), value.clone()))
            })
            .collect();
        kuvo_store::settings::validate(&settings).map_err(|_| crate::Error::Invalid("settings"))?;
        self.files.write(SETTINGS, &settings)?;
        Ok(kept)
    }

    /// The first phase can omit OpenCode altogether when no provider sign-ins were
    /// selected. Older senders do not say, so keep their original ready handshake.
    pub fn needs_opencode(&self) -> bool {
        self.given["openCodeSignIns"] != Value::Bool(false) && !self.files.path(MARK).exists()
    }

    fn credential_input(input: &[u8]) -> Result<Value, crate::Error> {
        let given: Value = serde_json::from_slice(input)
            .map_err(|_| crate::Error::Invalid("SSH credential copy"))?;
        if input.len() > source::MAX_BYTES || given["formatVersion"] != 1 || !given["credentials"].is_array() {
            return Err(crate::Error::Invalid("SSH credential copy"));
        }
        Ok(given)
    }

    pub async fn import(&self, keys: usize, input: &[u8]) -> Result<SshSeedReport, crate::Error> {
        self.check()?;
        let given = Self::credential_input(input)?;
        if self.given["openCodeSignIns"] == Value::Bool(false)
            && given["credentials"].as_array().is_some_and(|entries| !entries.is_empty()) {
            return Err(crate::Error::Invalid("SSH credential copy"));
        }
        let answer = take_selected(&self.files, &given, true).await;
        if answer.status != 200 {
            return Err(crate::Error::Installer(answer.message.unwrap_or_else(
                || "The selected sign-ins could not be saved.".into(),
            )));
        }
        Ok(SshSeedReport {
            keys,
            taken: answer.taken.unwrap_or(0),
        })
    }

    pub fn rollback(self) -> Result<(), crate::Error> {
        self.check()?;
        crate::cleanup::clear_with_copy_lock(&self.files, &self.copy).map_err(|source| {
            crate::Error::File {
                action: "rolling back SSH credential copy at",
                path: self.files.root().into(),
                source,
            }
        })
    }
}

impl Answer {
    fn refuse(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            taken: None,
            keys: None,
            message: Some(message.into()),
        }
    }

    fn copied(taken: usize, keys: Option<usize>) -> Self {
        Self {
            status: 200,
            taken: Some(taken),
            keys,
            message: None,
        }
    }
}

#[derive(Serialize)]
struct Credential {
    #[serde(rename = "integrationID")]
    integration_id: String,
    label: String,
    value: Map<String, Value>,
    activate: bool,
}

impl Credential {
    fn portable(row: &Value) -> Option<Self> {
        let id = row["integrationID"].as_str()?;
        let value = row["value"].as_object()?;
        if id.is_empty()
            || id.len() > 100
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || renews_itself(id, &row["value"])
        {
            return None;
        }
        Some(Self {
            integration_id: id.into(),
            label: preferences::truncate(row["label"].as_str().unwrap_or(""), 200),
            value: value.clone(),
            activate: true,
        })
    }
}

fn renews_itself(id: &str, value: &Value) -> bool {
    id != "github-copilot"
        && value["refresh"]
            .as_str()
            .is_some_and(|refresh| !refresh.is_empty())
}

/// The computer's own OpenCode, where copied sign-ins go: saved through OpenCode's own sign-in
/// service, as one added in OpenCode is saved, into the store it shares with the terminal. Never its
/// database from outside (only OpenCode writes it), and never Kuvo's retired engine. The service is
/// a process of the copy's own, which no resident takes up: the copy stops just it, never the
/// computer's conversations' OpenCode, and it starts no install or move of an older one.
struct OpenCode {
    service: NativeSignIns,
    session: NativeSignInSession,
}

const NO_OPENCODE: &str =
    "OpenCode isn't installed on this computer yet, so the selected sign-ins weren't saved: install OpenCode first.";
const NOT_STARTED: &str = "OpenCode didn't start on this computer.";
const NOT_SAVED: &str = "Some sign-ins could not be saved.";
const WAIT: Duration = Duration::from_secs(15);

impl OpenCode {
    async fn open(files: &Files) -> Result<Self, &'static str> {
        let root = files.root();
        let (_, staged) = kuvo_agents::program_updates::prepare_computer_opencode(root)
            .await
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => NO_OPENCODE,
                _ => NOT_STARTED,
            })?;
        // (The SSH copy's account token is the copy's, never OpenCode's.)
        let env = std::env::vars_os()
            .filter(|(key, _)| key != "KUVO_SSH_ACCOUNT_TOKEN")
            .collect();
        let env = kuvo_store::opencode::native_sign_in_environment(
            root,
            kuvo_agents::login_path::opencode_environment(env),
        )
        .map_err(|_| NOT_STARTED)?;
        let service = NativeSignIns::new(root, staged, env).map_err(|_| NOT_STARTED)?;
        match service.open().await {
            Ok(session) => Ok(Self { service, session }),
            Err(_) => {
                service.stop().await;
                Err(NOT_STARTED)
            }
        }
    }

    /// The providers it has a sign-in for already: a copy never replaces one.
    async fn signed_in(&self) -> Option<HashSet<String>> {
        let answer = self
            .session
            .call(Method::GET, "api/credential", None, WAIT)
            .await
            .ok()?;
        let rows = answer["data"].as_array()?;
        Some(
            rows.iter()
                .filter_map(|row| row["integrationID"].as_str().map(str::to_owned))
                .collect(),
        )
    }

    async fn save(&self, entry: &Credential) -> bool {
        let Ok(body) = serde_json::to_value(entry) else {
            return false;
        };
        self.session
            .call(Method::POST, "api/credential", Some(&body), WAIT)
            .await
            .is_ok()
    }

    async fn close(self) {
        let Self { service, session } = self;
        drop(session);
        service.stop().await;
    }
}

pub async fn take(home: &Home, input: &[u8]) -> Answer {
    let Ok(given) = serde_json::from_slice::<Value>(input) else {
        return Answer::refuse(400, INVALID);
    };
    if let Some(version) = given.get("formatVersion")
        && !matches!(version.as_f64(), Some(0.0 | 1.0))
    {
        let shown = version
            .as_f64()
            .filter(|v| v.fract() == 0.0 && v.abs() <= 9_007_199_254_740_991.0)
            .map_or_else(|| "invalid".to_owned(), |v| v.to_string());
        return Answer::refuse(
            400,
            format!(
                "Unsupported Box seed format. Box seed format version {shown} is unsupported (this build writes 1)."
            ),
        );
    }
    if !given["credentials"].is_array() {
        return Answer::refuse(400, INVALID);
    }
    let files = Files::new(home.root().to_owned());
    let workspace = || -> Result<_, crate::Error> {
        layout::open(home)?;
        let guard = lock(&files).map_err(|source| crate::Error::File {
            action: "claiming credential copy at",
            path: files.root().into(),
            source,
        })?;
        crate::actor::validate_disk(&files)?;
        let link = files.read::<Link>(crate::actor::LINK)?;
        if link.is_some_and(|link| {
            ["localUnlink", "localWipe", "removalSource"]
                .iter()
                .any(|field| link.extra.get(*field).is_some_and(|value| !value.is_null()))
        }) {
            return Err(crate::Error::Conflict);
        }
        Ok(guard)
    };
    let Ok(_guard) = workspace() else {
        return Answer::refuse(503, "This computer could not prepare to copy credentials.");
    };
    take_selected(&files, &given, true).await
}

/// `Err`, what stopped the copy where it can say (OpenCode not installed here, say).
pub(crate) async fn apply_installer(
    files: &Files,
    given: &Value,
    expected: &Value,
) -> Result<(), Option<String>> {
    if !given["keys"].is_object()
        || given
            .get("formatVersion")
            .is_some_and(|value| !matches!(value.as_f64(), Some(0.0 | 1.0)))
        || !files
            .read::<Value>(crate::actor::LINK)
            .is_ok_and(|actual| actual.as_ref() == Some(expected))
    {
        return Err(None);
    }
    let answer = take_selected(files, given, false).await;
    match answer.status {
        200 => Ok(()),
        _ => Err(answer.message),
    }
}

async fn take_selected(files: &Files, given: &Value, once: bool) -> Answer {
    let Some(credentials) = given["credentials"].as_array() else {
        return Answer::refuse(400, INVALID);
    };
    let keys = if let Some(keys) = given["keys"].as_object() {
        let Ok(count) = take_keys(files, keys) else {
            return Answer::refuse(503, KEYS_FAILED);
        };
        if take_integrations(files, keys, &given["integrations"]).is_err() {
            return Answer::refuse(503, INTEGRATIONS_FAILED);
        }
        Some(count)
    } else {
        None
    };
    if credentials.is_empty() || once && files.path(MARK).exists() {
        return Answer::copied(0, keys);
    }
    // Only what stays valid on two computers at once, whatever a sender sends.
    let portable: Vec<_> = credentials
        .iter()
        .take(100)
        .filter_map(Credential::portable)
        .collect();
    let taken = if portable.is_empty() {
        0
    } else {
        let opencode = match OpenCode::open(files).await {
            Ok(opencode) => opencode,
            Err(message) => {
                let mut refused = Answer::refuse(503, message);
                refused.keys = keys;
                return refused;
            }
        };
        let saved = save_new(&opencode, portable).await;
        opencode.close().await;
        match saved {
            Ok(taken) => taken,
            Err(taken) => {
                let mut failure = Answer::refuse(503, NOT_SAVED);
                failure.taken = Some(taken);
                failure.keys = keys;
                return failure;
            }
        }
    };
    if once {
        let _ = files.write(
            MARK,
            &serde_json::json!({"at": lease::wall(), "taken": taken}),
        );
    }
    Answer::copied(taken, keys)
}

/// Saves each sign-in for a provider it has none for yet: how many, or how many before one failed.
async fn save_new(opencode: &OpenCode, portable: Vec<Credential>) -> Result<usize, usize> {
    let mut existing = opencode.signed_in().await.ok_or(0usize)?;
    let mut taken = 0;
    for entry in portable {
        if existing.contains(&entry.integration_id) {
            continue;
        }
        if !opencode.save(&entry).await {
            return Err(taken);
        }
        existing.insert(entry.integration_id);
        taken += 1;
    }
    Ok(taken)
}

fn settings_lock(files: &Files) -> io::Result<Option<StaleLock>> {
    StaleLock::acquire(
        &files.path("run/.config.lock"),
        Duration::from_secs(10),
        Duration::from_secs(3),
        OnBusy::Refuse,
    )
}

pub(crate) fn lock(files: &Files) -> io::Result<OwnedLock> {
    let mut lock = files.root().as_os_str().to_os_string();
    lock.push("-credential-copy.lock");
    OwnedLock::acquire(Path::new(&lock), Duration::from_secs(3))
}

fn portable_key(name: &str) -> bool {
    name.strip_prefix("KUVO_KEY_").is_some_and(|tail| {
        !tail.is_empty()
            && tail
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            && !tail.rsplit_once("__BOT_").is_some_and(|(before, id)| {
                !before.is_empty()
                    && !id.is_empty()
                    && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            && !tail.starts_with("APPLE_CALENDAR_")
            && !tail.starts_with("CHROME_DEVTOOLS_")
    })
}

fn host_keys(files: &Files) -> bool {
    std::env::var("KUVO_KEYS_ON_HOST").as_deref() == Ok("1")
        || ["KUVO_KEYS", "KUVO_HOST_URL"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
        || files.path("run/host.json").exists()
}

fn take_keys(files: &Files, keys: &Map<String, Value>) -> io::Result<usize> {
    if host_keys(files) {
        return Err(io::Error::other("copy requires the host key store"));
    }
    let _guard = settings_lock(files)?;
    let key_dir = files.path("box/keys");
    no_redirected_path(&files.path("box"))?;
    no_redirected_path(&key_dir)?;
    let mut kept = 0;
    for (name, text) in keys.iter().take(200) {
        let text = text
            .as_str()
            .filter(|_| portable_key(name))
            .ok_or_else(|| io::Error::other("invalid selected key"))?;
        let file = key_dir.join(name);
        match file.symlink_metadata() {
            Ok(info) if info.is_file() => (),
            Ok(_) => return Err(io::Error::other("invalid selected key path")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                kuvo_store::files::write_atomic(&file, text.as_bytes())?;
            }
            Err(error) => return Err(error),
        }
        kept += 1;
    }
    Ok(kept)
}

fn no_redirected_path(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(io::Error::other("redirected settings path"))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// `bin` is the installation's own folder, or its link to the release it selected.
fn selected_release_or_own(bin: &Path) -> io::Result<()> {
    use std::path::Component::Normal;
    match bin.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target = fs::read_link(bin)?;
            match target.components().collect::<Vec<_>>().as_slice() {
                [Normal(versions), Normal(_), Normal(folder)]
                    if *versions == "versions" && *folder == "bin" =>
                {
                    Ok(())
                }
                _ => Err(io::Error::other("redirected settings path")),
            }
        }
        _ => no_redirected_path(bin),
    }
}

fn take_integrations(
    files: &Files,
    selected: &Map<String, Value>,
    given: &Value,
) -> Result<(), crate::Error> {
    let Some(given) = given.as_array().filter(|entries| !entries.is_empty()) else {
        return Ok(());
    };
    let catalog = files
        .read::<Value>("bin/integrations.json")?
        .ok_or(crate::Error::Invalid("installed integration catalog"))?;
    let entries = catalog["integrations"]
        .as_array()
        .ok_or(crate::Error::Invalid("installed integration catalog"))?;
    let _guard = settings_lock(files).map_err(|source| crate::Error::File {
        action: "claiming",
        path: files.path(SETTINGS),
        source,
    })?;
    no_redirected_path(&files.path(SETTINGS)).map_err(|source| crate::Error::File {
        action: "opening",
        path: files.path(SETTINGS),
        source,
    })?;
    let mut settings = kuvo_store::settings::load(files.root(), false).map_err(|source| crate::Error::File { action: "reading settings at", path: files.path(SETTINGS), source })?.unwrap_or_default();
    let mut changed = false;
    for entry in entries {
        let Some(id) = entry["id"]
            .as_str()
            .filter(|id| !id.is_empty() && *id != "__proto__")
        else {
            continue;
        };
        let Some(choice) = given
            .iter()
            .rev()
            .find(|choice| choice["id"].as_str() == Some(id))
        else {
            continue;
        };
        let Some(variables) = entry["variables"]
            .as_object()
            .filter(|vars| !vars.is_empty())
        else {
            continue;
        };
        if entry["macOnly"] == true
            || !variables.values().all(|value| {
                value
                    .as_str()
                    .is_some_and(|key| portable_key(key) && selected.contains_key(key))
            })
        {
            continue;
        }
        let Some(mut config) = entry["settings"].as_object().cloned() else {
            continue;
        };
        let mcp = settings
            .entry("mcp")
            .or_insert_with(|| Value::Object(Map::new()));
        let servers = if mcp["servers"].is_object() {
            &mut mcp["servers"]
        } else {
            mcp
        };
        let servers = servers
            .as_object_mut()
            .ok_or(crate::Error::Invalid("MCP settings"))?;
        if servers.contains_key(id) {
            continue;
        }
        if choice["disabled"] == true {
            config.insert("disabled".into(), Value::Bool(true));
        }
        let mut configuration = Value::Object(config);
        name_key_paths(
            &mut configuration,
            &files.path("box/keys").to_string_lossy(),
        );
        servers.insert(id.into(), configuration);
        changed = true;
    }
    if changed {
        kuvo_store::settings::validate(&settings).map_err(|_| crate::Error::Invalid("settings"))?;
        let mut settings = Value::Object(settings);
        settings.sort_all_objects();
        let mut bytes = serde_json::to_vec_pretty(&settings).expect("JSON settings serialize");
        bytes.push(b'\n');
        files.write_bytes(SETTINGS, &bytes)?;
    }
    Ok(())
}

fn name_key_paths(value: &mut Value, folder: &str) {
    match value {
        Value::String(text) => {
            *text = text.replace("{file:~/.kuvo-code/box/keys/", &format!("{{file:{folder}/"))
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| name_key_paths(item, folder)),
        Value::Object(items) => items
            .values_mut()
            .for_each(|item| name_key_paths(item, folder)),
        _ => (),
    }
}
