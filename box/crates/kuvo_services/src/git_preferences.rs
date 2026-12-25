//! COMPAT(2027-03-11): Compatibility with Git preferences held by pre-0.8 Macs and boxes.
//! Goes once no supported upgrade, repair or rollback can reach this older installation.
use crate::config::{ConfigPaths, SettingChange, SettingsChanged, UNOWNED_SETTINGS};
use http::StatusCode;
use kuvo_protocol::routes::post_kuvo_git_settings_move;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::{
    files,
    format::{Error, ObjectFormat},
    locks::OwnedLock,
};
use serde_json::{Map, Value, json};
use std::{path::Path, time::Duration};

const FORMAT: ObjectFormat = ObjectFormat::additive("Git preferences migration record");
const KEYS: [(&str, &str); 3] = [
    ("branchPrefix", "branch_prefix"),
    ("commitInstructions", "commit_instructions"),
    ("pullRequestInstructions", "pull_request_instructions"),
];

fn failed(error: impl std::fmt::Display) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}
fn read(path: &Path) -> Result<Map<String, Value>, Refusal> {
    match FORMAT.read(path) {
        Ok(Some(record)) => Ok(record.fields),
        Err(error @ Error::Unsupported { .. }) => Err(failed(error)),
        _ => Ok(Map::new()),
    }
}
fn save(path: &Path, fields: Map<String, Value>) -> Result<(), Refusal> {
    files::write_secret(path, FORMAT.encode(fields).to_string().as_bytes()).map_err(failed)
}
fn change(key: &str, value: Value) -> SettingChange {
    SettingChange {
        path: vec![key.to_owned()],
        value,
        was: None,
    }
}
/// Sets each of `changes` that nothing was chosen for yet, and says whether there was one.
fn fill(paths: &ConfigPaths, mut changes: Vec<SettingChange>) -> Result<bool, Refusal> {
    let mut any = false;
    let changed = paths.change_with(|current| {
        changes.retain(|change| !current.contains_key(&change.path[0]));
        any = !changes.is_empty();
        Ok(changes)
    });
    match changed {
        SettingsChanged::Ok(_) => Ok(any),
        SettingsChanged::Err {
            status,
            message,
            problem,
        } => Err(SettingsChanged::into_refusal(status, message, problem)),
    }
}
fn take(paths: &ConfigPaths, path: &Path) -> Result<(), Refusal> {
    let mut kept = read(path)?;
    let Some(prefix) = kept.remove("branchPrefix") else {
        return Ok(());
    };
    fill(paths, prefix.is_string().then(|| change("branch_prefix", prefix)).into_iter().collect())?;
    save(path, kept)
}
pub fn keep_old_branch_prefix(paths: &ConfigPaths) {
    if !paths.owns_settings() {
        return;
    }
    let path = paths.home.join("box/git.json");
    if !path.exists() {
        return;
    }
    if let Ok(_guard) = OwnedLock::acquire(&paths.lock_file, Duration::from_secs(15)) {
        let _ = take(paths, &path);
    }
}
fn move_given(paths: &ConfigPaths, given: Value) -> Result<bool, Refusal> {
    let obj = given.as_object().ok_or_else(|| {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "Send {branchPrefix?, commitInstructions?, pullRequestInstructions?}.",
        )
    })?;
    let mut offered = Vec::new();
    for (key, target) in KEYS {
        let Some(value) = obj.get(key).filter(|value| !value.is_null()) else {
            continue;
        };
        let text = value
            .as_str()
            .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Each is text."))?;
        let text = if key == "branchPrefix" {
            text
        } else {
            text.trim()
        };
        if !text.is_empty() || key == "branchPrefix" {
            offered.push(change(target, json!(text)));
        }
    }
    if !paths.owns_settings() {
        return Err(Refusal::new(StatusCode::CONFLICT, UNOWNED_SETTINGS));
    }
    let _guard = OwnedLock::acquire(&paths.lock_file, Duration::from_secs(15)).map_err(failed)?;
    let path = paths.home.join("box/git.json");
    let mut kept = read(&path)?;
    let moved = kept.get("moved") == Some(&Value::Bool(true));
    let real = !offered.is_empty();
    let mut any = false;
    if !moved && real {
        any = fill(paths, offered)?;
        kept.insert("moved".into(), json!(true));
        save(&path, kept)?;
    }
    take(paths, &path)?;
    Ok(any)
}
pub(crate) fn register(routes: &mut Registry, paths: ConfigPaths) {
    keep_old_branch_prefix(&paths);
    routes.register::<post_kuvo_git_settings_move::Spec, _, _>(Access::Any, move |call| {
        let paths = paths.clone();
        let given = serde_json::from_slice(&call.request.body).unwrap_or(Value::Null);
        async move {
            let moved = tokio::task::spawn_blocking(move || move_given(&paths, given))
                .await
                .map_err(failed)??;
            Ok(RouteReply::json_as_kept::<200>(json!({"moved":moved})))
        }
    });
}
