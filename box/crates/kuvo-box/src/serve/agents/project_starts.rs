//! `kuvo/project-starts`: what a project's own files would start by themselves, and the person's yes
//! or no to it. Followed only while a client has a conversation there open, and told only what changed.
//! A conversation in Full Access (`session`) isn't asked, and is told so as its mode changes.

mod saved;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use http::StatusCode;
use kuvo_agents::{
    accounts::AgentKind,
    project_starts::{self as starts, Answer, State, View, answers::Refused},
};
use kuvo_os::watch::{FileSet, WatchHub};
use kuvo_protocol::routes::{get_kuvo_project_starts as read, get_kuvo_project_starts_events as events, post_kuvo_project_starts as say};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use kuvo_store::settings_store::{self, APPROVAL, PROJECT_STARTS, SETTINGS};
use serde_json::{Map, Value, json};

/// Files written together are told together.
const GATHERS: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Clone)]
struct Here {
    home: PathBuf,
    person: PathBuf,
}

impl Here {
    async fn view(&self, asked: &Asked) -> Result<View, Refusal> {
        let (here, asked) = (self.clone(), asked.clone());
        tokio::task::spawn_blocking(move || starts::view_for(&here.home, &asked.folder, asked.session.as_deref(), Some(&here.person), kuvo_store::now_ms())).await
            .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))
    }

    async fn in_full_access(&self, asked: &Asked) -> bool {
        let Some(session) = asked.session.clone() else { return false };
        let home = self.home.clone();
        tokio::task::spawn_blocking(move || starts::in_full_access(&home, &session)).await.unwrap_or(false)
    }
}

pub(crate) fn register(home: &Path, person: &Path, routes: &mut Registry) {
    saved::register(home, routes);
    let here = Here { home: home.to_owned(), person: person.to_owned() };
    let service = here.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |call| {
        let here = service.clone();
        async move { Ok(RouteReply::json_as_kept::<200>(whole(&here.view(&asked(&call.request.path)?).await?))) }
    });
    let service = here.clone();
    routes.register::<say::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let here = service.clone();
        async move {
            let given = serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
            let folder = place(given["folder"].as_str())?;
            let answers: Option<Vec<(String, Answer)>> = given["answers"].as_array().into_iter().flatten()
                .map(|one| Some((one["digest"].as_str()?.to_owned(), serde_json::from_value(one["answer"].clone()).ok()?))).collect();
            let answers = answers.filter(|answers| !answers.is_empty())
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Say yes or no to at least one of them (answers: digest, answer)."))?;
            let done = tokio::task::spawn_blocking(move || starts::answer(&here.home, &folder, Some(&here.person), &answers, kuvo_store::now_ms())).await
                .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
            match done {
                Ok(view) => Ok(RouteReply::json_as_kept::<200>(whole(&view))),
                Err(Refused::Changed) => Err(Refusal::new(StatusCode::CONFLICT, "The project changed since. Look at what it has now.")),
                Err(Refused::Unsaved(error)) => Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, format!("Your answer couldn't be saved: {error}"))),
            }
        }
    });
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        async move {
            let asked = asked(&call.request.path)?;
            let mut files = FileSet::new(WatchHub::default());
            let mut answers = settings_store::changes(&here.home, &[PROJECT_STARTS]);
            // (What its mode comes from. A conversation's own file changes with each message, so the
            // project is only read again once the mode is another.)
            let mut header = FileSet::new(WatchHub::default());
            header.set_targets(asked.session.iter().filter_map(|session| starts::mode_file(&here.home, session)).collect(), Vec::new());
            let mut modes = settings_store::changes(&here.home, &[APPROVAL, SETTINGS]);
            let mut full_access = here.in_full_access(&asked).await;
            let mut view = here.view(&asked).await?;
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut told: Option<Value> = None;
                loop {
                    // (Set before the files are read once more, so nothing falls in between.)
                    files.set_targets(view.found.files.clone(), view.found.folders.iter().map(|folder| (folder.clone(), true)).collect());
                    let again = match here.view(&asked).await { Ok(view) => view, Err(_) => break };
                    if again.found.files != view.found.files || again.found.folders != view.found.folders {
                        view = again;
                        continue;
                    }
                    view = again;
                    let now = whole(&view);
                    if let Some(line) = changes(told.as_ref(), &now) {
                        yield JsonLine::new(serde_json::from_value(line).map_err(std::io::Error::other)?)?;
                    }
                    told = Some(now);
                    loop {
                        tokio::select! {
                            _ = call.cancel.cancelled() => return,
                            _ = files.changed() => tokio::time::sleep(GATHERS).await,
                            _ = answers.changed() => {}
                            _ = header.changed() => if here.in_full_access(&asked).await == full_access { continue },
                            _ = modes.changed() => if here.in_full_access(&asked).await == full_access { continue },
                        }
                        break;
                    }
                    full_access = here.in_full_access(&asked).await;
                    view = match here.view(&asked).await { Ok(view) => view, Err(_) => break };
                }
            }))
        }
    });
}

/// What a request asks about: `?folder=`, and `session=` for the conversation there.
#[derive(Clone)]
struct Asked {
    folder: PathBuf,
    session: Option<String>,
}

fn asked(path: &str) -> Result<Asked, Refusal> {
    let query = path.split_once('?').map_or("", |(_, query)| query);
    let said = |field: &str| url::form_urlencoded::parse(query.as_bytes()).find(|(name, _)| name == field).map(|(_, said)| said.into_owned());
    Ok(Asked { folder: place(said("folder").as_deref())?, session: said("session").filter(|session| !session.is_empty()) })
}

fn place(folder: Option<&str>) -> Result<PathBuf, Refusal> {
    let folder = folder.map(PathBuf::from).filter(|folder| folder.is_absolute())
        .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Say which folder (folder), from the start of its path."))?;
    if folder.is_dir() { Ok(folder) } else { Err(Refusal::new(StatusCode::NOT_FOUND, "That folder isn't on this computer.")) }
}

fn standing(view: &View) -> Map<String, Value> {
    let agents: Vec<_> = AgentKind::ALL.into_iter().filter(|agent| view.concerns(*agent)).map(|agent| {
        let holds = starts::can_hold(agent);
        json!({"agent": agent.name(), "name": agent.display_name(), "held": holds && view.holds(agent), "holds": holds})
    }).collect();
    let mut told = json!({
        "folder": view.found.project, "held": view.held(), "asks": view.asks(), "agents": agents, "followsFurther": false,
    });
    if let Some(why) = &view.unread {
        told["unread"] = json!(why);
    }
    told.as_object().cloned().unwrap_or_default()
}

fn whole(view: &View) -> Value {
    let mut told = standing(view);
    let entries: Vec<_> = view.entries().map(|(entry, state): (_, State)| json!({
        "digest": entry.digest, "kind": entry.kind.name(), "name": entry.name, "what": entry.what, "connects": entry.connects, "file": entry.file, "covers": entry.covers,
        "agents": entry.agents.iter().map(|agent| agent.name()).collect::<Vec<_>>(),
        "state": state.name(), "asks": entry.asks, "new": view.is_new(state),
    })).collect();
    told.insert("entries".into(), json!(entries));
    Value::Object(told)
}

/// What to tell somebody who was told `before`: nothing where it's the same.
fn changes(before: Option<&Value>, now: &Value) -> Option<Value> {
    if before == Some(now) {
        return None;
    }
    let by_digest = |told: Option<&Value>| -> HashMap<String, Value> {
        told.and_then(|told| told["entries"].as_array()).into_iter().flatten()
            .filter_map(|entry| Some((entry["digest"].as_str()?.to_owned(), entry.clone()))).collect()
    };
    let (known, entries) = (by_digest(before), by_digest(Some(now)));
    let changed: Vec<_> = now["entries"].as_array().into_iter().flatten()
        .filter(|entry| entry["digest"].as_str().and_then(|digest| known.get(digest)) != Some(*entry)).cloned().collect();
    let mut gone: Vec<_> = known.keys().filter(|digest| !entries.contains_key(*digest)).cloned().collect();
    gone.sort();
    let mut line = now.as_object().cloned().unwrap_or_default();
    line.remove("entries");
    line.insert("changed".into(), json!(changed));
    line.insert("gone".into(), json!(gone));
    Some(Value::Object(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(home: &Path, folder: &Path) -> Value {
        whole(&starts::view(home, folder, None, 1))
    }

    /// Bytes of the lines somebody with the conversation open is sent.
    #[test]
    fn a_change_is_told_as_what_changed_and_nothing_when_nothing_did() {
        let room = tempfile::tempdir().unwrap();
        let (home, folder) = (room.path().join("home"), room.path().join("shop"));
        let settings = folder.join(".claude/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        std::fs::create_dir_all(home.join("box")).unwrap();
        let mut env: Map<String, Value> = (0..200).map(|at| (format!("NAME_{at}"), json!("a value of its own"))).collect();
        std::fs::write(&settings, json!({"env": env}).to_string()).unwrap();
        let first = told(&home, &folder);
        let line = changes(None, &first).unwrap();
        assert_eq!((line["changed"].as_array().unwrap().len(), line["gone"].as_array().unwrap().len()), (200, 0));
        assert_eq!(changes(Some(&first), &told(&home, &folder)), None);

        env.insert("NAME_7".into(), json!("another"));
        std::fs::write(&settings, json!({"env": env}).to_string()).unwrap();
        let line = changes(Some(&first), &told(&home, &folder)).unwrap();
        assert_eq!((line["changed"][0]["name"].as_str(), line["changed"].as_array().unwrap().len(), line["gone"].as_array().unwrap().len()), (Some("NAME_7"), 1, 1));
        let bytes = line.to_string().len() + 1;
        println!("Conversation with 200 entries: first {} bytes, one change {bytes} bytes, same 0", changes(None, &first).unwrap().to_string().len()+1);
        assert!(bytes < 800, "{bytes} bytes for one change among 200");
    }
}
