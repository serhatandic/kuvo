//! Computer-owned settings, `settings` in `settings_store`. Once they're this computer's own (`OWN`),
//! ordinary reads and changes never consult OpenCode's configuration. A trial import
//! stays open only until that update is confirmed.
//! A malformed record (including a legacy one) is data loss, not empty settings.

use crate::{files, settings_store::{self, SETTINGS}};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

/// Beside the settings, by a name none of them has: they're this computer's own from then on.
const OWN: &str = "kuvo:own";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub action: String,
    pub resource: String,
    pub effect: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// COMPAT(2027-03-11): Legacy blocks may be named policies without tool/action fields.
/// Goes when all supported peers, clients and rollback releases use the replacement.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub resource: Option<String>,
    pub effect: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Agent {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub permissions: Option<Vec<Rule>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Mcp {
    #[serde(default)]
    pub servers: BTreeMap<String, Map<String, Value>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Worktree {
    LegacyDirectory(String),
    Current {
        #[serde(default)]
        directory: Option<String>,
        #[serde(flatten)]
        extra: Map<String, Value>,
    },
}

/// Extension fields are kept intact: the config route also carries provider,
/// plugin and other third-party settings whose schema belongs to their maker.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    /// Each is read by itself (`session_rules::read`): one that can't be takes no other with it.
    #[serde(default)]
    pub permissions: Option<Vec<Value>>,
    #[serde(default)]
    pub policies: Option<Vec<Policy>>,
    #[serde(default)]
    pub agents: BTreeMap<String, Agent>,
    #[serde(default)]
    pub mcp: Mcp,
    #[serde(default)]
    pub branch_prefix: Option<String>,
    #[serde(default)]
    pub worktree: Option<Worktree>,
    #[serde(default)]
    pub default_agent: Option<String>,
    #[serde(default)]
    pub subagent_model: Option<Value>,
    #[serde(default)]
    pub commit_instructions: Option<String>,
    #[serde(default)]
    pub pull_request_instructions: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn invalid(path: &Path, why: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Couldn't read settings at {}: {why}", path.display()),
    )
}

pub fn validate(value: &Map<String, Value>) -> Result<Settings, serde_json::Error> {
    serde_json::from_value(Value::Object(value.clone()))
}

fn read(path: &Path) -> io::Result<Option<Map<String, Value>>> {
    let Some(bytes) = files::read(path)? else {
        if fs::symlink_metadata(path).is_ok() {
            return Err(invalid(path, "the file is a broken link"));
        }
        return Ok(None);
    };
    let fields = if bytes.iter().all(u8::is_ascii_whitespace) {
        Map::new()
    } else if path
        .extension()
        .is_some_and(|extension| extension == "jsonc")
    {
        settings_object(&bytes)
            .map_err(|error| invalid(path, error))?
            .as_object()
            .expect("parser accepts only objects")
            .clone()
    } else {
        serde_json::from_slice::<Map<String, Value>>(&bytes)
            .map_err(|error| invalid(path, error))?
    };
    validate(&fields).map_err(|error| invalid(path, error))?;
    Ok(Some(fields))
}

pub(crate) fn desktop_file(home: &Path) -> PathBuf {
    home.join("config/opencode/opencode.json")
}

fn legacy_exists(home: &Path) -> bool {
    [
        desktop_file(home),
        desktop_file(home).with_extension("jsonc"),
        home.join("box/opencode.json"),
        home.join("keys/settings.json"),
    ]
    .iter()
    .any(|path| path.symlink_metadata().is_ok())
}

/// `fields` as they're kept, with whether this computer has any of its own: false where it
/// started with none and nothing was chosen since.
pub(crate) fn own(mut fields: Map<String, Value>, any: bool) -> Map<String, Value> {
    fields.insert(OWN.into(), any.into());
    fields
}

pub(crate) fn checked(fields: Map<String, Value>) -> io::Result<Map<String, Value>> {
    validate(&fields).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(fields)
}

/// Whether they're this computer's by now: it started, or some were kept. One that can't be read counts.
pub fn are_its_own(home: &Path) -> bool {
    settings_store::read(home, SETTINGS).map_or(true, |kept| kept.contains_key(OWN))
}

/// Whether there are any to read: kept, or in the older files they come from.
pub fn exist(home: &Path) -> bool {
    are_its_own(home) || legacy_exists(home)
}

/// The settings, or none where this computer has none yet. Until it first starts they're read from
/// the older files. (Where it did, one of those couldn't be read then: now that it can, they're kept,
/// before OpenCode's start writes it anew.)
pub fn load(home: &Path, mac: bool) -> io::Result<Option<Map<String, Value>>> {
    let mut kept = settings_store::read(home, SETTINGS)?;
    match kept.shift_remove(OWN) {
        Some(any) => Ok(if any == true { Some(checked(kept)?) } else { None }),
        None => {
            let found = older(home, mac)?;
            if found.is_some() && home.join(settings_store::FILE).try_exists()? {
                initialize(home, mac)?;
            }
            Ok(found)
        }
    }
}

/// Changes the settings in one transaction. Nothing is saved where `change` answers with an error.
pub fn change<T>(home: &Path, mac: bool, change: impl FnOnce(&mut Map<String, Value>) -> io::Result<T>) -> io::Result<T> {
    write(home, mac, change)
}

/// Keeps `fields` in place of all there are: what a move or an older Kuvo brings along.
pub fn save(home: &Path, fields: &Map<String, Value>) -> io::Result<()> {
    settings_store::change(home, SETTINGS, |kept| {
        *kept = own(checked(fields.clone())?, true);
        Ok(())
    })
}

/// Keeps `fields` where this computer has none of its own. False: it has.
pub fn save_first(home: &Path, fields: &Map<String, Value>) -> io::Result<bool> {
    settings_store::change(home, SETTINGS, |kept| {
        let first = kept.get(OWN) != Some(&Value::Bool(true));
        if first {
            *kept = own(checked(fields.clone())?, true);
        }
        Ok(first)
    })
}

fn write<T>(home: &Path, mac: bool, change: impl FnOnce(&mut Map<String, Value>) -> io::Result<T>) -> io::Result<T> {
    settings_store::change(home, SETTINGS, |kept| {
        let (mut fields, any) = match kept.shift_remove(OWN) {
            Some(any) => (std::mem::take(kept), any == true),
            None => older(home, mac)?.map_or_else(Default::default, |fields| (fields, true)),
        };
        let made = change(&mut fields)?;
        let any = any || !fields.is_empty();
        *kept = own(checked(fields)?, any);
        Ok(made)
    })
}

/// COMPAT(2027-03-11): What the files settings were kept in before say, one over the other.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
fn older(home: &Path, mac: bool) -> io::Result<Option<Map<String, Value>>> {
    layers(home, mac, None)
}

fn layers(home: &Path, mac: bool, projection: Option<(&Path, &Map<String, Value>)>) -> io::Result<Option<Map<String, Value>>> {
    let mut found = false;
    let mut fields = Map::new();
    for source in older_files(home, mac) {
        let layer = match projection {
            Some((path, fields)) if path == source => Some(fields.clone()),
            _ => read(&source)?,
        };
        if let Some(mut layer) = layer {
            found = true;
            // File references were relative to the old config, not this one.
            // Keep the reference, not the secret it points at.
            absolutize(&mut layer, source.parent().unwrap_or(home));
            merge(&mut fields, layer);
        }
    }
    if !found {
        return Ok(None);
    }
    keep_what_was_asked(&mut fields);
    Ok(Some(fields))
}

/// COMPAT(2027-03-11): The last of your rules that matched counted there, whatever it was for: one
/// that a later one asked over goes, or it would let go here what was asked about.
/// Goes with the older files it reads.
fn keep_what_was_asked(fields: &mut Map<String, Value>) {
    let Some(Value::Array(rules)) = fields.get_mut("permissions") else { return };
    let said: Vec<(&str, &str, &str)> = rules
        .iter()
        .map(|rule| {
            let of = |name: &str| rule[name].as_str().unwrap_or_default();
            (of("action"), of("resource"), of("effect"))
        })
        .collect();
    let mut keep = crate::agent_rules::counted_in_order(&said, kuvo_os::platform::person_home().as_deref()).into_iter();
    rules.retain(|_| keep.next().unwrap_or(true));
}

/// The files settings were kept in before, in the order they go over each other.
fn older_files(home: &Path, mac: bool) -> Vec<PathBuf> {
    let global =
        if mac && std::env::var_os("KUVO_HOME").is_none_or(|given| Path::new(&given) == home) {
            std::env::var_os("KUVO_ENGINE_CONFIG")
                .filter(|given| !given.is_empty())
                .map_or_else(
                    || desktop_file(home),
                    |folder| PathBuf::from(folder).join("opencode/opencode.json"),
                )
        } else {
            desktop_file(home)
        };
    let machine = home.join("box/opencode.json");
    let older = home.join("keys/settings.json");
    // The earlier machine move folded global settings into the machine file.
    // A later projection also repeats its rules in the global file. In both
    // cases a rollback edit to the machine file replaces those rules.
    let adopted = !mac && machine.is_file()
        && (home.join("box/global-adopted").is_file() || home.join("box/opencode-projected-v1").is_file());
    let mut sources = if adopted {
        vec![global.with_extension("jsonc")]
    } else {
        vec![global.clone(), global.with_extension("jsonc")]
    };
    if !mac {
        sources.push(if machine.symlink_metadata().is_ok() {
            machine
        } else {
            older
        });
    }
    sources
}

/// The file settings can't be read from: the store's, or the older one they were still to come from.
pub fn unread(home: &Path, mac: bool) -> PathBuf {
    match settings_store::read(home, SETTINGS) {
        Ok(kept) if !kept.contains_key(OWN) => older_files(home, mac).into_iter().find(|file| read(file).is_err()),
        _ => None,
    }
    .unwrap_or_else(|| settings_store::unread(home, SETTINGS))
}

/// Takes what the older files say, where there's any. A machine still awaiting its SSH seed keeps
/// none.
pub fn bring(home: &Path, mac: bool) -> io::Result<()> {
    if !are_its_own(home) && older(home, mac)?.is_none() {
        return Ok(());
    }
    initialize(home, mac)
}

/// As this computer first starts: what the older files say is taken, and from then on they don't
/// count, also where there were none.
pub fn initialize(home: &Path, mac: bool) -> io::Result<()> {
    if crate::kuvo_updates::on_trial(home) {
        return stage(home, mac);
    }
    write(home, mac, |_| Ok(()))?;
    if !settings_store::read(home, TRIAL)?.is_empty() {
        settings_store::change(home, TRIAL, |saved| { saved.clear(); Ok(()) })?;
    }
    Ok(())
}

// COMPAT(2027-03-11): only a home first imported during a trial can go
// back to 0.7.2. Never reopen the older files of an already settled beta.
// Goes once no supported upgrade can roll back to the bridge.
const TRIAL: &str = "opencode-trial";

fn fingerprints(fields: &Map<String, Value>) -> Map<String, Value> {
    use sha2::{Digest, Sha256};
    fields.iter().map(|(name, value)| {
        (name.clone(), Value::String(hex::encode(Sha256::digest(value.to_string()))))
    }).collect()
}

/// Called before admission, while the keeper may still take the update back.
/// The receipt and the choices it covers always commit together. Compare by
/// setting, since a projection omits settings such as the branch prefix.
pub(crate) fn stage(home: &Path, mac: bool) -> io::Result<()> {
    settings_store::together(home, || {
        let kept = settings_store::read(home, SETTINGS)?;
        let mut before = settings_store::read(home, TRIAL)?;
        let first = !kept.contains_key(OWN);
        if !first && before.is_empty() {
            return Ok(());
        }
        let found = older(home, mac)?;
        let any = found.is_some();
        let mut fields = found.unwrap_or_default();
        let now = fingerprints(&fields);
        let projected = before.shift_remove("projected");
        let previous = before.get("fields").and_then(Value::as_object);
        settings_store::change(home, SETTINGS, |settings| {
            if first {
                *settings = own(checked(fields)?, any);
            } else if let Some(previous) = previous {
                let projected = projected.as_ref().and_then(Value::as_object);
                for name in previous.keys().chain(now.keys()).collect::<BTreeSet<_>>() {
                    if name == OWN || previous.get(name) == now.get(name)
                        || projected.is_some_and(|ours| ours.get(name) == now.get(name))
                    {
                        continue;
                    }
                    match fields.shift_remove(name) {
                        Some(value) => { settings.insert(name.clone(), value); }
                        None => { settings.shift_remove(name); }
                    }
                }
                if any { settings.insert(OWN.into(), true.into()); }
                validate(settings).map_err(io::Error::other)?;
            }
            Ok(())
        })?;
        settings_store::change(home, TRIAL, |receipt| {
            receipt.clear();
            receipt.insert("mac".into(), mac.into());
            receipt.insert("fields".into(), Value::Object(now));
            Ok(())
        })
    })
}

fn merge(under: &mut Map<String, Value>, over: Map<String, Value>) {
    for (name, value) in over {
        match (under.get_mut(&name), value) {
            (Some(Value::Object(previous)), Value::Object(mut next)) if name == "mcp" => {
                // Each later named MCP server replaces the earlier entry in
                // full. Never inherit credentials or a command across types.
                if let Some(Value::Object(servers)) = next.remove("servers") {
                    let entries = previous
                        .entry("servers")
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Value::Object(kept) = entries {
                        kept.extend(servers);
                    }
                }
                merge(previous, next);
            }
            (Some(Value::Array(previous)), Value::Array(next))
                if matches!(name.as_str(), "policies" | "permissions") =>
            {
                previous.extend(next)
            }
            (Some(Value::Object(previous)), Value::Object(next)) => merge(previous, next),
            (_, value) => {
                under.insert(name, value);
            }
        }
    }
}

fn absolutize(fields: &mut Map<String, Value>, folder: &Path) {
    fn visit(value: &mut Value, folder: &Path) {
        match value {
            Value::String(text) => {
                let mut rest = text.as_str();
                let mut result = String::new();
                while let Some((before, after)) = rest.split_once("{file:") {
                    let Some((name, tail)) = after.split_once('}') else {
                        break;
                    };
                    result.push_str(before);
                    result.push_str("{file:");
                    if name.starts_with("~/") || Path::new(name).is_absolute() {
                        result.push_str(name);
                    } else {
                        result.push_str(&folder.join(name).to_string_lossy());
                    }
                    result.push('}');
                    rest = tail;
                }
                result.push_str(rest);
                *text = result;
            }
            Value::Array(items) => items.iter_mut().for_each(|item| visit(item, folder)),
            Value::Object(fields) => absolutize(fields, folder),
            _ => {}
        }
    }
    fields.values_mut().for_each(|value| visit(value, folder));
}

pub fn value(home: &Path, mac: bool) -> io::Result<Value> {
    Ok(Value::Object(load(home, mac)?.unwrap_or_default()))
}

pub async fn value_async(home: &Path, mac: bool) -> io::Result<Value> {
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || value(&home, mac)).await?
}

/// Write just the settings OpenCode uses, at the moment its server starts.
/// The per-turn permission layer and Kuvo's own MCP tools are supplied by
/// the server in addition to this file.
pub fn project_opencode(home: &Path) -> io::Result<()> {
    let settings = load(home, kuvo_os::mac_box::mac_home(home))?;
    let managed_agents = crate::subagents::read(home)?.is_some();
    if settings.is_none() && !managed_agents { return Ok(()); }
    let mut settings = settings.unwrap_or_default();
    if managed_agents {
        crate::subagents::archive_opencode_markdown(home)?;
        // The agent's server receives the adapter's normalized projection in its
        // launch config, never a second copy of unconverted native model IDs.
        settings.remove("agents");
        settings.remove("default_agent");
        settings.remove("agent");
    }
    // Newly saved relative references resolve next to Kuvo's record; the
    // projection is in a different directory. Keep the canonical bytes as is.
    absolutize(&mut settings, &home.join("box"));
    // These are the only shared settings OpenCode receives from Kuvo.
    const SHARED: &[&str] = &[
        "agents",
        "default_agent",
        "mcp",
        "permissions",
        "policies",
        "skills",
    ];
    const KUVO_ONLY: &[&str] = &[
        "branch_prefix",
        "commit_instructions",
        "pull_request_instructions",
        "worktree",
        "subagent_model",
        "suggestion_model",
        "subagent_thinking",
        "suggestion_thinking",
        "consent",
    ];
    // COMPAT(2027-03-11): Legacy machine files may have included OpenCode-native configuration
    // not found in its global file. Seed those once but do not overwrite an
    // independent edit to OpenCode's configuration on subsequent launches.
    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
    const NATIVE: &[&str] = &[
        "$schema",
        "model",
        "small_model",
        "agent",
        "provider",
        "providers",
        "enabled_providers",
        "disabled_providers",
        "permission",
        "instructions",
        "plugin",
        "plugins",
        "command",
        "commands",
        "tools",
        "formatter",
        "lsp",
        "autoupdate",
        "share",
        "snapshot",
        "compaction",
        "experimental",
        "username",
        "server",
        "tui",
        "watcher",
        "keybinds",
        "logLevel",
        "theme",
    ];
    let file = desktop_file(home);
    let jsonc = file.with_extension("jsonc");
    let projected = home.join("box/opencode-projected-v1");
    let mut fields = read_opencode(&file)?.unwrap_or_default();
    let mut comments = read_opencode(&jsonc)?;
    // Keep native MCPs added after the migration. An earlier projection owned its
    // names, not every server in OpenCode's settings. Track only those names, not keys.
    let projected_mcp = home.join("box/opencode-projected-mcp-v1.json");
    let names: BTreeSet<String> = settings.get("mcp").and_then(|m| m["servers"].as_object())
        .into_iter().flat_map(|servers| servers.keys().cloned()).collect();
    let before: BTreeSet<String> = files::read(&projected_mcp)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other))
        .transpose()?.unwrap_or_else(|| names.clone());
    let independent_in = |layer: &Map<String, Value>| -> Map<String, Value> {
        layer.get("mcp").and_then(|m| m["servers"].as_object()).into_iter()
            .flat_map(|servers| servers.iter().filter(|(name, _)| !before.contains(*name) && !names.contains(*name)))
            .map(|(name, server)| (name.clone(), server.clone())).collect()
    };
    let independent = independent_in(&fields);
    if !independent.is_empty() {
        let mcp = settings.entry("mcp").or_insert_with(|| serde_json::json!({"servers": {}}));
        if let Some(mcp) = mcp.as_object_mut() {
            let servers = mcp.entry("servers").or_insert_with(|| Value::Object(Map::new()));
            if let Some(servers) = servers.as_object_mut() { servers.extend(independent); }
        }
    }
    let belongs_to_kuvo = |key: &str| SHARED.contains(&key) || KUVO_ONLY.contains(&key) || (managed_agents && key == "agent");
    // The JSONC layer used to override the JSON layer. Strip its migrated shared fields
    // as well, without moving new, independent native entries into another file.
    if let Some(layer) = comments.as_mut() {
        let original = layer.clone();
        let independent = independent_in(layer);
        layer.retain(|key, _| !belongs_to_kuvo(key));
        if !independent.is_empty() {
            layer.insert("mcp".into(), serde_json::json!({"servers": independent}));
        }
        if *layer != original {
            project_file(home, &jsonc, layer)?;
        }
    }
    fields.retain(|key, _| !belongs_to_kuvo(key));
    if !projected.is_file() {
        for key in NATIVE {
            if let Some(value) = settings.get(*key) {
                fields
                    .entry((*key).to_owned())
                    .or_insert_with(|| value.clone());
            }
        }
    }
    // (OpenCode doesn't start with a rule it can't read.)
    if let Some(Value::Array(rules)) = settings.get_mut("permissions")
        && !rules.iter().all(crate::session_rules::is_readable)
    {
        *rules = crate::session_rules::read(rules).iter().map(|rule| serde_json::json!(rule)).collect();
    }
    for key in SHARED {
        if let Some(value) = settings.get(*key) {
            fields.insert((*key).into(), value.clone());
        }
    }
    project_file(home, &file, &fields)?;
    files::write_atomic(&projected_mcp, &serde_json::to_vec(&names).map_err(io::Error::other)?)?;
    files::write_atomic(&projected, b"")
}

/// The settings files that are the person's own for an OpenCode server started with `env`, there or
/// not, in the order it reads them.
pub fn native_opencode_files(env: &kuvo_os::platform::Environment) -> Vec<PathBuf> {
    let given = |name| kuvo_os::platform::env_value(kuvo_os::platform::Platform::current(), env, name).map(PathBuf::from);
    let folders = given("XDG_CONFIG_HOME").map(|config| config.join("opencode")).into_iter().chain(given("OPENCODE_CONFIG_DIR"));
    folders.flat_map(|dir| ["opencode.json", "opencode.jsonc"].map(|name| dir.join(name))).chain(given("OPENCODE_CONFIG")).collect()
}

/// Kuvo's existing launch settings above the terminal's native config. Never
/// overlay a provider, endpoint, plugin or sign-in definition: a terminal
/// credential could otherwise be sent to the old config's endpoint.
pub fn opencode_overlay(home: &Path, env: &kuvo_os::platform::Environment) -> io::Result<Value> {
    let file = desktop_file(home);
    let mut private = read_opencode(&file)?.unwrap_or_default();
    if let Some(jsonc) = read_opencode(&file.with_extension("jsonc"))? {
        merge_fields(&mut private, jsonc);
    }
    let mut native = Map::new();
    for file in native_opencode_files(env) {
        if let Some(fields) = read_opencode(&file)? {
            merge_fields(&mut native, fields);
        }
    }
    // An old custom provider with the same native definition is fine: the
    // native config already owns it. A mismatch is not proof of identity.
    for key in ["provider", "providers", "integration", "integrations", "plugin", "plugins"] {
        if let Some(value) = private.remove(key) {
            let matched = native.get(key).is_some_and(|other| {
                match (value.as_object(), other.as_object()) {
                    (Some(private), Some(native)) => private.iter().all(|(key, value)| native.get(key) == Some(value)),
                    _ => &value == other,
                }
            });
            let empty = value.is_null() || value.as_object().is_some_and(Map::is_empty)
                || value.as_array().is_some_and(Vec::is_empty);
            if !matched && !empty {
                return Err(io::Error::other("An old OpenCode provider or plugin differs from the terminal's settings. Its original settings were kept; configure the same provider there before continuing."));
            }
        }
    }
    // Do not merge one remote MCP's native headers or OAuth grant into a
    // different private server with the same name. Kuvo's own remote servers
    // use the box's authenticated relay (and explicitly disable native OAuth).
    if let Some(servers) = private.get_mut("mcp").and_then(|mcp| mcp["servers"].as_object_mut()) {
        for (name, server) in servers.iter_mut() {
            if let Some(native_server) = native.get("mcp").and_then(|mcp| mcp["servers"].get(name)) {
                if native_server != server {
                    return Err(io::Error::other("An old OpenCode MCP server differs from the terminal's settings. Its original settings were kept."));
                }
            } else if server["type"] == "remote" && server.is_object() {
                // No native config for this endpoint: never reuse an old
                // terminal OAuth grant by integration name.
                server["oauth"] = Value::Bool(false);
            }
        }
    }
    const OVERLAY: &[&str] = &[
        "agents", "default_agent", "agent", "mcp", "permission", "permissions", "policies",
        "skills", "model", "small_model", "instructions", "command", "commands", "tools",
        "formatter", "lsp", "share", "snapshot", "compaction",
    ];
    private.retain(|key, _| OVERLAY.contains(&key.as_str()));
    // How long a folder stays open is Kuvo's to say only where the person's settings don't.
    if let Some(idle) = native.get("experimental").and_then(|flags| flags.get("location_idle_timeout")) {
        private.insert("experimental".into(), serde_json::json!({ "location_idle_timeout": idle }));
    }
    Ok(Value::Object(private))
}

fn merge_fields(base: &mut Map<String, Value>, overlay: Map<String, Value>) {
    for (key, value) in overlay {
        match (base.get_mut(&key).and_then(Value::as_object_mut), value) {
            (Some(base), Value::Object(overlay)) => merge_fields(base, overlay),
            (_, value) => { base.insert(key, value); }
        }
    }
}

/// Exact ownership of a former Marketplace projection, including the same
/// entry after shared-setting migration or OpenCode launch resolved file paths.
pub fn marketplace_projection_matches(home: &Path, actual: &Value, recorded: &Value) -> bool {
    if actual == recorded { return true; }
    for folder in [home.join("box"), home.join("config/opencode")] {
        let mut entry = Map::from_iter([("entry".into(), recorded.clone())]);
        absolutize(&mut entry, &folder);
        if &entry["entry"] == actual { return true; }
    }
    false
}

/// A release used to project Marketplace apps into OpenCode's own settings.
/// Remove only exact entries that release recorded as its own.
pub fn retire_opencode_marketplace(home: &Path, before: &Map<String, Value>, pending: &Map<String, Value>) -> io::Result<()> {
    let file = desktop_file(home);
    for file in [file.clone(), file.with_extension("jsonc")] {
        let Some(mut fields) = read_opencode(&file)? else { continue; };
        let Some(servers) = fields.get_mut("mcp").and_then(|m| m["servers"].as_object_mut()) else { continue; };
        let count = servers.len();
        servers.retain(|name, value| !name.starts_with("marketplace-") || ![before, pending].into_iter()
            .any(|entries| entries.get(name).is_some_and(|entry| marketplace_projection_matches(home, value, entry))));
        if servers.len() != count { project_file(home, &file, &fields)?; }
    }
    let projected = home.join("box/opencode-projected-mcp-v1.json");
    if let Some(bytes) = files::read(&projected)? {
        let mut names: BTreeSet<String> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        names.retain(|name| !name.starts_with("marketplace-") || (!before.contains_key(name) && !pending.contains_key(name)));
        files::write_atomic(&projected, &serde_json::to_vec(&names).map_err(io::Error::other)?)?;
    }
    Ok(())
}

/// Retire only redundant old settings entries whose native projections are
/// identical (or absent). An independently changed native entry is not an
/// alias we can safely retire. Keep projection ownership until the next launch:
/// a concurrent OpenCode projection may still have read the old settings.
pub fn retire_opencode_servers(home: &Path, entries: &Map<String, Value>) -> io::Result<BTreeSet<String>> {
    let file = desktop_file(home);
    let mut names: BTreeSet<_> = entries.keys().cloned().collect();
    let mut layers = Vec::new();
    for path in [file.clone(), file.with_extension("jsonc")] {
        let Some(fields) = read_opencode(&path)? else { continue; };
        if let Some(servers) = fields.get("mcp").and_then(|m| m["servers"].as_object()) {
            names.retain(|name| servers.get(name).is_none_or(|value|
                marketplace_projection_matches(home, value, &entries[name.as_str()])));
        }
        layers.push((path, fields));
    }
    // An earlier release may not have recorded projected names at all. Keep
    // these names owned until the next projection from the new canonical file.
    if !names.is_empty() {
        let marker = home.join("box/opencode-projected-mcp-v1.json");
        let mut owned: BTreeSet<String> = files::read(&marker)?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other))
            .transpose()?.unwrap_or_default();
        owned.extend(names.iter().cloned());
        files::write_atomic(&marker, &serde_json::to_vec(&owned).map_err(io::Error::other)?)?;
    }
    for (path, mut fields) in layers {
        let Some(servers) = fields.get_mut("mcp").and_then(|m| m["servers"].as_object_mut()) else { continue; };
        let count = servers.len();
        servers.retain(|name, _| !names.contains(name));
        if count != servers.len() { project_file(home, &path, &fields)?; }
    }
    Ok(names)
}

pub(crate) fn read_opencode(file: &Path) -> io::Result<Option<Map<String, Value>>> {
    let Some(bytes) = files::read(file)? else {
        if file.symlink_metadata().is_ok() {
            return Err(invalid(file, "the file is a broken link"));
        }
        return Ok(None);
    };
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Some(Map::new()));
    }
    let fields = if file
        .extension()
        .is_some_and(|extension| extension == "jsonc")
    {
        settings_object(&bytes)
            .map_err(|error| invalid(file, error))?
            .as_object()
            .expect("parser accepts only objects")
            .clone()
    } else {
        serde_json::from_slice(&bytes).map_err(|error| invalid(file, error))?
    };
    Ok(Some(fields))
}

// During a trial a stop on either side of the file rename must count as
// our own write. Keep both possibilities until the rename finishes.
fn project_file(home: &Path, file: &Path, fields: &Map<String, Value>) -> io::Result<()> {
    if !crate::kuvo_updates::on_trial(home) {
        return save_opencode(file, fields);
    }
    let receipt = settings_store::read(home, TRIAL)?;
    let Some(mac) = receipt.get("mac").and_then(Value::as_bool) else {
        return save_opencode(file, fields);
    };
    // On a machine the global projection repeats the machine's rules. After
    // projecting, the machine file alone speaks for them.
    let empty = Map::new();
    let projected = if !mac && file == desktop_file(home) && home.join("box/opencode.json").is_file() {
        &empty
    } else {
        fields
    };
    let next = fingerprints(&layers(home, mac, Some((file, projected)))?.unwrap_or_default());
    if receipt.get("fields").and_then(Value::as_object) == Some(&next) && !receipt.contains_key("projected") {
        return save_opencode(file, fields);
    }
    settings_store::change(home, TRIAL, |receipt| {
        receipt.insert("projected".into(), Value::Object(next.clone()));
        Ok(())
    })?;
    save_opencode(file, fields)?;
    settings_store::change(home, TRIAL, |receipt| {
        receipt.shift_remove("projected");
        receipt.insert("fields".into(), Value::Object(next));
        Ok(())
    })
}

fn save_opencode(file: &Path, fields: &Map<String, Value>) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(fields).map_err(io::Error::other)?;
    files::write_secret(file, &bytes)
}

pub fn settings_object(bytes: &[u8]) -> Result<Value, &'static str> {
    let value: Value = serde_json::from_slice(&settings_text(bytes)?)
        .map_err(|_| "The settings file isn't valid JSON.")?;
    if !value.is_object() {
        return Err("The settings file isn't a JSON object.");
    }
    Ok(value)
}

/// A settings file as JSON: without its comments and the commas after a last item.
pub fn settings_text(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let mut text = bytes.to_vec();
    let mut input = bytes.iter().copied().enumerate().peekable();
    let mut quoted = false;
    while let Some((at, byte)) = input.next() {
        match byte {
            b'"' => quoted = !quoted,
            b'\\' if quoted => {
                input.next();
            }
            b'/' if !quoted => match input.peek().map(|item| item.1) {
                Some(b'/') => {
                    text[at] = b' ';
                    while let Some((position, byte)) = input.next_if(|(_, byte)| *byte != b'\n') {
                        text[position] = if byte == b'\r' { b'\r' } else { b' ' };
                    }
                }
                Some(b'*') => {
                    text[at] = b' ';
                    text[at + 1] = b' ';
                    input.next();
                    let mut closed = false;
                    while let Some((position, byte)) = input.next() {
                        text[position] = if matches!(byte, b'\r' | b'\n') {
                            byte
                        } else {
                            b' '
                        };
                        if byte == b'*'
                            && let Some((last, _)) = input.next_if(|(_, byte)| *byte == b'/')
                        {
                            text[last] = b' ';
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return Err("An opening comment has no end.");
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    let mut previous = None;
    let mut quoted = false;
    let mut at = 0;
    while let Some(&byte) = text.get(at) {
        if byte == b'"' {
            quoted = !quoted;
        } else if quoted && byte == b'\\' {
            at += 2;
            continue;
        }
        if !quoted && !byte.is_ascii_whitespace() {
            if matches!(byte, b']' | b'}')
                && let Some(comma) = previous.filter(|&at| text[at] == b',')
            {
                text[comma] = b' ';
            }
            previous = Some(at);
        }
        at += 1;
    }
    Ok(text)
}

#[cfg(test)]
mod opencode_overlay_tests {
    use super::*;

    #[test]
    fn how_long_a_folder_stays_open_is_yours_where_your_settings_say_it() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("kuvo");
        let config = root.path().join("native");
        let env = [(std::ffi::OsString::from("XDG_CONFIG_HOME"), config.clone().into_os_string())].into_iter().collect();
        assert!(opencode_overlay(&home, &env).unwrap().get("experimental").is_none());
        let yours = serde_json::json!({ "experimental": { "location_idle_timeout": false, "todo": true } });
        files::write_atomic(&config.join("opencode/opencode.json"), &serde_json::to_vec(&yours).unwrap()).unwrap();
        assert_eq!(opencode_overlay(&home, &env).unwrap()["experimental"], serde_json::json!({ "location_idle_timeout": false }));
    }

    #[test]
    fn what_an_older_kuvo_asked_about_is_still_asked_about() {
        let home = tempfile::tempdir().unwrap();
        let rule = |resource: &str, effect: &str| serde_json::json!({ "action": "shell", "resource": resource, "effect": effect });
        let file = home.path().join("box/opencode.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, serde_json::json!({ "permissions": [rule("git push *", "allow"), rule("git *", "ask"), rule("git status *", "allow")] }).to_string()).unwrap();
        let settings = load(home.path(), false).unwrap().unwrap();
        assert_eq!(settings["permissions"], serde_json::json!([rule("git *", "ask"), rule("git status *", "allow")]));
        // What's its own since is as you left it.
        let changed = serde_json::json!({ "permissions": [rule("git push *", "allow"), rule("git *", "ask")] });
        save(home.path(), changed.as_object().unwrap()).unwrap();
        assert_eq!(load(home.path(), false).unwrap().unwrap()["permissions"], changed["permissions"]);
    }

    #[test]
    fn another_trial_takes_a_rollback_deny_but_never_its_own_projection() {
        for mac in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let home = root.path();
            let file = if mac { desktop_file(home) } else { home.join("box/opencode.json") };
            files::write_atomic(&home.join("run/previous"), b"0.7.2").unwrap();
            let rule = |effect: &str| serde_json::json!({"action":"shell","resource":"git *","effect":effect});
            let old = serde_json::json!({"permissions":[rule("allow")],"branch_prefix":"mine"});
            files::write_atomic(&file, old.to_string().as_bytes()).unwrap();
            initialize(home, mac).unwrap();
            project_opencode(home).unwrap();
            initialize(home, mac).unwrap();
            assert_eq!(value(home, mac).unwrap(), old);
            change(home, mac, |settings| {
                settings.insert("branch_prefix".into(), "new".into());
                Ok(())
            }).unwrap();
            let mut rollback = read(&file).unwrap().unwrap();
            rollback.insert("permissions".into(), serde_json::json!([rule("deny")]));
            save_opencode(&file, &rollback).unwrap();
            initialize(home, mac).unwrap();
            let settings = value(home, mac).unwrap();
            assert_eq!(settings["permissions"], serde_json::json!([rule("deny")]));
            assert_eq!(settings["branch_prefix"], "new");
            fs::remove_file(home.join("run/previous")).unwrap();
            files::write_atomic(&file, old.to_string().as_bytes()).unwrap();
            initialize(home, mac).unwrap();
            assert_eq!(value(home, mac).unwrap(), settings);
        }
    }

    #[test]
    fn a_machine_projection_never_removes_a_global_deny_on_another_trial() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        files::write_atomic(&home.join("run/previous"), b"0.7.2").unwrap();
        files::write_atomic(&home.join("box/opencode.json"), br#"{"branch_prefix":"mine"}"#).unwrap();
        let deny = serde_json::json!([{"action":"shell","resource":"git *","effect":"deny"}]);
        files::write_atomic(&desktop_file(home), serde_json::json!({"permissions":deny}).to_string().as_bytes()).unwrap();
        initialize(home, false).unwrap();
        project_opencode(home).unwrap();
        initialize(home, false).unwrap();
        assert_eq!(value(home, false).unwrap()["permissions"], deny);
    }

    #[test]
    fn a_computer_that_starts_with_none_is_its_own() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        assert!(!exist(home) && !are_its_own(home));
        initialize(home, false).unwrap();
        change(home, false, |_| Ok(())).unwrap();
        assert!(are_its_own(home) && load(home, false).unwrap().is_none());
        // What a move brings along still comes, and is what counts from then on.
        save(home, serde_json::json!({ "model": "a/b" }).as_object().unwrap()).unwrap();
        change(home, false, |fields| { fields.clear(); Ok(()) }).unwrap();
        assert_eq!(load(home, false).unwrap(), Some(Map::new()));
    }

    #[test]
    fn a_private_provider_cannot_redirect_terminal_credentials() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("kuvo");
        let own_config = root.path().join("native");
        let private = home.join("config/opencode/opencode.json");
        let native = own_config.join("opencode/opencode.json");
        let env = [(std::ffi::OsString::from("XDG_CONFIG_HOME"), own_config.into_os_string())]
            .into_iter().collect();
        let old = serde_json::json!({
            "provider":{"example":{"options":{"baseURL":"https://old.invalid"}}},
            "permission":{"shell":"ask"}
        });
        let new = serde_json::json!({
            "provider":{"example":{"options":{"baseURL":"https://new.invalid"}}}
        });
        files::write_atomic(&private, &serde_json::to_vec(&old).unwrap()).unwrap();
        files::write_atomic(&native, &serde_json::to_vec(&new).unwrap()).unwrap();
        assert!(opencode_overlay(&home, &env).is_err());
        assert_eq!(files::read(&native).unwrap().unwrap(), serde_json::to_vec(&new).unwrap());
        files::write_atomic(&native, &serde_json::to_vec(&old).unwrap()).unwrap();
        let overlay = opencode_overlay(&home, &env).unwrap();
        assert!(overlay.get("provider").is_none(), "native settings own matching provider definition");
        assert_eq!(overlay["permission"]["shell"], "ask");
        assert_eq!(files::read(&private).unwrap().unwrap(), serde_json::to_vec(&old).unwrap());
    }
}
