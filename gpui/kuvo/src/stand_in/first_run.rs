//! What the stand-in box says for a first run: whether you've had it (`welcomed` in `kuvo/setup`,
//! set through `POST kuvo/setup/welcomed`), the folders worth starting in
//! (`kuvo/folders/suggested`), a few folders of its home to browse (`kuvo/folders`), and the models
//! that need no account (`free` in `kuvo/models/offered`), and the welcome's coding agents
//! (`kuvo/setup/ready`'s `welcome`, as the box words them). All made up.

use serde_json::{Value, json};

use super::HOME;

const DAY: f64 = 24.0 * 60.0 * 60_000.0;

/// How the stand-in's computer stands as a first run meets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    /// A new computer: no coding agent installed, nothing signed in, only the free models run.
    Nothing,
    /// Several agents: two signed in, one whose sign-in ended, one signed out, one not installed.
    Crowded,
    /// A model runs already and nothing needs you: every sign-in there is works.
    Running,
    /// Two agents ready (Claude Code, Codex), one signed out (Cursor), three not installed.
    Mixed,
    /// Six agents ready, every one there is.
    AllReady,
    /// Four agents ready (Claude Code, Codex, Antigravity, Cursor), two not installed.
    FourReady,
    /// Eight agents ready: the six, and two more coding agents added (#5653).
    EightReady,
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
            "four-ready" => Some(Scenario::FourReady),
            "eight-ready" => Some(Scenario::EightReady),
            _ => None,
        }
    }
}

/// What the stand-in says for a first run.
#[derive(Clone, Debug)]
pub struct FirstRun {
    /// Whether the first run's been had (as a box says once it has: the stand-in's sample has).
    pub welcomed: bool,
    /// Setting `welcomed` is turned away (`503`).
    pub welcomed_fails: bool,
    /// Its setup can't be read now (`503`).
    pub setup_fails: bool,
    /// What it says of `ready` in `kuvo/setup/ready`, in place of what it would work out; and
    /// that it can't say now (`503`).
    pub ready_says: Option<bool>,
    pub ready_fails: bool,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// It says no welcome rows, as a box before #5629.
    pub no_welcome: bool,
    /// The models that need no account are offered too.
    pub free: bool,
    /// No account's model runs: only the free ones are offered.
    pub only_free: bool,
    /// It suggests no folder (a new computer).
    pub no_folders: bool,
    /// Its suggested folders can't be read now (`503`).
    pub folders_fail: bool,
    /// The folders New Folder… made (`POST kuvo/folders {"in", "name"}`), by their full paths.
    pub made_folders: Vec<String>,
}

impl Default for FirstRun {
    fn default() -> FirstRun {
        FirstRun { welcomed: true, welcomed_fails: false, setup_fails: false, ready_says: None, ready_fails: false, no_welcome: false, free: false, only_free: false, no_folders: false, folders_fail: false, made_folders: Vec::new() }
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

/// The welcome's coding agents, as a box words them (`kuvo/setup/ready`'s `welcome`, #5629): one
/// row per agent, ready first, then signed out, then not installed, with the folds' words and the
/// card's title, line and way on. `agents`: the coding agents' accounts (each with its `name`, and
/// `removed` where it was taken out here); `engine_ready`: whether one of OpenCode's providers is
/// signed in (none: they couldn't be read). As the box's own (kuvo_work, first_run_agents.rs), held to the same vectors.
pub fn welcome(agents: &[Value], engine_ready: Option<bool>) -> Value {
    let (mut ready, mut signed_out, mut not_installed) = (Vec::new(), Vec::new(), Vec::new());
    for agent in agents.iter().filter(|row| row["id"].is_string() && row["added"] != true && row["removed"] != true) {
        let service = &agent["service"];
        let opencode = agent["id"] == "opencode-agent";
        let state = agent["state"].as_str().unwrap_or_default();
        let added_in = service.is_string() && agents.iter().any(|each| each["added"] == true && each["service"] == *service && each["state"] == "signedIn");
        let mut row = json!({ "id": agent["id"], "name": agent["name"] });
        if service.is_string() {
            row["icon"] = service.clone();
        }
        let actions = agent["actions"].as_array().cloned().unwrap_or_default();
        let offered = |ids: &[&str]| actions.iter().find(|action| action["id"].as_str().is_some_and(|id| ids.contains(&id))).cloned();
        let action = |id: &str, label: &str, busy: &str, from: Option<&Value>| {
            let mut action = json!({ "id": id, "label": label, "busy": busy });
            if from.is_some_and(|from| from["here"] == true) {
                action["here"] = json!(true);
            }
            action
        };
        if state == "notInstalled" {
            row["state"] = json!("notInstalled");
            row["words"] = json!("Not installed");
            if let Some(install) = offered(&["install"]) {
                row["action"] = action("install", "Install", "Installing…", Some(&install));
            }
            not_installed.push(row);
        } else if if opencode { engine_ready == Some(true) } else { state == "signedIn" || added_in } {
            row["state"] = json!("ready");
            row["words"] = json!("Ready");
            ready.push(row);
        } else {
            row["state"] = json!("signedOut");
            row["words"] = json!(match state {
                _ if opencode && engine_ready.is_none() => "Couldn’t check",
                "ended" => "Sign-in ended",
                "unchecked" => "Couldn’t check",
                "problem" => "Sign-in problem",
                _ => "Signed out",
            });
            let sign_in = offered(&["signIn", "signInAgain"]);
            if sign_in.is_some() || opencode {
                row["action"] = action("signIn", "Sign In", "Signing in…", sign_in.as_ref());
            }
            signed_out.push(row);
        }
    }
    let installed = ready.len() + signed_out.len();
    let mut answer = json!({
        "title": if installed == 0 { "Install a coding agent to get started" } else { "Welcome to Kuvo" },
        "next": if ready.is_empty() { json!({ "label": "Skip for now", "quiet": true }) } else { json!({ "label": "Continue", "quiet": false }) },
    });
    if installed == 0 {
        answer["line"] = json!("Pick any agent below—you can add more anytime.");
    }
    if installed > 0 && !not_installed.is_empty() {
        answer["installFold"] = json!({ "words": format!("Install more agents ({})", not_installed.len()) });
    }
    answer["agents"] = json!(ready.into_iter().chain(signed_out).chain(not_installed).collect::<Vec<_>>());
    answer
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
            ("POST", "kuvo/setup/welcomed") if self.welcomed_fails => (503, json!({ "message": "Kuvo on this computer isn’t answering." })),
            ("POST", "kuvo/setup/welcomed") => match body["welcomed"].as_bool() {
                Some(welcomed) => {
                    self.welcomed = welcomed;
                    (200, json!({ "welcomed": welcomed }))
                }
                None => (400, json!({ "message": "Say welcomed as true or false." })),
            },
            ("GET", "kuvo/folders/suggested") if self.folders_fail => (503, json!({ "message": "Kuvo on this computer isn’t answering." })),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The stand-in words the welcome's agents as the box does, by the shared vectors.
    #[test]
    fn the_welcomes_agents_are_the_boxs() {
        let vectors: Value = serde_json::from_str(include_str!("../../../../protocol/vectors/first-run-agents.json")).unwrap();
        for case in vectors["cases"].as_array().unwrap() {
            assert_eq!(welcome(case["agents"].as_array().unwrap(), case["engineReady"].as_bool()), case["welcome"], "{}", case["about"]);
        }
    }
}
