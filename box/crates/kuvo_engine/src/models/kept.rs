//! OpenCode's model lists kept for when it isn't running, so listing models never starts it:
//! its own answers as it last gave them; else the models its agent last offered a conversation;
//! else, where it has run before, what it keeps on disk (the providers you signed in to, and the
//! model catalog it downloaded). A computer where it never ran keeps none. The catalog it
//! downloaded (megabytes) is read only to make one of these, never for a picker.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// OpenCode's answers the picker reads (`api/provider`, `api/model`, `api/integration` and
/// `api/model/default`, the last absent where it didn't answer).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub(crate) struct Raw {
    pub providers: Vec<Value>,
    pub models: Vec<Value>,
    pub accounts: Vec<Value>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub fallback: Option<Value>,
}

// An explicit null says the server confirmed that no default runs; an absent field is unknown.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

/// Where a kept list came from, best first.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
    /// OpenCode's own answers.
    Engine,
    /// The models its agent offered (its own list), named from its catalog.
    Agent,
    /// Read from its database: the providers signed in to and its catalog.
    Disk,
}

#[derive(Deserialize, Serialize)]
struct Kept {
    source: Source,
    /// When the agent's list it was made from was written (ms), for an `Agent` one.
    #[serde(default)]
    agent: u64,
    /// Credential IDs observed when the native list was made. No secret values.
    #[serde(default)]
    native_credentials: Option<BTreeSet<(String, String, i64)>>,
    raw: Raw,
}

fn file(home: &Path) -> PathBuf {
    home.join("run/engine/catalog.json")
}

/// The models OpenCode's agent last offered a conversation (`provider/model`), as it keeps them.
fn agent_file(home: &Path) -> PathBuf {
    home.join("run/agents/opencode/catalogs/opencode-agent.json")
}

fn database(home: &Path) -> PathBuf {
    kuvo_store::home::opencode_database(home)
}

/// Account names from a kept engine catalog for resolving otherwise unknown provider marks.
pub(crate) fn account_names(home: &Path) -> BTreeMap<String, String> {
    std::fs::read(file(home)).ok()
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok())
        .map(|kept| kept.raw.accounts.into_iter().filter_map(|account| {
            Some((account["id"].as_str()?.to_owned(), account["name"].as_str()?.to_owned()))
        }).collect()).unwrap_or_default()
}

/// Whether OpenCode has run on this computer, or a list of its is kept.
pub(crate) fn known(home: &Path) -> bool {
    file(home).is_file() || database(home).is_file()
}

/// OpenCode's own answers, kept as it gave them.
pub(crate) fn keep(home: &Path, raw: &Raw) {
    let kept = Kept {
        source: Source::Engine,
        agent: modified(&agent_file(home)),
        native_credentials: native_credentials(home),
        raw: raw.clone(),
    };
    write(home, &kept);
}

fn write(home: &Path, kept: &Kept) {
    let path = file(home);
    let same = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok())
        .is_some_and(|old| old.source == kept.source && old.agent == kept.agent && old.native_credentials == kept.native_credentials && old.raw == kept.raw);
    if same {
        return;
    }
    let saved = serde_json::to_vec(kept).map_err(std::io::Error::other).and_then(|bytes| {
        kuvo_store::files::private_folder(path.parent().unwrap_or(home))?;
        kuvo_store::files::write_atomic(&path, &bytes)
    });
    if let Err(error) = saved {
        eprintln!("Kuvo could not keep OpenCode's models: {error}");
    }
}

/// OpenCode gave the kept list just now, the same or not.
pub(crate) fn confirmed(home: &Path) {
    if let Ok(file) = std::fs::File::options().write(true).open(file(home)) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
}

/// When OpenCode last gave the kept list itself (ms).
pub(crate) fn listed_at(home: &Path) -> Option<u64> {
    let kept: Kept = serde_json::from_slice(&std::fs::read(file(home)).ok()?).ok()?;
    (kept.source == Source::Engine).then(|| modified(&file(home)))
}

fn modified(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |at| at.as_millis() as u64)
}

/// The list kept, made again from its agent's when that's newer, or made from disk where OpenCode
/// ran and none is kept. None where it never ran.
pub(crate) fn read(home: &Path) -> Option<(Source, Raw)> {
    let kept = std::fs::read(file(home))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok());
    if native_credentials_changed(home) {
        return made(&database(home), None).map(|raw| (Source::Disk, raw));
    }
    let offered = modified(&agent_file(home));
    let newer = offered > 0 && kept.as_ref().is_none_or(|kept| offered > kept.agent);
    if newer
        && let Some(models) = agent_models(home)
        && let Some(mut raw) = made(&database(home), Some(&models))
    {
        let mut source = Source::Agent;
        if let Some(own) = kept.as_ref().filter(|kept| kept.source == Source::Engine) {
            if let Some(updated) = refresh_matching(&own.raw, &raw.models) {
                raw = updated;
                source = Source::Engine;
            } else {
                // New ids require the agent's inventory. Keep the server's sign-in methods.
                let given = |account: &Value| own.raw.accounts.iter().any(|one| one["id"] == account["id"]);
                raw.accounts.retain(|account| !given(account));
                raw.accounts.splice(0..0, own.raw.accounts.iter().cloned());
            }
        }
        write(home, &Kept { source, agent: offered, native_credentials: native_credentials(home), raw: raw.clone() });
        return Some((source, raw));
    }
    if let Some(kept) = kept {
        // A mutation followed by a failed read keeps an unknown marker, not an inventory.
        // Do not replace it with an older inferred list from before the mutation.
        return (kept.raw != Raw::default()).then_some((kept.source, kept.raw));
    }
    let raw = made(&database(home), None)?;
    write(home, &Kept { source: Source::Disk, agent: 0, native_credentials: native_credentials(home), raw: raw.clone() });
    Some((Source::Disk, raw))
}

/// With the same ids, update names and catalog fields in place. Keep the server's
/// ordering, default, and details the agent doesn't report, including enablement.
fn refresh_matching(own: &Raw, models: &[Value]) -> Option<Raw> {
    let mut updated = own.clone();
    for model in models {
        let old = updated.models.iter_mut().find(|old| {
            old["providerID"] == model["providerID"] && old["id"] == model["id"]
        })?;
        let fields = old.as_object_mut()?;
        for (key, value) in model.as_object()? {
            if key != "enabled" {
                fields.insert(key.clone(), value.clone());
            }
        }
    }
    Some(updated)
}

/// The agent's offered models: `provider/model` and the name it gave (`provider/Name`).
fn agent_models(home: &Path) -> Option<Vec<(String, String, String)>> {
    let kept: Value = serde_json::from_slice(&std::fs::read(agent_file(home)).ok()?).ok()?;
    let models = kept["models"].as_array()?.iter().filter_map(|model| {
        let (provider, id) = model["id"].as_str()?.split_once('/')?;
        let name = model["name"].as_str().unwrap_or(id);
        let name = name.strip_prefix(provider).and_then(|rest| rest.strip_prefix('/')).unwrap_or(name);
        Some((provider.to_owned(), id.to_owned(), name.to_owned()))
    });
    Some(models.collect())
}

/// Read only, never waiting on OpenCode.
fn open(database: &Path) -> Option<rusqlite::Connection> {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = rusqlite::Connection::open_with_flags(database, flags).ok()?;
    connection.busy_timeout(Duration::from_secs(2)).ok()?;
    Some(connection)
}

/// A provider in the catalog OpenCode downloaded, with only what the picker reads of it: the rest
/// (most of its megabytes) is never held.
#[derive(Deserialize)]
struct Listed {
    #[serde(default)]
    name: Value,
    #[serde(default)]
    models: BTreeMap<String, Known>,
}

#[derive(Deserialize)]
struct Known {
    id: Option<String>,
    enabled: Option<bool>,
    #[serde(default)]
    time: Value,
    #[serde(default)]
    variants: Value,
    #[serde(default)]
    name: Value,
    #[serde(default, rename = "type")]
    kind: Value,
    #[serde(default)]
    family: Value,
    #[serde(default)]
    status: Value,
    #[serde(default)]
    tool_call: Value,
    #[serde(default)]
    capabilities: Value,
    #[serde(default)]
    cost: Value,
    #[serde(default)]
    release_date: Value,
    #[serde(default)]
    limit: Value,
}

/// The catalog OpenCode downloaded. Newer installs remove earlier keys, but during
/// upgrades a readable older catalog can still be present.
fn catalog(connection: &rusqlite::Connection) -> Option<BTreeMap<String, Listed>> {
    let mut query = connection.prepare(
        "SELECT value FROM kv WHERE key GLOB 'models-dev:v[2-7]:catalog' ORDER BY key DESC",
    ).ok()?;
    let rows = query.query_map([], |row| row.get::<_, String>(0)).ok()?;
    rows.flatten().find_map(|value| decode_catalog(&value))
}

fn decode_catalog(value: &str) -> Option<BTreeMap<String, Listed>> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use flate2::read::GzDecoder;
    use std::io::Read;

    #[derive(Deserialize)]
    struct Stored {
        body: Option<String>,
        base: Option<String>,
    }
    #[derive(Deserialize)]
    struct Provider {
        info: Info,
        models: Vec<Known>,
    }
    #[derive(Deserialize)]
    struct Info {
        id: String,
        name: Value,
    }

    let stored: Stored = serde_json::from_str(value).ok()?;
    let Some(base) = stored.base else {
        // v2 stored providers and their models as maps in a JSON string.
        return serde_json::from_str(&stored.body?).ok();
    };
    // v7 stores the normalized providers and models as two levels of arrays.
    let compressed = STANDARD.decode(base).ok()?;
    let mut bytes = Vec::new();
    GzDecoder::new(&compressed[..]).take(64 * 1024 * 1024).read_to_end(&mut bytes).ok()?;
    let providers: Vec<Provider> = serde_json::from_slice(&bytes).ok()?;
    Some(providers.into_iter().map(|provider| {
        let models = provider.models.into_iter()
            .filter_map(|mut model| Some((model.id.take()?, model)))
            .collect();
        (provider.info.id, Listed { name: provider.info.name, models })
    }).collect())
}

/// The providers signed in to (an active sign-in), by OpenCode's name for them.
fn signed_in(connection: &rusqlite::Connection) -> BTreeSet<String> {
    let Ok(mut query) = connection
        .prepare("SELECT DISTINCT integration_id FROM credential WHERE active = 1 AND integration_id IS NOT NULL")
    else {
        return BTreeSet::new();
    };
    query
        .query_map([], |row| row.get::<_, String>(0))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// The files whose changes can change what's said of the provider sign-ins.
pub(super) fn provider_sign_in_files(home: &Path) -> Vec<PathBuf> {
    let db = database(home);
    let mut wal = db.clone().into_os_string();
    wal.push("-wal");
    vec![file(home), agent_file(home), db, PathBuf::from(wal), home.join("data/opencode-native-migration.json"), home.join(crate::ended_sign_ins::RECORD)]
}

/// What's saved of the sign-ins, to compare with what it was: never what it says.
#[derive(PartialEq)]
pub(super) struct Saved([u8; 32]);

/// Every row of OpenCode's sign-ins, its saved provider catalog, and the other files of
/// `provider_sign_in_files` and `beside`. None while another holds the database for itself.
pub(super) fn saved_sign_ins(home: &Path, beside: &[PathBuf]) -> Option<Saved> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let db = database(home);
    if let Some(connection) = open(&db) {
        for query in [
            "SELECT * FROM credential ORDER BY id",
            "SELECT key, time_updated FROM kv WHERE key GLOB 'models-dev:v[2-7]:catalog' ORDER BY key",
        ] {
            let rows = every_row(&connection, query);
            if rows.as_ref().is_err_and(|error| matches!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked))) {
                return None;
            }
            hash.update(format!("{rows:?}\n"));
        }
    }
    let own = provider_sign_in_files(home).into_iter().filter(|path| !path.as_os_str().as_encoded_bytes().starts_with(db.as_os_str().as_encoded_bytes()));
    for path in own.chain(beside.iter().cloned()) {
        hash.update(format!("{:?}\n", std::fs::read(path).ok().map(Sha256::digest)));
    }
    Some(Saved(hash.finalize().into()))
}

fn every_row(connection: &rusqlite::Connection, query: &str) -> rusqlite::Result<Vec<Vec<rusqlite::types::Value>>> {
    let mut query = connection.prepare(query)?;
    let columns = query.column_count();
    query.query_map([], |row| (0..columns).map(|at| row.get(at)).collect())?.collect()
}

/// An absent database on a new computer is empty. An unreadable database or migration
/// record is unknown, even if the fallback path for a failed migration doesn't exist.
pub(crate) fn current_credentials(home: &Path) -> Option<BTreeSet<(String, String)>> {
    let database = match kuvo_store::home::read_native_opencode(home).ok()? {
        Some(native) => native.database,
        None => kuvo_store::home::legacy_opencode_database(home),
    };
    if !database.try_exists().ok()? {
        return Some(BTreeSet::new());
    }
    let connection = open(&database)?;
    let mut statement = connection.prepare(
        "SELECT integration_id, id FROM credential WHERE active = 1 AND integration_id IS NOT NULL"
    ).ok()?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).ok()?;
    rows.collect::<Result<_, _>>().ok()
}

fn native_credentials(home: &Path) -> Option<BTreeSet<(String, String, i64)>> {
    let native = kuvo_store::home::native_opencode(home)?;
    let connection = open(&native.database)?;
    let mut statement = connection.prepare(
        "SELECT integration_id, id, time_updated FROM credential WHERE active = 1 AND integration_id IS NOT NULL"
    ).ok()?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).ok()?;
    rows.collect::<Result<_, _>>().ok()
}

/// Sign-ins from another OpenCode process do not arrive on this server's SSE
/// stream. Re-read the catalog on a picker open if its credential identity changed.
pub(crate) fn native_credentials_changed(home: &Path) -> bool {
    let Some(current) = native_credentials(home) else { return false; };
    let kept = std::fs::read(file(home)).ok()
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok());
    kept.is_none_or(|kept| kept.native_credentials.as_ref() != Some(&current))
}

/// Actual active model-provider credentials, even when the saved model catalog
/// was reconstructed from disk and its synthesized connection arrays are empty.
pub(super) fn checked_provider_sign_in(home: &Path) -> Option<bool> {
    let signed: BTreeSet<_> = current_credentials(home)?.into_iter()
        .map(|(id, _)| id).filter(|id| !super::is_search_integration(id)).collect();
    if signed.is_empty() {
        return Some(false);
    }
    // Use a kept catalog only to tell providers from app integrations. Only
    // the current credential rows can say whether a provider is signed in.
    let saved = std::fs::read(file(home)).ok()
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok());
    if saved.is_some_and(|kept| kept.raw.models.iter().any(|row| {
        row["providerID"].as_str().is_some_and(|id| signed.contains(id))
    })) {
        return Some(true);
    }
    let known = catalog(&open(&database(home))?)?;
    Some(signed.iter().any(|id| known.contains_key(id)))
}

/// A model OpenCode offers without asking anything more of it: one that chats with tools, not
/// retired or early, and (for OpenCode's own provider, with no sign-in) free.
fn offerable(provider: &str, model: &Known) -> bool {
    let chats = model.kind.as_str().is_none_or(|kind| kind == "chat");
    let tools = model.capabilities["tools"] != false
        && model.capabilities["tools"]["supported"] != false && model.tool_call != false;
    let settled = !matches!(model.status.as_str(), Some("deprecated" | "alpha" | "beta"));
    let free = || {
        if let Some(costs) = model.cost.as_array() {
            return !costs.is_empty() && costs.iter().all(|cost| {
                cost["input"].as_f64() == Some(0.0) && cost["output"].as_f64() == Some(0.0)
            });
        }
        let price = |side: &str| model.cost["text"][side]["price"].as_f64();
        price("input") == Some(0.0) && price("output") == Some(0.0)
    };
    model.enabled != Some(false) && chats && tools && settled && (provider != "opencode" || free())
}

/// The picker's answers made from what's on disk: the models its agent offered (`offered`), or
/// else those of the providers signed in to and OpenCode's free ones. Only what OpenCode would
/// offer: one it's unsure of is left out.
fn made(database: &Path, offered: Option<&[(String, String, String)]>) -> Option<Raw> {
    let connection = database.is_file().then(|| open(database)).flatten();
    let catalog = connection.as_ref().and_then(catalog).unwrap_or_default();
    let mut models: BTreeMap<(String, String), Value> = BTreeMap::new();
    let row = |provider: &str, id: &str, name: &str, known: Option<&Known>| {
        let mut row = json!({"providerID": provider, "id": id, "name": name, "enabled": true});
        if let Some(known) = known {
            if let Some(family) = known.family.as_str() {
                row["family"] = json!(family);
            }
            if let Some(kind) = known.kind.as_str() {
                row["type"] = json!(kind);
            }
            let released = known.release_date.as_str().and_then(|day| {
                format!("{day}T00:00:00Z").parse::<jiff::Timestamp>().ok()
            });
            if known.time["released"].is_i64() {
                row["time"] = known.time.clone();
            } else if let Some(released) = released {
                row["time"] = json!({"released": released.as_millisecond()});
            }
            if known.variants.is_array() {
                row["variants"] = known.variants.clone();
            }
            if known.cost.is_array() {
                row["cost"] = known.cost.clone();
            }
            if !known.limit.is_null() {
                row["limit"] = known.limit.clone();
            }
        }
        row
    };
    match offered {
        Some(offered) => {
            for (provider, id, name) in offered {
                let known = catalog.get(provider).and_then(|entry| entry.models.get(id));
                models.insert((provider.clone(), id.clone()), row(provider, id, name, known));
            }
        }
        None => {
            let connection = connection.as_ref()?;
            let mut providers = signed_in(connection);
            providers.insert("opencode".into());
            for provider in providers {
                let Some(listed) = catalog.get(&provider) else {
                    continue;
                };
                for (id, model) in listed.models.iter().filter(|(_, model)| offerable(&provider, model)) {
                    let name = model.name.as_str().unwrap_or(id);
                    models.insert((provider.clone(), id.clone()), row(&provider, id, name, Some(model)));
                }
            }
        }
    }
    if models.is_empty() {
        return None;
    }
    let providers: BTreeSet<&str> = models.keys().map(|(provider, _)| provider.as_str()).collect();
    let accounts = providers
        .iter()
        .map(|provider| {
            let name = catalog.get(*provider).and_then(|entry| entry.name.as_str()).unwrap_or(provider);
            json!({"id": provider, "name": name, "methods": [], "connections": []})
        })
        .collect();
    Some(Raw {
        providers: providers.iter().map(|provider| json!({"id": provider})).collect(),
        models: models.into_values().collect(),
        accounts,
        fallback: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_computer_and_an_unreadable_sign_in_have_different_answers() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(checked_provider_sign_in(home.path()), Some(false));
        let migration = home.path().join("data/opencode-native-migration.json");
        std::fs::create_dir_all(migration.parent().unwrap()).unwrap();
        std::fs::write(&migration, "{").unwrap();
        assert_eq!(checked_provider_sign_in(home.path()), None);
        std::fs::remove_file(migration).unwrap();
        let db = database(home.path());
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let writer = rusqlite::Connection::open(db).unwrap();
        assert_eq!(checked_provider_sign_in(home.path()), None);
        writer.execute_batch("CREATE TABLE credential(id TEXT PRIMARY KEY, integration_id TEXT, active INTEGER);").unwrap();
        assert_eq!(checked_provider_sign_in(home.path()), Some(false));
    }

    /// A database as OpenCode keeps one: its catalog, and sign-ins.
    fn opencode_database(home: &Path, signed_in: &[&str]) {
        let path = home.join("data/opencode/opencode.db");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE kv (key text PRIMARY KEY, value text NOT NULL, time_created integer NOT NULL, time_updated integer NOT NULL);
                 CREATE TABLE credential (id text PRIMARY KEY, integration_id text, label text NOT NULL, value text NOT NULL, connector_id text, method_id text, active integer, time_created integer NOT NULL, time_updated integer NOT NULL);",
            )
            .unwrap();
        let free = json!({"text": {"input": {"price": 0}, "output": {"price": 0}}});
        let paid = json!({"text": {"input": {"price": 1}, "output": {"price": 2}}});
        let body = json!({
            "opencode": {"name": "OpenCode Zen", "models": {
                "big-pickle": {"name": "Big Pickle", "type": "chat", "cost": free, "release_date": "2026-01-02"},
                "paid-one": {"name": "Paid One", "type": "chat", "cost": paid}}},
            "opencode-go": {"name": "OpenCode Go", "models": {
                "deepseek-v4.1-flash": {"name": "DeepSeek V4.1 Flash", "type": "chat", "cost": paid},
                "old-one": {"name": "Old One", "status": "deprecated"},
                "no-tools": {"name": "No Tools", "capabilities": {"tools": {"supported": false}}},
                "pictures": {"name": "Pictures", "type": "image"}}},
            "anthropic": {"name": "Anthropic", "models": {"claude": {"name": "Claude"}}},
        });
        let kept = json!({"updatedAt": 1, "body": body.to_string()}).to_string();
        connection.execute("INSERT INTO kv VALUES ('models-dev:v2:catalog', ?1, 1, 1)", [kept]).unwrap();
        for (index, provider) in signed_in.iter().enumerate() {
            connection
                .execute(
                    "INSERT INTO credential VALUES (?1, ?2, 'me', '{}', NULL, NULL, 1, 1, 1)",
                    rusqlite::params![format!("c{index}"), provider],
                )
                .unwrap();
        }
        connection
            .execute("INSERT INTO credential VALUES ('gone', 'anthropic', 'me', '{}', NULL, NULL, 0, 1, 1)", [])
            .unwrap();
    }

    fn ids(raw: &Raw) -> Vec<String> {
        raw.models.iter().map(|model| format!("{}/{}", model["providerID"].as_str().unwrap(), model["id"].as_str().unwrap())).collect()
    }

    fn v7(home: &Path) {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;

        let body = json!([
            {"info":{"id":"opencode-go","name":"Go"}, "models":[
                {"id":"flash","name":"Flash 1214","type":"chat","family":"flash",
                 "capabilities":{"tools":true},"time":{"released":1797206400000_i64},
                 "limit":{"context":1000000},"variants":[{"id":"high"}]},
                {"id":"other","capabilities":{"tools":false}}
            ]},
            {"info":{"id":"opencode","name":"Zen"}, "models":[
                {"id":"free","cost":[{"input":0,"output":0}]},
                {"id":"paid","cost":[{"input":0,"output":1}]}
            ]}
        ]);
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(body.to_string().as_bytes()).unwrap();
        let value = json!({"base":STANDARD.encode(gzip.finish().unwrap())});
        rusqlite::Connection::open(database(home)).unwrap()
            .execute("INSERT INTO kv VALUES ('models-dev:v7:catalog', ?1, 2, 2)", [value.to_string()])
            .unwrap();
    }

    #[test]
    fn current_catalog_supplies_signed_in_and_free_models_before_older_catalogs() {
        let home = tempfile::tempdir().unwrap();
        opencode_database(home.path(), &["opencode-go"]);
        v7(home.path());
        let (_, raw) = read(home.path()).unwrap();
        assert_eq!(ids(&raw), ["opencode/free", "opencode-go/flash"]);
        assert_eq!(raw.accounts[1]["name"], "Go");
        assert_eq!(raw.models[1]["name"], "Flash 1214");
        assert_eq!(raw.models[1]["time"]["released"], 1797206400000_i64);
        assert_eq!(raw.models[1]["variants"][0]["id"], "high");
    }

    #[test]
    fn newer_agent_list_updates_matching_models_without_losing_live_fields() {
        let home = tempfile::tempdir().unwrap();
        opencode_database(home.path(), &["opencode-go"]);
        v7(home.path());
        let own = Raw {
            models: vec![
                json!({"providerID":"opencode-go","id":"flash","name":"Flash 1214","limit":{"context":1}}),
                json!({"providerID":"custom","id":"a/b","name":"Old","aliases":["preferred"]}),
            ],
            fallback: Some(json!({"providerID":"custom","id":"a/b"})),
            ..Raw::default()
        };
        keep(home.path(), &own);
        let offered = agent_file(home.path());
        std::fs::create_dir_all(offered.parent().unwrap()).unwrap();
        std::fs::write(&offered, json!({"models":[
            {"id":"opencode-go/flash","name":"Flash 1214"},
            {"id":"custom/a/b","name":"custom/New"}
        ]}).to_string()).unwrap();
        let (_, raw) = read(home.path()).unwrap();
        assert_eq!(ids(&raw), ids(&own));
        assert_eq!(raw.models[1]["name"], "New");
        assert_eq!(raw.models[1]["aliases"], own.models[1]["aliases"]);
        assert_eq!(raw.models[0]["limit"]["context"], 1000000);
        assert_eq!(raw.fallback, own.fallback);
        std::fs::remove_file(offered).unwrap();
        assert_eq!(read(home.path()).unwrap().1, raw);
    }

    #[test]
    fn where_opencode_never_ran_nothing_is_kept_or_made() {
        let home = tempfile::tempdir().unwrap();
        assert!(!known(home.path()));
        assert_eq!(read(home.path()), None);
        assert!(!file(home.path()).exists());
    }

    #[test]
    fn where_it_ran_its_signed_in_providers_and_free_models_are_made_from_disk_once() {
        let home = tempfile::tempdir().unwrap();
        opencode_database(home.path(), &["opencode-go"]);
        let (source, raw) = read(home.path()).unwrap();
        assert_eq!(source, Source::Disk);
        // Only what it would offer: not a retired or tool-less model, not a paid Zen one without
        // a sign-in, not a provider signed out of.
        assert_eq!(ids(&raw), ["opencode/big-pickle", "opencode-go/deepseek-v4.1-flash"]);
        assert_eq!(raw.models[0]["time"]["released"], 1_767_312_000_000_i64);
        assert_eq!(raw.accounts[1]["name"], "OpenCode Go");
        // Kept, so the catalog isn't read again.
        assert!(file(home.path()).is_file());
        std::fs::remove_file(home.path().join("data/opencode/opencode.db")).unwrap();
        assert_eq!(read(home.path()).unwrap().1, raw);
    }

    #[test]
    fn the_models_its_agent_offered_replace_a_list_made_from_disk_and_its_own_answers_replace_both() {
        let home = tempfile::tempdir().unwrap();
        opencode_database(home.path(), &[]);
        let offered = agent_file(home.path());
        std::fs::create_dir_all(offered.parent().unwrap()).unwrap();
        std::fs::write(&offered, json!({"credential": "opencode", "models": [
            {"id": "opencode-go/deepseek-v4.1-flash", "name": "opencode-go/DeepSeek V4.1 Flash"},
            {"id": "standin/scripted", "name": "standin/Scripted"}]}).to_string()).unwrap();
        let (source, raw) = read(home.path()).unwrap();
        assert_eq!(source, Source::Agent);
        assert_eq!(ids(&raw), ["opencode-go/deepseek-v4.1-flash", "standin/scripted"]);
        assert_eq!(raw.models[0]["name"], "DeepSeek V4.1 Flash");
        let own = Raw { providers: vec![json!({"id": "x"})], models: vec![json!({"providerID": "x", "id": "y"})], ..Raw::default() };
        keep(home.path(), &own);
        assert_eq!(read(home.path()), Some((Source::Engine, own)));
    }
}
