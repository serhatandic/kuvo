//! Suggestions in the conversation's composer, using the resident inventory and the
//! same folder tree and names that the other views read. A short-lived listing is
//! shared as each letter is typed, and there is no background refresh.
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use http::StatusCode;
use kuvo_engine::LocalSessions;
use kuvo_peers::setup_lists::Reader;
use kuvo_protocol::routes::get_kuvo_sessions_id_mentions as route;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_services::files::Places;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use unicode_segmentation::UnicodeSegmentation;

const MOST: usize = 20;
const DEFAULT: usize = 8;
const LISTED_FOR: Duration = Duration::from_secs(5);

struct File {
    path: String,
    folder: usize,
    mention: String,
    name: String,
    modified: Option<u64>,
    is_folder: bool,
}
impl File {
    fn mention(&self) -> Value {
        let detail = (!self.is_folder)
            .then(|| self.path.rsplit_once('/').map(|(parent, _)| parent))
            .flatten();
        json!({"text":format!("@{}",self.mention),"title":self.name,"detail":detail,"kind":if self.is_folder {"folder"} else {"file"},"session":null})
    }
    fn rank(&self, query: &str) -> Option<u8> {
        let name = self.name.to_lowercase();
        if name == query {
            Some(0)
        } else if name.starts_with(query) {
            Some(1)
        } else if name.contains(query) {
            Some(2)
        } else if self.path.to_lowercase().contains(query) {
            Some(3)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Cache(Mutex<VecDeque<Arc<Listing>>>);
struct Listing {
    roots: Vec<String>,
    dated: bool,
    at: Instant,
    files: watch::Receiver<Option<Arc<Vec<File>>>>,
    cancel: CancellationToken,
    waiting: Mutex<usize>,
}
struct Waiter(Arc<Listing>);
impl Drop for Waiter {
    fn drop(&mut self) {
        let mut waiting = self
            .0
            .waiting
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *waiting -= 1;
        if *waiting == 0 && self.0.files.borrow().is_none() {
            self.0.cancel.cancel();
        }
    }
}
impl Cache {
    fn entry(&self, roots: Vec<String>, dated: bool, places: Places) -> Waiter {
        let mut entries = self.0.lock().unwrap_or_else(|error| error.into_inner());
        entries.retain(|entry| entry.at.elapsed() < LISTED_FOR && !entry.cancel.is_cancelled());
        for entry in entries
            .iter()
            .filter(|entry| entry.roots == roots && entry.dated == dated)
            .chain(
                entries
                    .iter()
                    .filter(|entry| !dated && entry.dated && entry.roots == roots),
            )
        {
            let mut waiting = entry
                .waiting
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if !entry.cancel.is_cancelled() {
                *waiting += 1;
                return Waiter(entry.clone());
            }
        }
        let (send, files) = watch::channel(None);
        let cancel = CancellationToken::new();
        let entry = Arc::new(Listing {
            roots: roots.clone(),
            dated,
            at: Instant::now(),
            files,
            cancel: cancel.clone(),
            waiting: Mutex::new(1),
        });
        tokio::spawn(async move {
            let files = list_files(&places, &roots, dated, &cancel).await;
            if !cancel.is_cancelled() {
                send.send_replace(Some(Arc::new(files)));
            }
        });
        entries.push_back(entry.clone());
        if entries.len() > 20 {
            entries.pop_front();
        }
        Waiter(entry)
    }
}

fn basename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

async fn list_files(
    places: &Places,
    roots: &[String],
    dated: bool,
    cancel: &CancellationToken,
) -> Vec<File> {
    let several = roots.len() > 1;
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for (folder, root) in roots.iter().enumerate() {
        let name = basename(root);
        let prefix = if several {
            format!("{name}/")
        } else {
            String::new()
        };
        if several {
            folders.push(File {
                path: prefix.clone(),
                folder,
                mention: prefix.clone(),
                name: name.into(),
                modified: None,
                is_folder: true,
            });
        }
        if let Some((listed, modified)) =
            kuvo_services::files::list_for_mentions(places, root, dated, cancel).await
        {
            for (index, name) in listed.into_iter().enumerate() {
                let path = format!("{prefix}{name}");
                files.push(File {
                    path: path.clone(),
                    folder,
                    mention: if folder == 0 { name.clone() } else { path },
                    name: basename(&name).into(),
                    modified: modified
                        .as_ref()
                        .and_then(|times| times.get(index).copied().flatten()),
                    is_folder: false,
                });
            }
        }
    }
    if dated {
        files.sort_by_key(|file| std::cmp::Reverse(file.modified));
    }
    folders.extend(files);
    folders
}

fn ranked(files: &[File], typed: &str, limit: usize) -> Vec<Value> {
    if typed.is_empty() {
        return files.iter().take(limit).map(File::mention).collect();
    }
    let typed = typed.to_lowercase();
    let mut found: Vec<_> = files
        .iter()
        .filter_map(|file| {
            file.rank(&typed)
                .map(|rank| (rank, file.path.graphemes(true).count(), file))
        })
        .collect();
    found.sort_by(|(a, size_a, one), (b, size_b, two)| {
        a.cmp(b)
            .then(one.folder.cmp(&two.folder))
            .then(size_a.cmp(size_b))
            .then_with(|| one.path.encode_utf16().cmp(two.path.encode_utf16()))
    });
    found
        .into_iter()
        .take(limit)
        .map(|(_, _, file)| file.mention())
        .collect()
}

fn roots(home: &Path, folder: &str, project: Option<&str>) -> Result<Vec<String>, Refusal> {
    if folder.is_empty() {
        return Ok(Vec::new());
    }
    let mut roots = vec![folder.to_owned()];
    let project = project.unwrap_or(folder);
    let projects = kuvo_services::git::read_projects(home).map_err(|error| {
        Refusal::unsupported_record(kuvo_protocol::version::UnsupportedFormatVersion {
            code: kuvo_protocol::version::FormatRefusalCode::UnsupportedFormatVersion,
            message: error.to_string(),
        })
    })?;
    if let Some(own) = projects
        .iter()
        .find(|each| each.get("directory").and_then(Value::as_str) == Some(project))
    {
        if own
            .get("addedByBox")
            .is_some_and(|value| !value.is_null() && value != false)
        {
            return Ok(roots);
        }
        let others: Vec<_> = own
            .get("folders")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !others.contains(&folder) {
            roots.extend(others.into_iter().map(str::to_owned));
        }
    }
    Ok(roots)
}

/// The engine already has local session titles. Supply the same bot names and peer
/// announcements as the picker so a picked address also resolves on send and edit.
pub fn names(home: &Path, peers: &Reader) -> Vec<kuvo_engine::MentionName> {
    use crate::groups::named::{AgentKind, directory};
    use kuvo_engine::{MentionKind, MentionName};

    directory(home, &peers.view(), None, false)
        .agents
        .into_iter()
        .map(|agent| MentionName {
            session: agent.session,
            name: agent.name,
            kind: match agent.kind {
                AgentKind::Bot => MentionKind::Bot,
                AgentKind::Session => MentionKind::Session,
            },
            project: agent.project,
            machine: agent.machine,
            about: agent.about,
        })
        .collect()
}

pub fn register(
    routes: &mut Registry,
    home: PathBuf,
    places: Places,
    sessions: LocalSessions,
    peers: Reader,
) {
    let cache = Arc::new(Cache::default());
    // (The list as last read here: read again, only its changed rows are, #5263.)
    let followed = Arc::new(std::sync::Mutex::new(None::<kuvo_peers::lists::LocalList>));
    routes.register::<route::Spec, _, _>(Access::Any, move |call| {
        let (home, places, sessions, peers, cache, followed) = (home.clone(), places.clone(), sessions.clone(), peers.clone(), cache.clone(), followed.clone());
        async move {
            let session = percent_encoding::percent_decode_str(call.param("id").unwrap_or_default()).decode_utf8_lossy();
            let query = call.request.path.split_once('?').map_or("", |(_, query)| query);
            let query: std::collections::HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes()).collect();
            let typed = query.get("q").map_or("", |value| value.as_ref());
            let limit = query.get("limit").and_then(|value| value.parse::<usize>().ok()).filter(|limit| *limit > 0).map_or(DEFAULT, |limit| limit.min(MOST));
            let kind = query.get("for").map(|value| value.as_ref());
            if !matches!(kind, Some("files" | "agents")) { return Err(Refusal::new(StatusCode::BAD_REQUEST, "Use for=agents or for=files.")); }
            let catalog = sessions.catalog();
            if !catalog.is_listed() { return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The coding agents on this computer aren't ready yet.")); }
            let row = catalog.row(session.as_ref()).filter(|row| !row.flag("away"));
            let missing = || Refusal::new(StatusCode::NOT_FOUND, "There's no such conversation here.");
            let result = if kind == Some("agents") {
                // The first message has no session to exclude yet.
                if session != "new" && row.is_none() { return Err(missing()); }
                let view = peers.view();
                let local = {
                    let mut followed = followed.lock().expect("the list followed");
                    *followed = kuvo_peers::lists::LocalList::follow(followed.as_ref(), &catalog);
                    followed.clone()
                };
                let mut directory = crate::groups::named::directory(&home, &view, local.as_ref().or(view.local.list.as_ref()), false);
                directory.agents.retain(|agent| agent.session != session);
                serde_json::to_value(crate::groups::named::mentions(typed, &[], &directory.agents, limit)).map_err(|error|Refusal::new(StatusCode::INTERNAL_SERVER_ERROR,error.to_string()))?
            } else {
                let row = row.ok_or_else(missing)?;
                let roots = roots(&home, row.directory(), row.text("project"))?;
                if roots.is_empty() { json!([]) } else {
                    let dated = typed.is_empty();
                    let waiter = cache.entry(roots, dated, places);
                    let mut files = waiter.0.files.clone();
                    let got = tokio::select! {
                        result = files.wait_for(|result| result.is_some()) => result.ok().and_then(|result| result.clone()),
                        () = call.cancel.cancelled() => return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The file listing was stopped.")),
                    };
                    json!(got.as_ref().map_or_else(Vec::new, |files| ranked(files, typed, limit)))
                }
            };
            let answer = serde_json::from_value(json!({"mentions":result})).map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR,error.to_string()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });
}
