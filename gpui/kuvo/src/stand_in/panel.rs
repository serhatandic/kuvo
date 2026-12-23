//! The stand-in's answers for the side panel's tabs, as a box answers them: files found by name
//! (`kuvo/files/find`, ranked as the box ranks them), a command's output as the box cuts it
//! (`kuvo/work/background/<session>/commands/<id>/output`), a conversation's subagents at work and
//! done (`kuvo/work/subagents/<session>`).

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::git::Git;
use super::work_bars::{WorkBars, page};
use kuvo_box::subagents::DONE_FIRST;

#[derive(Default)]
pub struct Panel {
    /// Each conversation's subagents that are done, newest first.
    pub done: BTreeMap<String, Vec<Value>>,
    /// The stand-in's clock.
    pub now: f64,
}

impl Panel {
    /// What it answers of `route`, if it's one of these.
    pub fn answer(&mut self, method: &str, route: &str, query: impl Fn(&str) -> Option<String>, _body: &Value, work: &WorkBars, git: Option<&Git>) -> Option<(u16, Value)> {
        let segments: Vec<&str> = route.split('/').collect();
        Some(match (method, segments.as_slice()) {
            ("GET", ["kuvo", "files", "find"]) => {
                let (Some(directory), Some(text)) = (query("directory"), query("q")) else { return Some((400, json!({ "message": "Give a folder." }))) };
                (200, find(git, &directory, &text))
            }
            ("GET", ["kuvo", "work", "background", session, "commands", id, "output"]) => {
                let command = work.background.get(*session).and_then(|work| work["commands"].as_array().and_then(|commands| commands.iter().find(|command| command["id"] == json!(id)).cloned()));
                match (command, work.printed.get(*id)) {
                    (Some(command), printed) => (200, json!({ "command": command, "output": printed.cloned().unwrap_or_default(), "cut": false, "state": "running" })),
                    (None, _) => (200, json!({ "command": null, "output": "", "cut": false, "state": "ended" })),
                }
            }
            ("GET", ["kuvo", "work", "subagents", session]) => {
                let active: Vec<Value> = work.background.get(*session).and_then(|work| work["subagents"].as_array().cloned()).unwrap_or_default().into_iter().map(|mut row| {
                    if !row["asking"].is_boolean() {
                        row["asking"] = json!(false);
                    }
                    if !row["title"].is_string() {
                        row["title"] = json!("Subagent");
                    }
                    row
                }).collect();
                let all = self.done.get(*session).cloned().unwrap_or_default();
                let (done, more) = page(&all, "ended", None, DONE_FIRST);
                let mut list = json!({ "active": active, "done": if more { done } else { all.clone() } });
                if more && !work.counts_listed {
                    let asking = active.iter().filter(|row| row["asking"] == true).count();
                    list["line"] = json!(kuvo_protocol::section_lines::subagents(active.len() - asking, asking, all.len()));
                }
                (200, list)
            }
            ("GET", ["kuvo", "work", "subagents", session, "done"]) => {
                if work.pages_fail { return Some((503, json!({ "message": "Not now." }))) }
                let (done, more) = page(self.done.get(*session).map(Vec::as_slice).unwrap_or_default(), "ended", query("before").as_deref(), DONE_FIRST);
                (200, json!({ "done": done, "more": more }))
            }
            _ => return None,
        })
    }
}

/// The files under `directory` whose path has `text`, as the box ranks them: a name with it before a
/// path with it, then the shorter path; and the page it reads as.
fn find(git: Option<&Git>, directory: &str, text: &str) -> Value {
    let wanted = text.trim().to_lowercase();
    let url = if wanted.starts_with("http://") || wanted.starts_with("https://") {
        Some(text.trim().to_owned())
    } else if wanted.starts_with("localhost") {
        Some(format!("http://{}", text.trim()))
    } else {
        None
    };
    let mut found: Vec<(bool, String, String, String)> = Vec::new();
    if let Some(git) = git
        && !wanted.is_empty()
        && url.is_none()
    {
        let mut folders = vec![directory.trim_end_matches('/').to_owned()];
        while let Some(folder) = folders.pop() {
            let Some(Ok((inside, files))) = git.folders.get(&folder) else { continue };
            folders.extend(inside.iter().map(|name| format!("{folder}/{name}")));
            for name in files {
                let path = format!("{folder}/{name}");
                let relative = path.strip_prefix(&format!("{directory}/")).unwrap_or(&path).to_owned();
                if relative.to_lowercase().contains(&wanted) {
                    let within = relative.rsplit_once('/').map(|(folder, _)| folder.to_owned()).unwrap_or_default();
                    found.push((!name.to_lowercase().contains(&wanted), relative.clone(), path, within));
                }
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.len().cmp(&b.1.len())).then(a.1.cmp(&b.1)));
    let files: Vec<Value> = found.into_iter().map(|(_, _, path, folder)| json!({ "path": path, "name": path.rsplit('/').next().unwrap_or(&path), "folder": folder })).collect();
    json!({ "url": url, "files": files })
}
