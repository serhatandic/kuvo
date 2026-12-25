//! The computer's own settings: changes by key path, key-path rewriting, and `GET/PATCH kuvo/config`.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use http::StatusCode;
use kuvo_protocol::routes::{get_kuvo_config, patch_kuvo_config};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::settings;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const SERVERS: &[&str] = &["mcp", "servers"];
pub const CHANGED_SINCE: &str = "It changed since you read it.";
pub(crate) const UNOWNED_SETTINGS: &str = "Kuvo couldn’t load this computer’s settings. Try again in a moment.";
const BAD_CHANGES: &str = r#"Send {"changes": [{"path": [keys…], "value": …}]}."#;

fn shared_agents(home: &Path, settings: &mut Map<String, Value>) -> io::Result<()> {
    let agents = kuvo_store::subagents::initialize(home, kuvo_os::mac_box::mac_home(home), None)?;
    settings.shift_remove("agents");
    if !agents.is_empty() { settings.insert("agents".into(), Value::Object(agents)); }
    settings.shift_remove("default_agent");
    Ok(())
}

pub fn is_key_name(name: &str) -> bool {
    name.strip_prefix("KUVO_KEY_").is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

pub(crate) fn in_test_folder(home: &Path, account_home: &Path) -> bool {
    let loc = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let resolved = loc(home);
    resolved != loc(&account_home.join(".kuvo-code"))
        && !resolved.parent().and_then(Path::file_name).and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().starts_with("run.kuvo.code"))
}

pub fn shown_root(home: &Path) -> String {
    let raw = home.to_string_lossy();
    if let Some(u) = std::env::var_os(if kuvo_os::platform::ON_WINDOWS { "USERPROFILE" } else { "HOME" }).filter(|v| !v.is_empty()) {
        let p = u.to_string_lossy();
        if let Some(rest) = raw.strip_prefix(p.trim_end_matches(['/', '\\'])) && (rest.starts_with('/') || rest.starts_with('\\')) {
            return format!("~{rest}");
        }
    }
    raw.into_owned()
}

pub fn box_env(home: &Path, var: &str) -> Option<String> {
    env_is_for(home).then(|| std::env::var(var).ok()).flatten().filter(|v| !v.is_empty())
}

/// Whether this process's environment is `home`'s box's: none names another home (`KUVO_HOME`).
fn env_is_for(home: &Path) -> bool {
    let Ok(kh) = std::env::var("KUVO_HOME") else { return true };
    let loc = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    kh.is_empty() || loc(Path::new(&kh)) == loc(home)
}

/// Whether `home`'s box is the one the Mac app started.
pub fn started_by_mac_app(home: &Path) -> bool {
    env_is_for(home) && kuvo_os::mac_box::started_by_mac_app()
}

pub(crate) fn app_key_files(home: &Path) -> Option<String> {
    box_env(home, "KUVO_KEYS").map(|v| v.trim_end_matches('/').to_owned()).filter(|v| !v.is_empty())
}

pub fn is_own_home_mac(home: &Path, is_mac: bool) -> bool {
    is_mac && !started_by_mac_app(home)
}

#[derive(Debug, Clone)]
pub struct ConfigPaths {
    pub home: PathBuf,
    pub is_mac: bool,
    pub lock_file: PathBuf,
    pub keys_named: String,
}

impl ConfigPaths {
    pub fn for_home(home: &Path, is_mac: bool) -> Self {
        let default_keys = shown_root(&home.join("box").join("keys"));
        let keys_named = if is_mac { app_key_files(home).unwrap_or(default_keys) } else { default_keys };
        Self { home: home.to_owned(), is_mac, lock_file: home.join("run").join(".config.lock"), keys_named }
    }

    /// Whether this computer's settings are its own: it started once, or has some to read.
    pub fn owns_settings(&self) -> bool {
        self.is_mac || settings::exist(&self.home)
    }
    pub fn read_settings(&self) -> SettingsRead {
        match settings::load(&self.home, self.is_mac) {
            Ok(settings) => SettingsRead::Ok(settings.unwrap_or_default()),
            Err(error) => SettingsRead::Problem(error.to_string()),
        }
    }
    pub fn change_settings(&self, changes: &Value) -> SettingsChanged {
        self.change_recorded(changes, |_, _, _| {})
    }

    pub(crate) fn change_recorded(&self, raw: &Value, record: impl FnOnce(&Map<String, Value>, &Map<String, Value>, &[SettingChange])) -> SettingsChanged {
        let Some(changes) = parse_changes(raw) else {
            return SettingsChanged::Err { status: 400, message: BAD_CHANGES.into(), problem: None };
        };
        let mut before = Map::new();
        let changed = self.change_with(|settings| {
            can_change(settings, &changes)?;
            before.clone_from(settings);
            Ok(changes.clone())
        });
        if let SettingsChanged::Ok(after) = &changed { record(&before, after, &changes); }
        changed
    }

    /// Makes the changes `make` answers for the settings as they are, in one go.
    pub(crate) fn change_with(&self, make: impl FnOnce(&Map<String, Value>) -> Result<Vec<SettingChange>, SettingsChanged>) -> SettingsChanged {
        if let SettingsRead::Problem(problem) = self.read_settings() {
            return SettingsChanged::Err { status: 409, message: cant_change(&problem), problem: Some(problem) };
        }
        let mut refused = None;
        let changed = settings::change(&self.home, self.is_mac, |settings| {
            let made = make(settings).and_then(|changes| {
                let next = changes.iter().fold(settings.clone(), |settings, change| setting_at(&settings, &change.path, sorted_keys(&rewrite_key_refs(&change.value, &self.keys_named, false))));
                match settings::validate(&next) {
                    Ok(_) => Ok(next),
                    Err(error) => Err(SettingsChanged::Err { status: 400, message: format!("Invalid settings: {error}"), problem: None }),
                }
            });
            match made {
                Ok(next) => { settings.clone_from(&next); Ok(next) }
                Err(why) => { refused = Some(why); Err(io::Error::other("refused")) }
            }
        });
        match changed {
            Ok(next) => SettingsChanged::Ok(next),
            Err(error) => refused.unwrap_or_else(|| match error.kind() {
                io::ErrorKind::ResourceBusy => SettingsChanged::Err { status: 409, message: error.to_string(), problem: None },
                _ => SettingsChanged::Err { status: 500, message: format!("It couldn't be saved: {error}"), problem: None },
            }),
        }
    }
}

fn cant_change(problem: &str) -> String {
    format!("The engine's settings file can't be changed from here: {problem}")
}

#[derive(Debug, Clone)]
pub enum SettingsRead { Ok(Map<String, Value>), Problem(String) }

impl SettingsRead {
    pub fn problem(&self) -> Option<&str> { match self { Self::Problem(p) => Some(p), Self::Ok(_) => None } }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingChange {
    pub path: Vec<String>,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<Value>,
}

#[derive(Debug, Clone)]
pub enum SettingsChanged { Ok(Map<String, Value>), Err { status: u16, message: String, problem: Option<String> } }

impl SettingsChanged {
    pub fn into_refusal(status: u16, message: String, problem: Option<String>) -> Refusal {
        let code = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
        match problem {
            Some(p) => Refusal::json(code, json!({ "message": message, "problem": p })),
            None => Refusal::new(code, message),
        }
    }
}

pub(crate) fn problem_refusal(problem: &str) -> Refusal {
    Refusal::json(StatusCode::CONFLICT, json!({ "message": cant_change(problem), "problem": problem }))
}

pub fn read_settings_file(file: &Path) -> SettingsRead {
    let text = match fs::read_to_string(file) {
        Ok(t) => t,
        Err(err) => {
            let is_link = fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_symlink());
            if err.kind() == io::ErrorKind::NotFound && !is_link { return SettingsRead::Ok(Map::new()); }
            return SettingsRead::Problem(if is_link && err.kind() == io::ErrorKind::NotFound {
                "It's a link to a file that isn't there, so Kuvo leaves it alone.".into()
            } else {
                // (The reason by the code Node names it, as the TypeScript box said it.)
                match kuvo_os::files::node_error_code(&err) {
                    Some(code) => format!("It couldn't be read, so Kuvo leaves it alone ({code})."),
                    None if err.kind() == io::ErrorKind::InvalidData => "It isn't plain JSON, so Kuvo leaves it alone. (Comments aren't supported here.)".into(),
                    None => "It couldn't be read, so Kuvo leaves it alone.".into(),
                }
            });
        }
    };
    if text.trim().is_empty() { return SettingsRead::Ok(Map::new()); }
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => SettingsRead::Ok(map),
        _ => SettingsRead::Problem("It isn't plain JSON, so Kuvo leaves it alone. (Comments aren't supported here.)".into()),
    }
}

pub fn value_at<'a>(object: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().try_fold(object, |cur, k| cur.as_object()?.get(*k))
}

pub fn map_value_at<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    let (&first, rest) = keys.split_first()?;
    value_at(map.get(first)?, rest)
}

pub(crate) fn setting_at(object: &Map<String, Value>, keys: &[String], value: Value) -> Map<String, Value> {
    let Some((first, rest)) = keys.split_first() else { return object.clone() };
    let mut next = object.clone();
    if rest.is_empty() {
        if value.is_null() { next.shift_remove(first); } else { next.insert(first.clone(), value); }
        return next;
    }
    let inner = setting_at(&next.get(first).and_then(Value::as_object).cloned().unwrap_or_default(), rest, value);
    if inner.is_empty() { next.shift_remove(first); } else { next.insert(first.clone(), Value::Object(inner)); }
    next
}

pub(crate) fn sorted_keys(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sorted_keys).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(keys.into_iter().map(|k| (k.clone(), sorted_keys(&map[k]))).collect())
        }
        other => other.clone(),
    }
}

pub fn sorted_json(value: &Value) -> String { serde_json::to_string(&sorted_keys(value)).unwrap_or_default() }

pub(crate) fn rewrite_key_refs(value: &Value, keys_named: &str, include_env: bool) -> Value {
    match value {
        Value::String(s) => Value::String(rewrite_key_refs_str(s, keys_named, include_env)),
        Value::Array(items) => Value::Array(items.iter().map(|i| rewrite_key_refs(i, keys_named, include_env)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), rewrite_key_refs(v, keys_named, include_env))).collect()),
        other => other.clone(),
    }
}

fn rewrite_key_refs_str(input: &str, keys_named: &str, include_env: bool) -> String {
    let (mut out, mut rest) = (String::with_capacity(input.len()), input);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let p = if after.starts_with("file:") { Some("file:") } else if include_env && after.starts_with("env:") { Some("env:") } else { None };
        if let Some(p) = p && let Some(close) = after.find('}') {
            let inner = &after[p.len()..close];
            if !inner.contains('{') && let Some(i) = inner.find("KUVO_KEY_") && is_key_name(&inner[i..]) {
                out.push_str(&format!("{{file:{keys_named}/{}}}", &inner[i..]));
                rest = &after[close + 1..];
                continue;
            }
        }
        out.push('{');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn parse_changes(raw: &Value) -> Option<Vec<SettingChange>> {
    raw.as_array().filter(|a| !a.is_empty() && a.len() <= 100)?.iter().map(|item| {
        let obj = item.as_object()?;
        let path = obj.get("path")?.as_array().filter(|a| !a.is_empty() && a.len() <= 16)?
            .iter().map(|s| s.as_str().filter(|k| !k.is_empty() && k.len() <= 200).map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        Some(SettingChange { path, value: obj.get("value")?.clone(), was: obj.get("was").cloned() })
    }).collect()
}

/// Why `changes` can't be made to the settings as they are now, if they can't.
fn can_change(settings: &Map<String, Value>, changes: &[SettingChange]) -> Result<(), SettingsChanged> {
    for change in changes {
        let path: Vec<&str> = change.path.iter().map(String::as_str).collect();
        if (1..path.len()).any(|depth| map_value_at(settings, &path[..depth]).is_some_and(|value| !value.is_object())) {
            return Err(SettingsChanged::Err { status: 400, message: "A path goes through objects only; send a list whole, at its own path.".into(), problem: None });
        }
        if let Some(expected) = &change.was && sorted_json(map_value_at(settings, &path).unwrap_or(&Value::Null)) != sorted_json(expected) {
            return Err(SettingsChanged::Err { status: 409, message: CHANGED_SINCE.into(), problem: None });
        }
    }
    Ok(())
}

pub fn register(routes: &mut Registry, paths: ConfigPaths, setup: kuvo_setup::SetupHandle) {
    let gp = paths.clone();
    routes.register::<get_kuvo_config::Spec, _, _>(Access::Any, move |_| {
        let p = gp.clone();
        async move {
            if !p.owns_settings() { return Err(Refusal::new(StatusCode::CONFLICT, UNOWNED_SETTINGS)); }
            match p.read_settings() {
                SettingsRead::Ok(mut s) => {
                    shared_agents(&p.home, &mut s).map_err(|e| problem_refusal(&e.to_string()))?;
                    Ok(RouteReply::json::<200>(s.into_iter().collect::<BTreeMap<_, _>>()))
                },
                SettingsRead::Problem(e) => Err(problem_refusal(&e)),
            }
        }
    });
    routes.register::<patch_kuvo_config::Spec, _, _>(Access::Any, move |call| {
        let (p, body) = (paths.clone(), call.request.body.clone());
        let setup=setup.clone();
        let receipt = form_urlencoded::parse(call.request.path.split_once('?').map(|(_,q)|q).unwrap_or_default().as_bytes()).any(|(k,v)|k=="receipt"&&v=="1");
        async move {
            let changes = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v.get("changes").cloned()).unwrap_or(Value::Null);
            if let Some(parsed) = parse_changes(&changes)
                && parsed.iter().any(|change| change.path[0] == "agents")
            {
                if parsed.iter().any(|change| change.path[0] != "agents") {
                    return Err(Refusal::new(StatusCode::BAD_REQUEST, "Change subagents separately from computer settings."));
                }
                let SettingsRead::Ok(mut settings) = p.read_settings() else {
                    return Err(Refusal::new(StatusCode::CONFLICT, "Your settings couldn't be read."));
                };
                shared_agents(&p.home, &mut settings).map_err(|e| problem_refusal(&e.to_string()))?;
                let before = settings.get("agents").cloned().unwrap_or_else(|| json!({}));
                let mut next = settings.clone();
                for ch in parsed {
                    for depth in 1..ch.path.len() {
                        let prefix: Vec<_> = ch.path[..depth].iter().map(String::as_str).collect();
                        if map_value_at(&settings, &prefix).is_some_and(|v| !v.is_object()) {
                            return Err(Refusal::new(StatusCode::BAD_REQUEST, "A path goes through objects only; send a list whole, at its own path."));
                        }
                    }
                    let refs: Vec<_> = ch.path.iter().map(String::as_str).collect();
                    let actual = map_value_at(&settings, &refs).cloned().unwrap_or(Value::Null);
                    if ch.was.as_ref().is_some_and(|expected| sorted_json(expected) != sorted_json(&actual)) {
                        return Err(Refusal::new(StatusCode::CONFLICT, CHANGED_SINCE));
                    }
                    next = setting_at(&next, &ch.path, rewrite_key_refs(&ch.value, &p.keys_named, false));
                }
                let after = next.get("agents").cloned().unwrap_or_else(|| json!({}));
                let Some(agents) = after.as_object() else {
                    return Err(Refusal::new(StatusCode::BAD_REQUEST, "Send a list of your subagents by name."));
                };
                kuvo_store::subagents::validate(agents).map_err(|e| Refusal::new(StatusCode::BAD_REQUEST, e.to_string()))?;
                setup.save_subagents(before, after.clone()).await?;
                shared_agents(&p.home, &mut next).map_err(|e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                return Ok(RouteReply::json_as_kept::<200>(if receipt {json!({"settings":next,"configChanges":[]})} else {Value::Object(next)}));
            }
            if !p.owns_settings() { return Err(Refusal::new(StatusCode::CONFLICT, UNOWNED_SETTINGS)); }
            let (res,receipts) = tokio::task::spawn_blocking(move || {
                let mut receipts=Vec::new();
                let mut result=p.change_recorded(&changes,|before,after,changes|{
                    if receipt && let Some(scope)=setup.config_receipt_scope() && let Ok(Some(id))=crate::config_receipts::record(&p.home,scope,before,after,changes) {receipts.push(id);}
                });
                if let SettingsChanged::Ok(settings) = &mut result {
                    if let Err(e) = shared_agents(&p.home, settings) {
                        result = SettingsChanged::Err {status:500,message:e.to_string(),problem:None};
                    }
                }
                (result,receipts)
            }).await
                .map_err(|e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            match res {
                SettingsChanged::Ok(s) => Ok(RouteReply::json_as_kept::<200>(if receipt {json!({"settings":s,"configChanges":receipts})} else {Value::Object(s)})),
                SettingsChanged::Err { status, message, problem } => Err(SettingsChanged::into_refusal(status, message, problem)),
            }
        }
    });
}
