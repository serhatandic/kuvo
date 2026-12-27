//! What the stand-in box says for the app's first minutes: whether they were had (`welcomed` in
//! `kuvo/setup`, set through `POST kuvo/setup/welcomed`), the folders worth starting in
//! (`kuvo/folders/suggested`), a few folders of its home to browse (`kuvo/folders`), and the models
//! that need no account (`free` in `kuvo/models/offered`). All made up.

use serde_json::{Value, json};

use super::HOME;

const DAY: f64 = 24.0 * 60.0 * 60_000.0;

/// How the stand-in's computer stands as a first run meets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    /// A new computer: no coding agent installed, nothing signed in, only the free models run.
    Nothing,
    /// The sample box, with several agents: two signed in, one whose sign-in ended, one signed out.
    Crowded,
    /// The sample box, where a model runs already and nothing needs you: every sign-in there is works.
    Running,
    /// Two agents ready (Claude Code, Codex), one signed out (Grok Build), two not installed.
    Mixed,
    /// Five agents ready, every one there is.
    AllReady,
}

impl Scenario {
    /// As the app's `--first-run <name>` names it.
    pub fn named(name: &str) -> Option<Scenario> {
        match name {
            "nothing" => Some(Scenario::Nothing),
            "crowded" => Some(Scenario::Crowded),
            "running" => Some(Scenario::Running),
            "mixed" => Some(Scenario::Mixed),
            "all-ready" => Some(Scenario::AllReady),
            _ => None,
        }
    }
}

/// What the stand-in says for a first run.
#[derive(Clone, Debug)]
pub struct FirstRun {
    /// Whether the first run's been had (as a box says once it has: the stand-in's sample has).
    pub welcomed: bool,
    /// Its setup can't be read now (`503`).
    pub setup_fails: bool,
    /// The models that need no account are offered too.
    pub free: bool,
    /// No account's model runs: only the free ones are offered.
    pub only_free: bool,
    /// It suggests no folder (a new computer).
    pub no_folders: bool,
    /// The folders New Folder… made (`POST kuvo/folders {"in", "name"}`), by their full paths.
    pub made_folders: Vec<String>,
    /// How many things to do first it finds in its projects (none: it can't say now, `503`).
    pub jobs: Option<usize>,
}

impl Default for FirstRun {
    fn default() -> FirstRun {
        FirstRun { welcomed: true, setup_fails: false, free: false, only_free: false, no_folders: false, made_folders: Vec::new(), jobs: Some(3) }
    }
}

/// The models that need no account, as the box offers them.
pub fn free_models() -> Vec<(Value, Vec<&'static str>)> {
    vec![
        (json!({ "providerID": "opencode", "id": "big-pickle", "name": "Big Pickle", "free": true }), vec![]),
        (json!({ "providerID": "opencode", "id": "grok-code", "name": "Grok Code Fast", "free": true }), vec![]),
    ]
}

/// The model a new session starts on where only the free ones run.
pub fn free_start() -> Value {
    json!({ "providerID": "opencode", "id": "big-pickle" })
}

/// A folder of the stand-in's home, as `kuvo/folders` lists it: its folders (which are
/// repositories), or why it can't be read. None for a folder that isn't one of these.
fn folder(path: &str) -> Option<Result<Vec<(&'static str, bool)>, &'static str>> {
    let path = path.trim_end_matches('/');
    let inside = if path == "~" || path.is_empty() { "" } else { path.strip_prefix(HOME)? };
    Some(match inside {
        "" => Ok(vec![("Desktop", false), ("Developer", false), ("Documents", false), ("Downloads", false), ("Projects", false)]),
        "/Projects" => Ok(vec![("api", true), ("infra", true), ("mobile", true), ("website", true)]),
        "/Developer" => Ok(vec![("dotfiles", true)]),
        "/Documents" => Ok(vec![("kuvo-notes", false), ("Taxes", false)]),
        "/Downloads" => Ok(Vec::new()),
        // (macOS would ask before a program reads it.)
        "/Desktop" => Err("Operation not permitted"),
        "/Projects/api" | "/Projects/infra" | "/Projects/mobile" | "/Projects/website" | "/Developer/dotfiles" => Ok(vec![("src", false)]),
        "/Documents/kuvo-notes" | "/Documents/Taxes" => Ok(Vec::new()),
        _ => return None,
    })
}

/// A folder's full path, from one as a request names it (`~`: the home folder).
fn full_path(path: &str) -> String {
    match path.strip_prefix('~') {
        Some(rest) => format!("{HOME}{}", rest.trim_end_matches('/')),
        None => path.trim_end_matches('/').to_owned(),
    }
}

impl FirstRun {
    /// A folder's folders with those New Folder… made in it (a made one has none), or why it
    /// can't be read; none for a folder that isn't there.
    fn listed(&self, path: &str) -> Option<Result<Vec<(String, bool)>, &'static str>> {
        let full = full_path(path);
        let made = self.made_folders.iter().filter_map(|made| made.rsplit_once('/').filter(|(parent, _)| *parent == full).map(|(_, name)| (name.to_owned(), false)));
        let mut folders: Vec<(String, bool)> = match folder(path) {
            Some(Ok(folders)) => folders.into_iter().map(|(name, repository)| (name.to_owned(), repository)).collect(),
            Some(Err(reason)) => return Some(Err(reason)),
            None if self.made_folders.contains(&full) => Vec::new(),
            None => return None,
        };
        folders.extend(made);
        folders.sort_by_key(|(name, _)| name.to_lowercase());
        Some(Ok(folders))
    }

    /// Its answer to `method route`, if it's one of these routes (`now`: the moment its sample is
    /// made at).
    pub fn answer(&mut self, method: &str, route: &str, query: &dyn Fn(&str) -> Option<String>, body: &Value, now: f64) -> Option<(u16, Value)> {
        Some(match (method, route) {
            ("GET", "kuvo/setup") if self.setup_fails => (503, json!({ "message": "Kuvo on this computer isn’t answering." })),
            ("GET", "kuvo/setup") => (200, json!({ "setup": null, "epoch": null, "primary": null, "you": { "key": null, "role": null }, "computers": [], "startsFromOthers": { "value": null, "default": "off" }, "heldBy": [], "welcomed": self.welcomed })),
            ("POST", "kuvo/setup/welcomed") => match body["welcomed"].as_bool() {
                Some(welcomed) => {
                    self.welcomed = welcomed;
                    (200, json!({ "welcomed": welcomed }))
                }
                None => (400, json!({ "message": "Say welcomed as true or false." })),
            },
            ("GET", "kuvo/folders/suggested") => {
                let suggested = |name: &str, inside: &str, repository: bool, seen: Option<f64>| json!({ "path": format!("{HOME}/{inside}/{name}"), "name": name, "repository": repository, "seen": seen.map(|seen| seen as u64) });
                let folders = if self.no_folders {
                    Vec::new()
                } else {
                    vec![
                        suggested("website", "Projects", true, Some(now - DAY)),
                        suggested("api", "Projects", true, Some(now - 3.0 * DAY)),
                        suggested("kuvo-notes", "Documents", false, Some(now - 8.0 * DAY)),
                        suggested("dotfiles", "Developer", true, None),
                        suggested("infra", "Projects", true, None),
                        suggested("mobile", "Projects", true, None),
                    ]
                };
                (200, json!({ "home": HOME, "folders": folders }))
            }
            ("GET", "kuvo/folders") => {
                let path = query("path").unwrap_or_default();
                let full = full_path(&path);
                match self.listed(&path)? {
                    Ok(folders) => (200, json!({ "path": full, "home": HOME, "parent": full.rsplit_once('/').map(|(parent, _)| if parent.is_empty() { "/" } else { parent }), "folders": folders.iter().map(|(name, repository)| json!({ "name": name, "path": format!("{}/{name}", full.trim_end_matches('/')), "repository": repository })).collect::<Vec<_>>(), "files": [], "fileEntries": [] })),
                    Err(reason) => (403, json!({ "message": format!("{full} can’t be read here."), "reason": reason })),
                }
            }
            // New Folder…, refused as a box refuses (`kuvo_services::files::folders::make`).
            ("POST", "kuvo/folders") if body.get("name").is_some() => {
                let name = body["name"].as_str().unwrap_or_default().trim().to_owned();
                let inside = body["in"].as_str().unwrap_or_default();
                if name.is_empty() {
                    return Some((400, json!({ "message": "Name the new folder." })));
                }
                if name.contains('/') {
                    return Some((400, json!({ "message": "A folder's name can't have / in it." })));
                }
                if name == "." || name == ".." {
                    return Some((400, json!({ "message": format!("{name} can't be a folder's name.") })));
                }
                let Some(Ok(there)) = self.listed(inside) else {
                    return Some((404, json!({ "message": format!("There's no folder {} here.", full_path(inside)) })));
                };
                if there.iter().any(|(each, _)| each.eq_ignore_ascii_case(&name)) {
                    return Some((409, json!({ "message": format!("There's already something called {name} there.") })));
                }
                let made = format!("{}/{name}", full_path(inside).trim_end_matches('/'));
                self.made_folders.push(made.clone());
                (200, json!({ "path": made }))
            }
            _ => return None,
        })
    }
}
