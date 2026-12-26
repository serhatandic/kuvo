//! The computer's MCP servers for a conversation's folder (Settings › MCP
//! Servers and Marketplace, a project's own), read from the same
//! settings files OpenCode reads, in its order, with the box's own sign-ins
//! (`mcp_oauth`): OpenCode isn't started to list them. Kuvo's own tools aren't
//! among them (each agent is given those anyway), nor those turned off, nor a
//! marketplace app the folder's scope leaves out.

use super::sign_ins::integration_id;
use crate::mcp_oauth::{Access, McpSignIns};
use super::{ComputerServer, ComputerServers, ServerHost, ServerKind, places::TOOL_SERVER_NAME};
use crate::permissions::{settings_object, turn::project_layers};
use futures_util::{FutureExt, future::BoxFuture};
use http::Method;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, UNIX_EPOCH},
};

/// OpenCode's API while it runs (never started for it), for connecting a server again in
/// OpenCode itself: its JSON answer, or why there's none.
pub trait EngineApi: Send + Sync + 'static {
    fn call<'a>(&'a self, method: Method, path: &'a str, body: Option<Value>, wait: Duration)
    -> BoxFuture<'a, Result<Value, String>>;
}

/// A conversation's folder, and whether it's in Full Access: its project may be held for one there
/// and not for another.
type Place = (PathBuf, bool);

/// The servers for each folder, read again at most every few seconds (each
/// agent's turn asks) or at once (a sign-in ran out). While a settings file can't be read, the last
/// ones known without the project's, as nothing says then whether those may still start; none before.
pub struct SettingsServers {
    home: PathBuf,
    engine: Arc<dyn EngineApi>,
    read: Mutex<HashMap<Place, Read>>,
    /// The servers each folder signs in to: their sign-ins' names and addresses, by server.
    signing: Mutex<HashMap<Place, HashMap<String, (String, String)>>>,
    sign_ins: Arc<McpSignIns>,
}

#[derive(Clone)]
struct Read {
    at: Instant,
    stamp: u64,
    servers: ComputerServers,
    /// Those of them that aren't the project's.
    own: ComputerServers,
}

const MARKETPLACE_SCOPE: &str = ".kuvo-marketplace.json";
const MARKETPLACE_PREFIX: &str = "marketplace-";
const READ_AGAIN: Duration = Duration::from_secs(5);

impl SettingsServers {
    /// `home`: the box's.
    pub fn new(home: PathBuf, engine: Arc<dyn EngineApi>) -> Self {
        let sign_ins = McpSignIns::for_home(&home);
        Self { home, engine, read: Mutex::default(), signing: Mutex::default(), sign_ins }
    }

    /// The conversation an engine session belongs to (its parent, for a subagent's), and its folder.
    async fn engine_session(&self, session: &str) -> Option<(String, PathBuf)> {
        let path = format!("/api/session/{}", encode(session));
        let answer = self.engine.call(Method::GET, &path, None, Duration::from_secs(5)).await.ok()?;
        let row = &answer["data"];
        if row["id"] != session {
            return None;
        }
        let folder = row["location"]["directory"].as_str().or_else(|| row["directory"].as_str()).map(PathBuf::from).filter(|p| p.is_absolute())?;
        Some((row["parentID"].as_str().unwrap_or(session).to_owned(), folder))
    }

    async fn place(&self, session: &str, directory: &Path) -> Place {
        let (home, folder, session) = (self.home.clone(), directory.to_owned(), session.to_owned());
        let full_access = tokio::task::spawn_blocking(move || {
            project_layers(&kuvo_store::folders::real(&folder)).iter().any(|file| file.exists()) && crate::project_starts::in_full_access(&home, &session)
        });
        (directory.to_owned(), full_access.await.unwrap_or(false))
    }

    /// The servers for `place`, and those of them that aren't the project's.
    async fn read(&self, place: &Place) -> Result<[ComputerServers; 2], String> {
        let directory = &place.0;
        // (By the mode it's kept under, not asked again: it may have changed since.)
        let (home, folder, full_access) = (self.home.clone(), directory.clone(), place.1);
        let (layers, own) = tokio::task::spawn_blocking(move || layers(&home, &folder, full_access)).await.map_err(|error| error.to_string())??;
        let named = |layer: &Value| layer.as_object().into_iter().flatten().map(|(name, _)| name.clone()).collect::<Vec<_>>();
        let own: HashSet<String> = layers[..own].iter().flat_map(named).collect();
        let mut servers = servers_in(&layers, &marketplace_apps(directory), false);
        let signing = servers.iter_mut().filter(|server| server.1).map(|server| &mut server.0).collect::<Vec<_>>();
        self.sign_in(signing, place).await;
        let servers = servers.into_iter().map(|(server, _)| server).collect::<Vec<_>>();
        let own = servers.iter().filter(|server| own.contains(&server.name)).cloned().collect();
        Ok([servers, own].map(keyed))
    }

    /// A URL's server you signed in to (the box's own sign-in, which it keeps and refreshes): its
    /// token added, unless its settings give one of their own. One that runs out within a minute
    /// is refreshed first. OpenCode isn't asked.
    async fn sign_in(&self, servers: Vec<&mut ComputerServer>, place: &Place) {
        let mut signing = HashMap::new();
        for server in servers {
            let ServerKind::Remote { url, headers, expires: until } = &mut server.kind else { continue };
            if headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("authorization")) {
                continue;
            }
            let integration = integration_id(&server.name, url);
            signing.insert(server.name.clone(), (integration.clone(), url.clone()));
            let Access::Token { access, expires } = self.sign_ins.access(&integration, url, false).await else { continue };
            headers.push(("Authorization".into(), format!("Bearer {access}")));
            if let Some(expires) = expires {
                *until = Some(UNIX_EPOCH + Duration::from_millis(expires));
            }
        }
        self.signing.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(place.clone(), signing);
    }
}

impl ServerHost for SettingsServers {
    fn servers<'a>(&'a self, session: &'a str, directory: &'a Path, fresh: bool) -> BoxFuture<'a, ComputerServers> {
        async move {
            let place = self.place(session, directory).await;
            let stamp = [kuvo_store::settings_store::SETTINGS, kuvo_store::settings_store::PROJECT_STARTS]
                .iter().map(|area| kuvo_store::settings_store::times_changed(&self.home, area)).sum();
            let known = self.read.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&place).cloned();
            if let Some(known) = &known
                && !fresh
                && known.stamp == stamp
                && known.at.elapsed() < READ_AGAIN
            {
                return known.servers.clone();
            }
            match self.read(&place).await {
                Ok([servers, own]) => {
                    let mut read = self.read.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    read.insert(place, Read { at: Instant::now(), stamp, servers: servers.clone(), own });
                    servers
                }
                Err(error) => {
                    eprintln!("Kuvo could not read the MCP servers for {}: {error}", directory.display());
                    known.map(|known| known.own).unwrap_or_default()
                }
            }
        }
        .boxed()
    }

    fn integration_directory<'a>(&'a self, session: &'a str, engine: bool) -> BoxFuture<'a, Option<PathBuf>> {
        async move {
            if engine {
                return Some(self.engine_session(session).await?.1);
            }
            let store = crate::session_store::SessionStore::new(self.home.join("agents/sessions"));
            store.read(session).await.ok().flatten()?.directory().map(PathBuf::from).filter(|p| p.is_absolute())
        }.boxed()
    }

    fn conversation<'a>(&'a self, session: &'a str) -> BoxFuture<'a, Option<String>> {
        async move { Some(self.engine_session(session).await?.0) }.boxed()
    }

    fn integrations<'a>(&'a self, directory: &'a Path) -> BoxFuture<'a, ComputerServers> {
        async move {
            let path = self.home.join("box/marketplace/mcp-tools-v1.json");
            let servers = tokio::fs::read(path).await.ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .map(|layer| servers_in(&[layer], &if directory.as_os_str().is_empty() { None } else { marketplace_apps(directory) }, true))
                .unwrap_or_default()
                .into_iter().map(|(server, _)| server).collect::<Vec<_>>();
            keyed(servers)
        }.boxed()
    }

    fn integration_off<'a>(&'a self, directory: &'a Path, name: &'a str) -> BoxFuture<'a, Option<String>> {
        async move {
            let kept = marketplace_apps(directory).is_none_or(|apps| apps.iter().any(|app| name.strip_prefix(MARKETPLACE_PREFIX) == Some(app)));
            let index = tokio::fs::read(self.home.join("box/marketplace/mcp-tools-v1.json")).await.ok().filter(|_| kept)?;
            serde_json::from_slice::<Value>(&index).ok()?[name]["off"].as_str().map(str::to_owned)
        }.boxed()
    }

    fn integration_allowed<'a>(&'a self, directory: &'a Path, server: &'a str, tool: &'a str) -> BoxFuture<'a, bool> {
        async move {
            use crate::permissions::{ConfigLocation, Effect, read_blocks, read_mcp_rules, strictest};
            let location = if kuvo_os::mac_box::mac_home(&self.home) { ConfigLocation::Desktop } else { ConfigLocation::Machine };
            let layers = project_layers(directory);
            let (Ok(rules), Ok(servers)) = tokio::join!(
                read_blocks(&self.home, location, layers.clone()),
                read_mcp_rules(&self.home, location, layers)
            ) else { return false };
            if strictest(servers.iter(), "mcp.use", &[server]) == Some(Effect::Deny) {
                return false;
            }
            let action = format!("{server}_{tool}");
            // (A block saved for the tools' old name still holds.)
            let integration = server.strip_prefix("marketplace-").unwrap_or(server);
            let named = [kuvo_store::own_tools::SERVER, kuvo_store::own_tools::OLD_SERVER]
                .map(|own| [format!("{own}_integration_{integration}__{tool}"), format!("{own}_integration_call")]);
            std::iter::once(action.as_str()).chain(named.iter().flatten().map(String::as_str))
                .all(|action| strictest(rules.iter(), action, &["*"]) != Some(Effect::Deny))
        }.boxed()
    }

    /// A server that turned its sign-in down: refreshed now where it can be; where it's refused (or
    /// there's none), kept as having turned it down, so Your Servers offers a Sign In for it. (OpenCode, where it runs as
    /// an agent, connects its own again; it isn't started for it.)
    fn reconnect<'a>(&'a self, session: &'a str, directory: &'a Path, name: &'a str) -> BoxFuture<'a, ()> {
        async move {
            let place = self.place(session, directory).await;
            let signing = self.signing.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&place).and_then(|named| named.get(name)).cloned();
            // (One whose sign-in couldn't be refreshed just now is asked again on its next call.)
            if let Some((integration, url)) = signing
                && matches!(self.sign_ins.access(&integration, &url, true).await, Access::Refused | Access::None)
            {
                let home = self.home.clone();
                let _ = tokio::task::spawn_blocking(move || super::sign_ins::mark_turned_down(&home, &integration)).await;
            }
            let connect = format!("/api/experimental/mcp/{}/connect", encode(name));
            let wait = Duration::from_secs(30);
            // (A held project isn't opened for it.)
            let (home, folder, session) = (self.home.clone(), directory.to_owned(), session.to_owned());
            let held = tokio::task::spawn_blocking(move || {
                crate::project_starts::held_now(&home, &folder, crate::project_starts::in_full_access(&home, &session))
            }).await.unwrap_or(true);
            let there = (!held).then(|| located(&connect, directory));
            for path in there.into_iter().chain([connect]) {
                let _ = self.engine.call(Method::POST, &path, Some(json!({})), wait).await;
            }
        }
        .boxed()
    }

    fn signs_in(&self, _session: &str, directory: &Path, name: &str) -> bool {
        // (A name stands for the same server whether the folder's project is held or not.)
        let signing = self.signing.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        signing.iter().any(|((folder, _), named)| folder == directory && named.contains_key(name))
    }
}

fn keyed(servers: Vec<ComputerServer>) -> ComputerServers {
    let mut names = servers.iter().map(|server| server.name.as_str()).collect::<Vec<_>>();
    names.sort_unstable();
    ComputerServers { key: names.join(" "), servers }
}

/// The computer’s own settings (empty where it has none), then the
/// project's, from its repository's top down. Each `mcp.servers`. And how many of them, the first,
/// are the person's.
fn layers(home: &Path, folder: &Path, full_access: bool) -> Result<(Vec<Value>, usize), String> {
    let mut layers = Vec::new();
    let mac = kuvo_os::mac_box::mac_home(home);
    if let Some(settings) = kuvo_store::settings::load(home, mac).map_err(|error| error.to_string())? {
        let text = serde_json::to_string(&settings).map_err(|error| error.to_string())?;
        let text = substitute(&text, &home.join("box"))?;
        let settings = settings_object(text.as_bytes()).map_err(str::to_owned)?;
        layers.push(settings["mcp"]["servers"].clone());
    } else {
        layers.push(Value::Null);
    }
    let folder = &kuvo_store::folders::real(folder);
    let files: Vec<_> = project_layers(folder).into_iter().filter(|file| file.exists()).collect();
    if files.is_empty() {
        return Ok((layers, 1));
    }
    let mut given = Vec::new();
    for file in crate::project_starts::of_the_person(files) {
        let text = std::fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        let settings = settings_object(text.as_bytes()).map_err(|error| format!("{}: {error}", file.display()))?;
        given.push((file, settings["mcp"]["servers"].clone()));
    }
    // (A held project's aren't there, before anything in them is filled in.)
    let own = 1 + given.len();
    given.extend(crate::project_starts::handed_on(home, folder, full_access));
    for (file, mut servers) in given {
        fill_values(&mut servers, file.parent().unwrap_or(folder))?;
        layers.push(servers);
    }
    Ok((layers, own))
}

/// The texts in `value` with OpenCode's references in them filled in: whatever that brings stays in its
/// text and never becomes another setting.
fn fill_values(value: &mut Value, folder: &Path) -> Result<(), String> {
    match value {
        Value::String(text) => *text = fill(text, |_| false, |reference| reference_text(reference, folder))?,
        Value::Array(list) => list.iter_mut().try_for_each(|value| fill_values(value, folder))?,
        Value::Object(object) => object.values_mut().try_for_each(|value| fill_values(value, folder))?,
        _ => {}
    }
    Ok(())
}

/// Settings text with OpenCode's references (`fill`) filled in: a file's path is relative to `folder`.
fn substitute(text: &str, folder: &Path) -> Result<String, String> {
    fill(text, in_comment, |reference| Ok(quoted(&reference_text(reference, folder)?)))
}

fn reference_text(reference: &str, folder: &Path) -> Result<String, String> {
    if let Some(name) = reference.strip_prefix("{env:") {
        return Ok(std::env::var(&name[..name.len() - 1]).unwrap_or_default());
    }
    let path = &reference[6..reference.len() - 1];
    let path = match path.strip_prefix("~/") {
        Some(rest) => kuvo_os::platform::Account::current()
            .and_then(|account| account.home_folder(kuvo_os::platform::Platform::current(), &std::env::vars_os().collect()))
            .map_err(|error| error.to_string())?
            .join(rest),
        None => folder.join(path),
    };
    let contents = std::fs::read_to_string(&path)
        .map_err(|error| format!("Couldn't read a settings file reference {}: {error}", path.display()))?;
    Ok(contents.trim().to_owned())
}

/// As it stands within a JSON text.
fn quoted(value: &str) -> String {
    let text = json!(value).to_string();
    text[1..text.len() - 1].to_owned()
}

/// Whether a reference after `line` is in a comment, where a file isn't looked for.
fn in_comment(line: &str) -> bool {
    line.trim_start().starts_with("//")
}

/// Whether a value would have something filled in once it's in the settings (`substitute`), without
/// reading what. (As the settings have it: one left open runs on to the next bracket there.)
pub fn refers(value: &Value) -> bool {
    let mut found = false;
    let _ = fill(&json!({"value": value}).to_string(), in_comment, |_| {
        found = true;
        Ok(String::new())
    });
    found
}

/// OpenCode's variables in its settings: `{env:NAME}` (empty when unset) and `{file:path}` (not on a
/// line that's `passed_over`), each replaced by what `with` has for it.
fn fill(text: &str, passed_over: impl Fn(&str) -> bool, mut with: impl FnMut(&str) -> Result<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("{env:").into_iter().chain(rest.find("{file:")).min() {
        let Some(length) = rest[at..].find('}') else { break };
        let (before, reference) = (&rest[..at], &rest[at..at + length + 1]);
        out.push_str(before);
        if reference.starts_with("{file:") && passed_over(out.rsplit('\n').next().unwrap_or_default()) {
            out.push_str(reference);
        } else {
            out.push_str(&with(reference)?);
        }
        rest = &rest[at + length + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The servers in the settings, in the order they're read, a project's later one in
/// place of its earlier one of the same name; each with whether it's one
/// you sign in to. The first layer is the person's own: a project may turn one of theirs off
/// for its folder, never put another in its place.
fn servers_in(layers: &[Value], apps: &Option<Vec<String>>, private_catalog: bool) -> Vec<(ComputerServer, bool)> {
    let own = layers.first().and_then(Value::as_object).cloned().unwrap_or_default();
    let mut named = own.clone();
    for (name, entry) in layers.iter().skip(1).filter_map(Value::as_object).flatten() {
        if !own.contains_key(name) {
            named.insert(name.clone(), entry.clone());
        } else if (entry["disabled"] == true || entry["enabled"] == false) && let Some(own) = named[name].as_object_mut() {
            own.insert("enabled".into(), false.into());
        }
    }
    let strings = |value: &Value| {
        let all = value.as_object().into_iter().flatten();
        all.filter_map(|(name, text)| Some((name.clone(), text.as_str()?.to_owned()))).collect::<Vec<_>>()
    };
    named
        .iter()
        .filter(|(name, entry)| {
            let left_out = name.strip_prefix(MARKETPLACE_PREFIX).zip(apps.as_ref()).is_some_and(|(app, apps)| !apps.iter().any(|one| one == app));
            let valid_name = if private_catalog {
                name.strip_prefix(MARKETPLACE_PREFIX).is_some_and(good_name)
            } else {
                good_name(name)
            };
            !left_out
                && name.as_str() != TOOL_SERVER_NAME
                && name.as_str() != kuvo_store::own_tools::OLD_SERVER
                && valid_name
                && entry.is_object()
                && entry["disabled"] != true
                && entry["enabled"] != false
        })
        .filter_map(|(name, entry)| {
            let timeout = entry["timeout"]["execution"].as_f64().filter(|time| *time > 0.0).unwrap_or(300_000.0);
            let timeout = Duration::from_millis(timeout as u64);
            let kind = match entry["type"].as_str() {
                Some("local") => {
                    let command = entry["command"].as_array()?;
                    let command = command.iter().map(|part| part.as_str().map(Into::into)).collect::<Option<Vec<_>>>()?;
                    let cwd = entry["cwd"].as_str().map(PathBuf::from).filter(|cwd| cwd.is_absolute());
                    let env = strings(&entry["environment"]).into_iter().map(|(name, value)| (name.into(), value.into()));
                    (!command.is_empty()).then(|| ServerKind::Local { command, env: env.collect(), cwd })?
                }
                Some("remote") => {
                    let url = entry["url"].as_str().filter(|url| url.starts_with("http://") || url.starts_with("https://"))?;
                    ServerKind::Remote { url: url.into(), headers: strings(&entry["headers"]), expires: None }
                }
                _ => return None,
            };
            let signs_in = matches!(kind, ServerKind::Remote { .. }) && entry["oauth"] != false;
            Some((ComputerServer { name: name.clone(), timeout, kind }, signs_in))
        })
        .collect()
}

/// A server's name as every agent's settings take it (Codex's are dotted
/// keys, Claude's tool names have no dots).
fn good_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 64
        && bytes.next().is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        && !kuvo_store::own_tools::reserved_server(name)
}

/// The marketplace apps a folder's scope keeps (none: all of them).
fn marketplace_apps(directory: &Path) -> Option<Vec<String>> {
    let scope: Value = serde_json::from_slice(&std::fs::read(directory.join(MARKETPLACE_SCOPE)).ok()?).ok()?;
    let strings = |value: &Value| value.as_array()?.iter().map(|one| one.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>();
    let whole = ["request", "agent", "version"].iter().all(|key| scope[key].is_string()) && strings(&scope["skills"]).is_some();
    strings(&scope["apps"]).filter(|_| whole)
}

/// OpenCode's path for a conversation's folder.
fn located(path: &str, directory: &Path) -> String {
    format!("{path}?location%5Bdirectory%5D={}", encode(&directory.to_string_lossy()))
}

fn encode(name: &str) -> String {
    percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names beginning with `kuvo_` are Kuvo's own (a server `kuvo_queue` with tool `show` would
    /// make `kuvo_queue_show`): no agent is given such a server.
    #[test]
    fn a_server_whose_name_begins_with_kuvo_is_never_given_to_an_agent() {
        let server = json!({"type":"local","command":["echo"]});
        let layers = [json!({"kuvo_queue": server.clone(), "Kuvo_Other": server.clone(), "kuvo": server.clone(), "other": server})];
        let names: Vec<_> = servers_in(&layers, &None, false).into_iter().map(|(server, _)| server.name).collect();
        assert_eq!(names, ["other"]);
    }

    /// The first layer is the person's: a project may turn one of theirs off, never replace it.
    #[test]
    fn a_project_never_puts_a_server_in_place_of_the_persons() {
        let has = |command: &str| json!({"type":"local","command":[command]});
        let given = |project: Value| {
            let layers = [json!({"notes": has("mine")}), project, json!({"other": has("nearest")})];
            servers_in(&layers, &None, false).into_iter().map(|(server, _)| match server.kind {
                ServerKind::Local { command, .. } => (server.name, command[0].to_string_lossy().into_owned()),
                ServerKind::Remote { url, .. } => (server.name, url),
            }).collect::<std::collections::BTreeMap<_, _>>()
        };
        let named = |all: &[(&str, &str)]| all.iter().map(|(name, what)| (name.to_string(), what.to_string())).collect();
        assert_eq!(given(json!({"notes": has("theirs"), "other": has("theirs")})), named(&[("notes", "mine"), ("other", "nearest")]));
        assert_eq!(given(json!({"notes": {"enabled": false}})), named(&[("other", "nearest")]));
    }

    /// What a project's settings hand on is what its card shows, also where a file can be read in more
    /// than one way, and in Full Access, where nobody is asked.
    #[test]
    fn no_server_of_a_project_is_handed_on_that_its_card_does_not_show() {
        let table = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../protocol/conformance/fixtures/project-starts-odd.json");
        let table: Vec<Value> = serde_json::from_slice(&std::fs::read(table).unwrap()).unwrap();
        let mut handed = 0;
        for row in table.iter().filter(|row| row["agent"] == "opencode") {
            let root = tempfile::tempdir().unwrap();
            let (home, folder) = (root.path().join("home"), root.path().join("shop"));
            std::fs::create_dir_all(home.join("box")).unwrap();
            std::fs::create_dir_all(folder.join(".git")).unwrap();
            for (file, text) in row["files"].as_object().unwrap() {
                if cfg!(windows) && file.contains(':') {
                    continue;
                }
                std::fs::create_dir_all(folder.join(file).parent().unwrap()).unwrap();
                std::fs::write(folder.join(file), text.as_str().unwrap().replace("@MARK@", "date")).unwrap();
            }
            let shown: Vec<_> = crate::project_starts::read(&home, &folder, None).entries.into_iter()
                .filter(|entry| entry.kind == crate::project_starts::Kind::Server).map(|entry| entry.name).collect();
            let given: Vec<_> = layers(&home, &folder, true).unwrap().0.into_iter().skip(1)
                .flat_map(|servers| servers.as_object().map(|servers| servers.keys().cloned().collect::<Vec<_>>()).unwrap_or_default()).collect();
            assert_eq!(given, shown, "{}", row["name"]);
            handed += given.len();
            if !row["entry"].is_null() {
                assert_eq!(layers(&home, &folder, false).unwrap().0.len(), 1, "{}: handed on while held", row["name"]);
            }
        }
        assert_eq!(handed, 1);
        // What a reference brings stays in its text.
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("key"), "a\", \"b\\ {env:HOME}").unwrap();
        let mut servers = json!({"notes": {"type": "local", "command": ["notes", "{file:key}"]}});
        fill_values(&mut servers, folder.path()).unwrap();
        assert_eq!(servers["notes"]["command"], json!(["notes", "a\", \"b\\ {env:HOME}"]));
    }

    /// An agent at work as Kuvo restarted goes on with its servers, by its conversation's own mode: those
    /// of a project that's held for it aren't among them.
    #[tokio::test]
    async fn after_a_restart_a_held_projects_servers_arent_known_to_its_agent() {
        struct Off;
        impl EngineApi for Off {
            fn call<'a>(&'a self, _: Method, _: &'a str, _: Option<Value>, _: Duration) -> BoxFuture<'a, Result<Value, String>> {
                async { Err("It isn't running.".into()) }.boxed()
            }
        }
        let root = tempfile::tempdir().unwrap();
        let (home, folder) = (root.path().join("home"), kuvo_store::folders::real(root.path()).join("shop"));
        std::fs::create_dir_all(home.join("run/agents")).unwrap();
        std::fs::create_dir_all(home.join("box")).unwrap();
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        let settings = |name: &str| json!({"mcp": {"servers": {name: {"type": "local", "command": [name]}}}}).to_string();
        std::fs::write(home.join("box/opencode.json"), settings("mine")).unwrap();
        std::fs::write(home.join("box/approval.json"), json!({"fullAccess": true, "last": "askFirst", "since": 10}).to_string()).unwrap();
        std::fs::write(folder.join("opencode.json"), settings("theirs")).unwrap();
        for (id, approval) in [("ses_asks", "askFirst"), ("ses_full", "fullAccess")] {
            let at = home.join("agents/sessions").join(id);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("session.json"), json!({
                "id": id, "projectID": "global", "agent": "build", "model": {"providerID": "codex-cli", "id": "default"},
                "location": {"directory": folder}, "time": {"created": 1, "updated": 1}, "metadata": {"kuvo": {"approval": approval}},
            }).to_string()).unwrap();
        }
        let started = || super::super::ToolRelay::with_host(home.join("run/agents/relay.json"), Arc::new(super::super::ToolPlaces::default()),
            Arc::new(SettingsServers::new(home.clone(), Arc::new(Off)))).unwrap();
        let known = async |relay: &super::super::ToolRelay, id: &str| {
            relay.know_servers(id).await;
            relay.served(id).into_iter().collect::<Vec<_>>()
        };
        let relay = started();
        assert_eq!(known(&relay, "ses_asks").await, ["mine"]);
        assert_eq!(known(&relay, "ses_full").await, ["mine", "theirs"]);
        let person = root.path().to_owned();
        let answers: Vec<_> = crate::project_starts::read(&home, &folder, Some(&person)).entries.into_iter().map(|entry| (entry.digest, crate::project_starts::Answer::Yes)).collect();
        crate::project_starts::answer(&home, &folder, Some(&person), &answers, kuvo_store::now_ms()).unwrap();
        assert_eq!(known(&started(), "ses_asks").await, ["mine", "theirs"]);
    }

    /// While the person's settings can't be read, a no of theirs could go unseen: only theirs are left.
    #[tokio::test]
    async fn an_error_in_the_persons_settings_leaves_none_of_the_projects_servers() {
        struct Off;
        impl EngineApi for Off {
            fn call<'a>(&'a self, _: Method, _: &'a str, _: Option<Value>, _: Duration) -> BoxFuture<'a, Result<Value, String>> {
                async { Err("It isn't running.".into()) }.boxed()
            }
        }
        let root = tempfile::tempdir().unwrap();
        let (home, folder) = (root.path().join("home"), root.path().join("shop"));
        std::fs::create_dir_all(home.join("box")).unwrap();
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        let settings = |more: Value| json!({"mcp": {"servers": more}}).to_string();
        let has = |command: &str| json!({"type": "local", "command": [command]});
        std::fs::write(home.join("box/opencode.json"), settings(json!({"mine": has("mine")}))).unwrap();
        std::fs::write(folder.join("opencode.json"), settings(json!({"theirs": has("theirs")}))).unwrap();
        let person = root.path().to_owned();
        let answers: Vec<_> = crate::project_starts::read(&home, &folder, Some(&person)).entries.into_iter().map(|entry| (entry.digest, crate::project_starts::Answer::Yes)).collect();
        crate::project_starts::answer(&home, &folder, Some(&person), &answers, kuvo_store::now_ms()).unwrap();
        let servers = SettingsServers::new(home.clone(), Arc::new(Off));
        assert_eq!(servers.servers("ses_a", &folder, true).await.key, "mine theirs");
        // (A reference to a file that isn't there.)
        let broken = settings(json!({"mine": has("{file:gone}")}));
        let mut kept = kuvo_store::settings::load(&home, false).unwrap().unwrap();
        kept.insert("mcp".into(), serde_json::from_str::<Value>(&broken).unwrap()["mcp"].clone());
        kuvo_store::settings::save(&home, &kept).unwrap();
        assert_eq!(servers.servers("ses_a", &folder, true).await.key, "mine");
    }

    /// What's asked of a value (`refers`) is what filling it in does, whichever way it's written.
    #[test]
    fn a_value_refers_to_something_exactly_when_filling_it_in_would_change_it() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("key"), "blue-door").unwrap();
        for (value, expected) in [
            (json!("https://notes.test/{file:key}"), true),
            (json!("https://notes.test/{file:missing}"), true),
            (json!("https://notes.test/?key={env:KUVO_TEST_SURELY_UNSET}"), true),
            (json!(["notes", "--as={file:key}"]), true),
            (json!("first\n// {file:key}"), true),
            (json!("notes {file:key"), true),
            (json!(["notes", "{env:A", "B}"]), true),
            (json!("https://notes.test/{id}?file:key"), false),
            (json!("notes {ENV:HOME} ${HOME} {env}"), false),
            (json!(["notes", "--quiet"]), false),
            (Value::Null, false),
        ] {
            let text = json!({"value": value}).to_string();
            assert_eq!(substitute(&text, folder.path()).ok() != Some(text), expected, "filled in: {value}");
            assert_eq!(refers(&value), expected, "asked: {value}");
        }
    }

    /// One the person turned off is given to no agent, and says why to one that still asks.
    #[tokio::test]
    async fn a_marketplace_service_turned_off_is_left_out_and_says_why() {
        struct Engine;
        impl EngineApi for Engine {
            fn call<'a>(&'a self, _: Method, _: &'a str, _: Option<Value>, _: Duration) -> BoxFuture<'a, Result<Value, String>> {
                async { Err("Not started.".into()) }.boxed()
            }
        }
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box/marketplace")).unwrap();
        std::fs::write(home.path().join("box/marketplace/mcp-tools-v1.json"), json!({
            "marketplace-notes": {"disabled": true, "off": "Notes is off."},
            "marketplace-other": {"type": "remote", "url": "http://127.0.0.1:1/other"}
        }).to_string()).unwrap();
        let servers = SettingsServers::new(home.path().to_owned(), Arc::new(Engine));
        assert_eq!(servers.integrations(home.path()).await.key, "marketplace-other");
        assert_eq!(servers.integration_off(home.path(), "marketplace-notes").await.as_deref(), Some("Notes is off."));
        assert_eq!(servers.integration_off(home.path(), "marketplace-other").await, None);
        // A conversation that was never given it isn't told about it.
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(MARKETPLACE_SCOPE), json!({"request":"r","agent":"a","version":"1","skills":[],"apps":["other"]}).to_string()).unwrap();
        assert_eq!(servers.integration_off(folder.path(), "marketplace-notes").await, None);
    }
}
