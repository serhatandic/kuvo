//! A one-way cutover from Kuvo's old contained OpenCode database. The old
//! conversation server must have stopped before entry; the caller holds the
//! normal server's start gate. The terminal's database is never replaced.
//! Import through OpenCode's own APIs, preserving IDs and the terminal's
//! active credentials. The source and a consistent private snapshot remain until everything in
//! them was found in the terminal's database (`old_store`).
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_os::platform::{Environment, Platform, env_value};
use kuvo_store::{files, locks::OwnedLock};
use reqwest::Method;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{OpenCodeProgram, Server, server::Use};

pub(super) const MARKER: &str = "data/opencode-native-migration.json";
const COMPLETED: &str = "data/opencode-native-complete-v1";
pub(super) const SNAPSHOT: &str = "data/opencode-migration/private.db";
pub(super) const WORKING: &str = "data/opencode-migration/working.db";
const WAIT: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
pub(super) struct Journal {
    version: u32,
    pub(super) database: PathBuf,
    pub(super) source: PathBuf,
    pub(super) complete: bool,
    pub(super) sessions: BTreeSet<String>,
    pub(super) credentials: BTreeSet<String>,
    #[serde(default)]
    pending_credentials: BTreeSet<String>,
    #[serde(default)]
    retained_credentials: BTreeMap<String, String>,
    #[serde(default)]
    unknown_credentials_retained: bool,
    #[serde(default)]
    legacy_auth_retained: bool,
}

impl Journal {
    /// The move's record, where this version can read it.
    pub(super) fn read(home: &Path) -> io::Result<Option<Self>> {
        Ok(files::read_json::<Self>(&home.join(MARKER))?
            .filter(|journal| journal.version == 1 && journal.database.is_absolute() && journal.source.is_absolute()))
    }

    fn save(&self, home: &Path) -> io::Result<()> {
        if self.complete {
            files::write_secret(&home.join(COMPLETED), b"1")?;
        }
        files::write_secret(
            &home.join(MARKER),
            &serde_json::to_vec(self).map_err(io::Error::other)?,
        )
    }
}

fn failed(message: &'static str) -> io::Error {
    io::Error::other(message)
}

fn database(env: &Environment) -> io::Result<PathBuf> {
    let data = env_value(Platform::current(), env, "XDG_DATA_HOME")
        .map(PathBuf::from)
        .ok_or_else(|| failed("OpenCode's data folder could not be found."))?
        .join("opencode");
    let name = env_value(Platform::current(), env, "OPENCODE_DB")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| "opencode.db".into());
    let path = data.join(&name);
    if name == Path::new(":memory:") || !path.is_absolute() {
        return Err(failed("OpenCode needs a persistent database."));
    }
    Ok(resolved_database(path))
}

/// Compare native stores using the same paths the migration journal records.
/// Windows canonical paths include the verbatim prefix.
pub(super) fn resolved_database(path: PathBuf) -> PathBuf {
    // Resolve existing ancestors, including symlinks. The file might not be
    // made yet; a missing file must not conceal an alias of the native store.
    for parent in path.ancestors() {
        if let Ok(resolved) = parent.canonicalize() {
            let suffix = path.strip_prefix(parent).expect("ancestor");
            return if suffix.as_os_str().is_empty() { resolved } else { resolved.join(suffix) };
        }
    }
    path
}

pub(super) fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (kuvo_os::files::file_stamp(a), kuvo_os::files::file_stamp(b)) {
        (Ok(a), Ok(b)) => a.device == b.device && a.file == b.file,
        _ => false,
    }
}

fn readonly(path: &Path) -> io::Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| failed("OpenCode's old database could not be read."))?;
    db.busy_timeout(Duration::from_secs(5))
        .map_err(|_| failed("OpenCode's old database is busy."))?;
    Ok(db)
}

fn snapshot(source: &Path, dest: &Path) -> io::Result<()> {
    if dest.is_file() {
        return Ok(());
    }
    let folder = dest.parent().expect("snapshot folder");
    files::private_folder(folder)?;
    let temporary = tempfile::NamedTempFile::new_in(folder)?;
    let path = temporary
        .path()
        .to_str()
        .ok_or_else(|| failed("OpenCode's backup path is invalid."))?;
    readonly(source)?
        .execute("VACUUM INTO ?1", [path])
        .map_err(|_| failed("OpenCode's old database could not be backed up."))?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(dest)
        .map_err(|_| failed("OpenCode's database backup could not be saved."))?;
    files::sync_parent(dest)
}

/// COMPAT(2027-03-11): Read every legacy session from the snapshot rather than rely on the paged
/// project list endpoint (which omits children and archived projects).
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn sessions(path: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let db = readonly(path)?;
    let bad = |_| failed("OpenCode's old conversation inventory could not be read.");
    // Standalone v2 blobs have their own sidecar files, unlike inline
    // attachments in the projected transcript. The import API accepts the
    // latter; until the former are supported, refuse rather than lose them.
    let has_blobs: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='blob_v2')",
            [],
            |r| r.get(0),
        )
        .map_err(bad)?;
    if has_blobs
        && db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM blob_v2 WHERE session_id IS NOT NULL)",
                [],
                |r| r.get::<_, bool>(0),
            )
            .map_err(bad)?
    {
        return Err(failed(
            "OpenCode's old conversations contain standalone attachments that cannot yet be moved. The originals have been kept.",
        ));
    }
    let mut statement = db
        .prepare("SELECT id, parent_id, directory FROM session_v2")
        .map_err(bad)?;
    let rows = statement
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (
                    r.get::<_, Option<String>>(1)?,
                    PathBuf::from(r.get::<_, String>(2)?),
                ),
            ))
        })
        .map_err(bad)?
        .collect::<Result<BTreeMap<_, _>, _>>()
        .map_err(bad)?;
    let mut pending = rows;
    let mut ordered = Vec::with_capacity(pending.len());
    let mut seen = BTreeSet::new();
    while !pending.is_empty() {
        let next: Vec<_> = pending
            .iter()
            .filter(|(_, (parent, _))| parent.as_ref().is_none_or(|id| seen.contains(id)))
            .map(|(id, _)| id.clone())
            .collect();
        if next.is_empty() {
            return Err(failed(
                "OpenCode's old conversations contain an unresolved parent.",
            ));
        }
        for id in next {
            let (_, directory) = pending.remove(&id).expect("pending session");
            if !directory.is_absolute() {
                return Err(failed("OpenCode's old conversation directory is invalid."));
            }
            seen.insert(id.clone());
            ordered.push((id, directory));
        }
    }
    Ok(ordered)
}

async fn request(
    used: &Use,
    method: Method,
    path: &str,
    body: Option<&Value>,
    directory: Option<&Path>,
) -> io::Result<Value> {
    // Never return an upstream error message that might include a secret or
    // a conversation's contents.
    let answer = used
        .call_for(method, path, body, directory, WAIT)
        .await
        .map_err(|_| failed("OpenCode couldn't complete the migration request."))?;
    answer
        .get("data")
        .cloned()
        .ok_or_else(|| failed("OpenCode returned an unreadable migration result."))
}

fn export_route(id: &str) -> String {
    format!(
        "api/experimental/session/{}/export?sanitize=false",
        percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC)
    )
}

async fn existing_session(used: &Use, id: &str, directory: &Path) -> io::Result<Option<Value>> {
    match used
        .call_for(Method::GET, &export_route(id), None, Some(directory), WAIT)
        .await
    {
        Ok(answer) => answer
            .get("data")
            .cloned()
            .map(Some)
            .ok_or_else(|| failed("OpenCode returned an unreadable conversation export.")),
        Err(error) if error.status == Some(404) => Ok(None),
        Err(_) => Err(failed(
            "OpenCode couldn't check the destination conversation.",
        )),
    }
}

fn same_session(old: &Value, imported: &Value) -> bool {
    old["messages"].is_array()
        && old["messages"] == imported["messages"]
        && [
            "id", "title", "location", "parentID", "agent", "model", "metadata",
        ]
        .into_iter()
        .all(|field| old["info"][field] == imported["info"][field])
}

async fn move_sessions(
    home: &Path,
    journal: &mut Journal,
    inventory: Vec<(String, PathBuf)>,
    old: &Use,
    native: &Use,
) -> io::Result<()> {
    for (id, directory) in inventory {
        if journal.sessions.contains(&id) {
            continue;
        }
        let source = request(old, Method::GET, &export_route(&id), None, Some(&directory)).await?;
        if source["info"]["id"] != id || !source["messages"].is_array() {
            return Err(failed("OpenCode returned an incomplete old conversation."));
        }
        // Location is a separate top-level import field; omitting it causes
        // the server to relocate the conversation to its current directory.
        let body = json!({"info":source["info"],"messages":source["messages"],"location":source["info"]["location"]});
        if existing_session(native, &id, &directory).await?.is_none() {
            // Even a lost response can have committed. Re-read by the same ID.
            let _ = request(
                native,
                Method::POST,
                "api/experimental/session/import",
                Some(&body),
                Some(&directory),
            )
            .await;
        }
        let imported = existing_session(native, &id, &directory).await?;
        if !imported
            .as_ref()
            .is_some_and(|answer| same_session(&source, answer))
        {
            return Err(failed(
                "OpenCode couldn't verify the migrated conversation. Its original has been kept.",
            ));
        }
        journal.sessions.insert(id);
        journal.save(home)?;
    }
    Ok(())
}

// A provider name alone isn't a safe endpoint identity. Like the retired
// external-key import, accept ordinary built-in catalogue providers only,
// and reject overrides or arbitrary plugins at either end.
fn standard_provider(folder: &Path, provider: &str) -> bool {
    let check = |path: &Path| {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        };
        let Ok(config) = kuvo_store::settings::settings_object(&bytes) else {
            return false;
        };
        !["provider", "providers", "integration", "integrations"]
            .into_iter()
            .any(|field| {
                config[field].get(provider).is_some()
                    || (!config[field].is_null() && !config[field].is_object())
            })
            && !["plugin", "plugins"].into_iter().any(|field| {
                !config[field].is_null() && config[field].as_array().is_none_or(|p| !p.is_empty())
            })
    };
    ["opencode.json", "opencode.jsonc"]
        .into_iter()
        .all(|name| check(&folder.join(name)))
        && ["plugin", "plugins"]
            .into_iter()
            .all(|name| match fs::read_dir(folder.join(name)) {
                Ok(mut entries) => entries.next().is_none(),
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            })
}

fn provider_safe(home: &Path, env: &Environment, provider: &str) -> bool {
    let platform = Platform::current();
    let configured = env_value(platform, env, "XDG_CONFIG_HOME").map(PathBuf::from);
    configured.is_some_and(|folder| standard_provider(&folder.join("opencode"), provider))
        && [
            "OPENCODE_CONFIG",
            "OPENCODE_CONFIG_DIR",
            "OPENCODE_CONFIG_CONTENT",
        ]
        .into_iter()
        .all(|key| env_value(platform, env, key).is_none_or(|v| v.is_empty()))
        && [
            home.join("workspace"),
            home.join("workspace/.opencode"),
            home.join("box"),
        ]
        .iter()
        .all(|folder| standard_provider(folder, provider))
}

async fn rows(used: &Use, path: &str) -> io::Result<Vec<Value>> {
    let answer = request(used, Method::GET, path, None, None).await?;
    answer
        .as_array()
        .cloned()
        .ok_or_else(|| failed("OpenCode's sign-ins could not be read."))
}

async fn providers(used: &Use) -> io::Result<Vec<Value>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let result = rows(used, "api/integration").await?;
        if !result.is_empty() {
            return Ok(result);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(failed("OpenCode's providers have not loaded yet."));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn has_method(providers: &[Value], provider: &str, kind: &str, method_id: Option<&str>) -> bool {
    providers.iter().any(|row| {
        row["id"] == provider
            && row["metadata"]["source"] != "mcp"
            && row["methods"].as_array().is_some_and(|methods| {
                methods.iter().any(|method| {
                    method["type"] == kind && method_id.is_none_or(|id| method["id"] == id)
                })
            })
    })
}

fn same_credential(a: &Value, b: &Value) -> bool {
    a["integrationID"] == b["integrationID"]
        && (a["value"] == b["value"]
            || (a["value"]["type"] == "oauth"
                && b["value"]["type"] == "oauth"
                && a["value"]["methodID"] == b["value"]["methodID"]
                && a["value"]["refresh"].as_str().is_some_and(|refresh| {
                    !refresh.is_empty() && b["value"]["refresh"] == refresh
                })))
}

async fn move_credentials(
    home: &Path,
    journal: &mut Journal,
    old: &Use,
    native: &Use,
    private_env: &Environment,
    native_env: &Environment,
) -> io::Result<()> {
    let Ok(mut source) = rows(old, "api/credential").await else {
        journal.unknown_credentials_retained = true;
        return journal.save(home);
    };
    if source.is_empty() {
        return Ok(());
    }
    let (from, to) = tokio::join!(providers(old), providers(native));
    // An integration with no credentials automatically activates its first
    // credential. Put the old active one first, not an arbitrary inactive key.
    source.sort_by_key(|r| r["active"] != true);
    for credential in source {
        let Some(id) = credential["id"].as_str() else {
            journal.unknown_credentials_retained = true;
            journal.save(home)?;
            continue;
        };
        if journal.credentials.contains(id) || journal.retained_credentials.contains_key(id) {
            continue;
        }
        let provider = credential["integrationID"].as_str().unwrap_or_default();
        let kind = credential["value"]["type"].as_str().unwrap_or_default();
        let method = credential["value"]["methodID"].as_str();
        let own_oauth = kind == "oauth"
            && method.is_some_and(|id|
            // These are connections to another tool's sign-in, not an
            // independently renewable OpenCode credential.
            !id.contains("sharing") && !id.contains("external"));

        let outcome = async {
            let destination = rows(native, "api/credential").await.ok()?;
            if let Some(collision) = destination.iter().find(|row| row["id"] == id) {
                return (same_credential(collision,&credential)
                    // The old value could have been refreshed after the
                    // pending ID was imported. Do not restore stale tokens.
                    || (journal.pending_credentials.contains(id) && own_oauth
                        && collision["integrationID"] == provider
                        && collision["value"]["type"] == "oauth"
                        && collision["value"]["methodID"] == credential["value"]["methodID"])).then_some(());
            }
            if destination.iter().any(|row| same_credential(row,&credential)) {
                return Some(());
            }
            // Both supported releases coordinate OAuth refresh on the native
            // state directory by credential ID, and reload the current row
            // while holding that lock. Keep the same ID, wait until the old
            // renewal owner stops, and never clone external token sharing.
            if (kind != "key" && !own_oauth) || provider.is_empty()
                || !provider_safe(home, private_env, provider)
                || !provider_safe(home, native_env, provider)
                || !["OPENCODE_MODELS_PATH", "OPENCODE_MODELS_URL"].into_iter().all(|key|
                    env_value(Platform::current(),private_env,key) == env_value(Platform::current(),native_env,key))
                || !from.as_ref().is_ok_and(|rows| has_method(rows,provider,kind,method))
                || !to.as_ref().is_ok_and(|rows| has_method(rows,provider,kind,method))
                || journal.pending_credentials.contains(id)
            {
                return None;
            }
            let previous_active: BTreeSet<_> = destination.iter()
                .filter(|row| row["integrationID"] == provider && row["active"] == true)
                .filter_map(|r| r["id"].as_str().map(str::to_owned)).collect();
            // The first stored credential is always activated by upstream.
            // Don't accidentally activate a dormant source key, or displace
            // a terminal's existing env/external connection with it.
            if previous_active.is_empty()
                && (credential["active"] != true || to.as_ref().is_ok_and(|providers|
                    providers.iter().find(|row| row["id"] == provider)
                        .and_then(|row| row["connections"].as_array())
                        .is_some_and(|rows| rows.iter().any(|row| row["type"] != "credential"))))
            {
                return None;
            }
            // Write ahead of the API request: after a crash, the ID might
            // have been created and then explicitly disconnected. An absent
            // ID in that ambiguous case must not be created again.
            journal.pending_credentials.insert(id.to_owned());
            journal.save(home).ok()?;
            // activate=false has an atomic check in OpenCode: an existing
            // active credential is never replaced, even by a concurrent import.
            let body = json!({"id":id,"integrationID":provider,"label":credential["label"],"value":credential["value"],"activate":false});
            let _ = request(native, Method::POST, "api/credential", Some(&body), None).await;
            let destination = rows(native,"api/credential").await.ok()?;
            (destination.iter().any(|row| row["id"] == id && row["integrationID"] == provider)
                && previous_active.iter().all(|active| destination.iter().any(|row| row["id"] == *active && row["active"] == true))).then_some(())
        }.await;
        journal.pending_credentials.remove(id);
        if outcome.is_some() {
            journal.credentials.insert(id.to_owned());
        } else {
            journal
                .retained_credentials
                .insert(id.to_owned(), provider.to_owned());
        }
        journal.save(home)?;
    }
    Ok(())
}

/// A record that has not been confirmed dead keeps its old program. Process
/// command lines alone are not proof: the executable can be invoked by an alias.
pub(super) fn legacy_records_quiet(home: &Path) -> io::Result<bool> {
    use kuvo_os::process::{ProcessIdentity, ProcessState};
    for name in [
        "run/engine.json",
        "run/agents/opencode/server.json",
        "run/agents/opencode-migration-private/server.json",
    ] {
        let Some(record) = files::read_json::<Value>(&home.join(name))? else { continue };
        if name == "run/agents/opencode/server.json"
            && record["nativeExecutable"].is_string()
        {
            continue;
        }
        let Some(pid) = record["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()) else {
            return Ok(false);
        };
        let dead = if let Some(start) = record["startIdentity"].as_str() {
            ProcessIdentity { pid, start_identity: start.to_owned() }.state() == ProcessState::Stale
        } else {
            matches!(ProcessIdentity::read(pid), Ok(None))
        };
        if !dead {
            return Ok(false);
        }
    }
    Ok(true)
}

/// COMPAT(2027-03-11): A legacy program is a native binary from npm, never a database, script
/// or text file. Preserve repurposed paths even if the journal predates a
/// change to the user's native database override.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn distribution_file(path: &Path) -> io::Result<bool> {
    let mut magic = [0; 4];
    let mut file = fs::File::open(path)?;
    if let Err(err) = file.read_exact(&mut magic) {
        return if err.kind() == io::ErrorKind::UnexpectedEof { Ok(false) } else { Err(err) };
    }
    if path.file_name() == Some(std::ffi::OsStr::new("engine.tgz")) {
        return Ok(magic.starts_with(&[0x1f, 0x8b, 8]));
    }
    Ok(magic.starts_with(b"MZ")
        || magic == *b"\x7fELF"
        || matches!(u32::from_be_bytes(magic),
            0xfeedface | 0xfeedfacf | 0xcefaedfe | 0xcffaedfe |
            0xcafebabe | 0xbebafeca | 0xcafebabf | 0xbfbafeca))
}

/// Remove only named distribution files, not arbitrary contents of the old
/// engine directories. Neither the private source nor the terminal database
/// may be unlinked, even if the user chose an unusual database filename.
fn retire_file(path: &Path, journal: &Journal, computer_program: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file()
            && !same_file(path, computer_program)
            && !same_file(path, &journal.source)
            && !same_file(path, &journal.database)
            && distribution_file(path)? =>
        {
            files::remove_file_synced(path)?;
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    Ok(())
}

fn directory(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_dir()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub(super) fn remove_if_empty(path: &Path) -> io::Result<()> {
    if fs::read_dir(path)?.next().is_none() {
        files::remove_empty_dir_synced(path)?;
    }
    Ok(())
}

fn retire_directory(engine: &Path, journal: &Journal, computer_program: &Path, installer: bool) -> io::Result<bool> {
    if !directory(engine)? {
        return Ok(true);
    }
    if computer_program.starts_with(engine.canonicalize()?)
        || kuvo_os::process::program_running_in(engine)
    {
        return Ok(false);
    }
    let program = if cfg!(windows) { "opencode.exe" } else { "opencode" };
    let mut done = true;
    for entry in fs::read_dir(engine)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let folder = entry.path();
        if name.split('.').count() == 3
            && name.split('.').all(|part| part.parse::<u64>().is_ok())
        {
            retire_file(&folder.join(program), journal, computer_program)?;
        } else if installer && let Some(pid) = name.strip_prefix(".fetch.").and_then(|pid| pid.parse::<u32>().ok()) {
            // The old shell installer named incomplete downloads after its PID.
            // A PID that could still belong to that installer prevents removal.
            if !matches!(kuvo_os::process::ProcessIdentity::read(pid), Ok(None)) {
                done = false;
                continue;
            }
            retire_file(&folder.join("engine.tgz"), journal, computer_program)?;
            retire_file(&folder.join(program), journal, computer_program)?;
            let package = folder.join("package");
            if directory(&package)? {
                let bin = package.join("bin");
                if directory(&bin)? {
                    retire_file(&bin.join(program), journal, computer_program)?;
                    remove_if_empty(&bin)?;
                }
                remove_if_empty(&package)?;
            }
        } else {
            continue;
        }
        remove_if_empty(&folder)?;
    }
    remove_if_empty(engine)?;
    Ok(done)
}

fn installer_engine(home: &Path) -> io::Result<bool> {
    let updates = home.join("updates");
    let install = updates.join("install");
    Ok(directory(&updates)? && directory(&install)? && directory(&install.join("engine"))?)
}

/// Retire the old runtime only after the one-way cutover and the keeper's
/// trial have both completed. Return false for work that must be retried.
fn retire_programs(home: &Path, journal: &Journal, computer_program: &Path) -> io::Result<bool> {
    let old = directory(&home.join("engine"))?;
    let installer = installer_engine(home)?;
    if !old && !installer {
        return Ok(true);
    }
    if !journal.complete || home.join("run/previous").try_exists()? || !legacy_records_quiet(home)? {
        return Ok(false);
    }
    let computer_program = computer_program.canonicalize()?;
    let mut done = retire_directory(&home.join("engine"), journal, &computer_program, false)?;
    let updates = home.join("updates");
    let install = updates.join("install");
    if installer {
        // Do not race a native installer or touch the contents of a staged
        // move. Only the retired shell installer's unversioned cache is ours.
        let _install = kuvo_store::locks::try_file_lock(&updates.join(".install-media.lock"))?;
        done &= retire_directory(&install.join("engine"), journal, &computer_program, true)?;
    }
    Ok(done)
}

fn retire_after_cutover(home: &Path, journal: &Journal, computer_program: &Path) {
    // Cleanup must not make a verified cutover unusable. Retry on the next
    // quiet start, for example if Windows still had a file open.
    if let Err(err) = retire_programs(home, journal, computer_program) {
        eprintln!("Retiring Kuvo's old OpenCode programs: {err}");
    }
}

/// COMPAT(2027-03-11): Also sweep completed cutovers at resident startup, without starting OpenCode
/// or installing anything. A trial or live legacy worker can delay the sweep.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub(super) fn retire_completed(home: &Path, computer_program: &Path) -> io::Result<bool> {
    if !home.join(MARKER).try_exists()? {
        // Wait only on computers with something to reclaim. A first cutover
        // later in this resident's life may leave cleanup waiting on a holder.
        return Ok(!directory(&home.join("engine"))? && !installer_engine(home)?);
    }
    let _lock = OwnedLock::acquire(&home.join("run/agents/opencode-migration.lock"), WAIT)?;
    let Some(journal) = Journal::read(home)? else { return Ok(true) };
    retire_programs(home, &journal, computer_program)
}

/// Called only at a quiet conversation-server start. Nothing here examines
/// Claude Code, Codex or their directories; only OpenCode's own APIs are used.
pub async fn migrate(
    home: &Path,
    executable: &Path,
    private_env: &Environment,
    native_env: &Environment,
    computer_program: &Path,
) -> io::Result<()> {
    let source = database(private_env)?;
    let database = database(native_env)?;
    let _lock = OwnedLock::acquire(&home.join("run/agents/opencode-migration.lock"), WAIT)?;
    let prior = files::read_json::<Journal>(&home.join(MARKER))?;
    if prior.is_none() && home.join(COMPLETED).try_exists()? {
        return Err(failed("OpenCode's completed migration record is missing."));
    }
    let mut journal = prior.unwrap_or_else(|| Journal {
        version: 1,
        database: database.clone(),
        source: source.clone(),
        complete: false,
        sessions: BTreeSet::new(),
        credentials: BTreeSet::new(),
        pending_credentials: BTreeSet::new(),
        retained_credentials: BTreeMap::new(),
        unknown_credentials_retained: false,
        legacy_auth_retained: false,
    });
    if journal.version != 1
        || journal.database != database
        || (!journal.complete && journal.source != source)
    {
        return Err(failed(
            "OpenCode's database location changed during migration.",
        ));
    }
    if journal.complete {
        retire_after_cutover(home, &journal, computer_program);
        return Ok(());
    }
    if same_file(&source, &database) {
        // Already the terminal's database. Do not claim terminal sessions as
        // Kuvo's or copy credentials back into the same store.
        journal.complete = true;
        journal.save(home)?;
        retire_after_cutover(home, &journal, computer_program);
        return Ok(());
    }
    let backup = home.join(SNAPSHOT);
    match fs::metadata(&source) {
        // Interrupted migration can resume from its immutable backup even
        // if the original path went away afterwards.
        Err(error) if error.kind() == io::ErrorKind::NotFound && backup.is_file() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !journal.sessions.is_empty() || !journal.credentials.is_empty() {
                return Err(failed(
                    "OpenCode's migration source and backup are missing.",
                ));
            }
            if let Some(data) = env_value(Platform::current(), private_env, "XDG_DATA_HOME") {
                let old_auth = PathBuf::from(data).join("opencode/auth.json");
                // COMPAT(2027-03-11): auth.json by itself is not a supported credential store in
                // either tested v2 release; leave any nonempty historical
                // file intact rather than revive stale legacy sign-ins.
                // Goes when all supported peers, clients and rollback releases use the replacement.
                journal.legacy_auth_retained = match files::read_json::<Value>(&old_auth) {
                    Ok(None) => false,
                    Ok(Some(raw)) => raw.as_object().is_none_or(|rows| !rows.is_empty()),
                    Err(_) => true,
                };
            }
            journal.complete = true;
            journal.save(home)?;
            retire_after_cutover(home, &journal, computer_program);
            return Ok(());
        }
        Ok(meta) if meta.is_file() => {}
        _ => return Err(failed("OpenCode's old database cannot be read.")),
    }
    // A divergent external override could be another terminal's database.
    // Without exclusive source ownership do not copy it or claim its rows.
    let contained = home.canonicalize().unwrap_or_else(|_| home.to_owned());
    if !source.starts_with(&contained) {
        return Err(failed(
            "OpenCode's old and native database overrides differ. The old database has been kept.",
        ));
    }
    let _moving = kuvo_store::moving::Moving::begins(&home.join("run"));
    journal.save(home)?;
    snapshot(&source, &backup)?;
    let working = home.join(WORKING);
    snapshot(&backup, &working)?;
    let mut old_env = private_env.clone();
    old_env.retain(|key, _| {
        !key.eq_ignore_ascii_case(std::ffi::OsStr::new("OPENCODE_CONFIG_CONTENT"))
    });
    old_env.insert("OPENCODE_DB".into(), working.clone().into_os_string());
    let old = Server::migration_service(
        home,
        "private",
        OpenCodeProgram {
            executable: kuvo_store::home::opencode_executable(home)
                .unwrap_or_else(|| executable.to_owned()),
            env: old_env,
        },
    )?;
    let native = Server::migration_service(
        home,
        "native",
        OpenCodeProgram {
            executable: executable.into(),
            env: native_env.clone(),
        },
    )?;
    let result = async {
        let old_use = old.use_it().await?;
        let inventory = sessions(&working)?;
        let native_use = native.use_it().await?;
        move_sessions(home, &mut journal, inventory, &old_use, &native_use).await?;
        let mut source_env = private_env.clone();
        source_env.retain(|key, _| {
            !key.eq_ignore_ascii_case(std::ffi::OsStr::new("OPENCODE_CONFIG_CONTENT"))
        });
        move_credentials(
            home,
            &mut journal,
            &old_use,
            &native_use,
            &source_env,
            native_env,
        )
        .await
    }
    .await;
    old.stop().await;
    native.stop().await;
    result?;
    journal.complete = true;
    journal.save(home)?;
    retire_after_cutover(home, &journal, computer_program);
    Ok(())
}

#[tokio::test]
async fn fresh_setup_reads_legacy_auth_beside_the_database_after_path_resolution() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join(".kuvo-code");
    let data = scratch.path().join("native");
    fs::create_dir_all(&data).unwrap();
    // Windows canonicalization adds a verbatim prefix. Exercise the same
    // difference between the configured and recorded paths on Unix.
    #[cfg(unix)]
    let data = {
        let alias = scratch.path().join("xdg");
        std::os::unix::fs::symlink(&data, &alias).unwrap();
        alias
    };
    let env: Environment = [
        ("HOME".into(), scratch.path().into()),
        ("USERPROFILE".into(), scratch.path().into()),
        ("XDG_DATA_HOME".into(), data.clone().into()),
    ].into_iter().collect();
    let private = kuvo_store::opencode::private_environment(&home, env.clone()).unwrap();
    let native = kuvo_store::opencode::native_sign_in_environment(&home, env.clone()).unwrap();
    let executable = home.join("unused");
    migrate(&home, &executable, &private, &native, &executable).await.unwrap();
    let server = Server::new(&home, OpenCodeProgram { executable: executable.clone(), env: env.clone() });
    assert_eq!(server.legacy_auth().unwrap(), data.join("opencode/auth.json"));
    let mut changed = env;
    changed.insert("OPENCODE_DB".into(), "another.db".into());
    assert!(Server::new(&home, OpenCodeProgram { executable, env: changed }).legacy_auth().is_err());
}
