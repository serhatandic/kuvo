//! What the page of one thing says over its facts: whose a skill is, where it's from and what's
//! inside; how a service is signed in to and where it runs; and what an update changes. `about`
//! on an item's details, so every app says the same.

use super::*;
use crate::skills::{look::is_script, store::megabytes};

/// What's in a skill's folder, and whether any of it runs.
pub(super) fn inside(files: usize, scripts: usize, size: u64) -> Option<(String, Option<String>)> {
    let words = match files {
        0 => return None,
        1 => return Some(("Only instructions".into(), None)),
        2 => "Instructions and 1 more file".to_owned(),
        n => format!("Instructions and {} more files", n - 1),
    };
    let words = if size >= 1024 * 1024 { format!("{words}, {}", megabytes(size)) } else { words };
    let runs = match scripts {
        0 => "None of them is a script.".to_owned(),
        1 => "One of them is a script an agent can run. Your permissions decide if it asks first.".to_owned(),
        n => format!("{n} of them are scripts an agent can run. Your permissions decide if it asks first."),
    };
    Some((words, Some(runs)))
}

fn fact(name: &str, value: &str, under: Option<&str>) -> Value {
    let mut fact = json!({ "name": name, "value": value });
    if let Some(under) = under { fact["under"] = json!(under); }
    fact
}

/// A skill's page, from its details as they're answered. (Of a folder only this computer has, they
/// hold its SKILL.md alone: what else is in it isn't said.)
pub(super) fn skill(card: &Value) -> Value {
    let row = page::skill(card);
    let kuvos = opt(card, "origin") == Some("catalog") || card["location"] == "Built in";
    let had = card["installed"] == true;
    let repository = opt(&card["source"], "repository");
    let by = match (opt(card, "origin"), repository.and_then(|r| r.split_once('/'))) {
        _ if kuvos => Some("by Kuvo".to_owned()),
        (_, Some((owner, _))) => Some(format!("by {owner}")),
        (Some("created"), _) => Some("Written by you".to_owned()),
        (Some("folder"), _) => Some("Added from a folder or a ZIP".to_owned()),
        _ => None,
    };
    let mut about = json!({ "title": row["title"], "description": str_at(card, "summary"), "icon": row["icon"] });
    if let Some(picture) = opt(&row, "picture") { about["picture"] = json!(picture); }
    if let Some(by) = by { about["line"] = json!(by); }
    let mut facts = Vec::new();
    if kuvos {
        facts.push(fact("From", "Kuvo’s list", None));
    } else if let Some(repository) = repository {
        let mut from = fact("From", &format!("github.com/{repository}"), opt(&card["source"], "path").filter(|p| !p.is_empty()));
        from["link"] = json!(format!("https://github.com/{repository}"));
        facts.push(from);
    } else if opt(card, "origin") == Some("found") && let Some(place) = opt(card, "location") {
        facts.push(fact("From", place, Some("A folder of this computer’s. Kuvo leaves it as it is.")));
    }
    if !matches!(opt(card, "origin"), Some("found" | "local")) && let Some(files) = card["files"].as_array().or(card["available"]["files"].as_array()) {
        let size: usize = files.iter().map(|f| str_at(f, "data").len() / 4 * 3).sum();
        if let Some((words, runs)) = inside(files.len(), files.iter().filter(|f| is_script(str_at(f, "path"))).count(), size as u64) {
            facts.push(fact("Inside", &words, runs.as_deref()));
        }
    }
    if let Some(place) = opt(card, "detail") { facts.push(fact("Where", place, None)); }
    about["facts"] = json!(facts);
    if had && card["available"].is_object() {
        let words = match (opt(card, "version"), opt(&card["available"], "version")) {
            (Some(had), Some(new)) if had != new => format!("Version {new} is out."),
            _ => "There’s a newer version.".to_owned(),
        };
        about["update"] = json!(format!("{words} {}", if tells_agents_more(&card["available"]) { "It changes what agents are told." } else { "What agents are told stays the same." }));
    }
    about
}

fn tells_agents_more(available: &Value) -> bool {
    available["changes"].as_array().into_iter().flatten().any(|c| opt(c, "path").is_some_and(|p| p.eq_ignore_ascii_case("SKILL.md")))
}

/// What an update changes, over its diff: put on `available`.
pub(super) fn update(card: &mut Value) {
    let changes: Vec<&str> = card["available"]["changes"].as_array().into_iter().flatten().filter_map(|c| opt(c, "path")).collect();
    if changes.is_empty() { return; }
    let scripts = changes.iter().filter(|path| is_script(path)).count();
    let files = if changes.len() == 1 { "One file changed".to_owned() } else { format!("{} files changed", changes.len()) };
    let what = match (changes.len(), scripts) {
        (_, 0) => format!("{files}, and no scripts."),
        (1, _) => format!("{files}, and it’s a script agents can run."),
        (_, 1) => format!("{files}, one of them a script agents can run."),
        (_, n) => format!("{files}, {n} of them scripts agents can run."),
    };
    let next = if tells_agents_more(&card["available"]) { "Agents follow the new instructions from their next message." } else { "Agents use the new version from their next message." };
    let versions = match (opt(card, "version"), opt(&card["available"], "version")) {
        (Some(had), Some(new)) if had != new => Some(format!("from version {had} to {new}")),
        _ => None,
    };
    let whose = match opt(&card["source"], "repository").and_then(|r| r.split_once('/')) {
        Some((owner, _)) => format!("by {owner}"),
        None => "by Kuvo".to_owned(),
    };
    card["available"]["line"] = json!(versions.map_or_else(|| whose.clone(), |versions| format!("{whose}, {versions}")));
    card["available"]["words"] = json!(format!("{what} {next}"));
}

/// The service a sign-in is with, as people call its site: not the address agents use.
fn site(address: &str) -> Option<String> {
    let host = url::Url::parse(address).ok()?.host_str()?.to_owned();
    let plain = ["mcp.", "api.", "www."].iter().find_map(|start| host.strip_prefix(start)).filter(|rest| rest.contains('.')).unwrap_or(&host);
    Some(plain.to_owned())
}

/// An integration's page. A computer's own command keeps its line to itself: it can hold a secret.
pub(super) fn integration(card: &Value) -> Value {
    let had = card["installed"] == true;
    let command = card["transport"] == "local";
    let computer = opt(card, "computerName");
    let address = opt(card, "url").and_then(crate::marketplace::integrations::display_address).or_else(|| opt(card, "address").map(str::to_owned));
    let line = match (command, opt(card, "summary").filter(|s| !s.is_empty())) {
        (true, _) => "An integration that runs as a command".to_owned(),
        (_, Some(summary)) => summary.to_owned(),
        _ => "An integration you added".to_owned(),
    };
    let mut facts = Vec::new();
    if !had && let Some(auth) = opt(card, "auth") {
        let site = opt(card, "url").and_then(site).unwrap_or_else(|| str_at(card, "title").to_owned());
        let (how, under) = match auth {
            "open" => ("None needed. It’s public.".to_owned(), None),
            "token" => (format!("With a token you make on {site}"), Some("Once on each of your computers, for every agent there.")),
            _ => (format!("In your browser, on {site}"), Some("Once on each of your computers, for every agent there.")),
        };
        facts.push(fact("Sign-in", &how, under));
    }
    if let Some(address) = address.filter(|_| !command) {
        facts.push(fact("Address", address.trim_start_matches("https://"), None));
    }
    if let Some(computer) = computer { facts.push(fact("Runs on", computer, Some("Only agents on that computer can use it."))); }
    let mut about = json!({ "title": card["title"], "line": line, "icon": if command { "terminal" } else { "globe" }, "facts": facts });
    if let Some(logo) = opt(card, "logo") { about["picture"] = json!(logo); }
    if had && card["off"]["everywhere"] == true {
        about["off"] = json!(off(card));
    }
    // (Someone's needed: said once over the rows, with what it means for the agents.)
    let signed = &card["signedIn"];
    if had && signed["count"] == 0 && signed["action"].is_object() {
        let title = str_at(card, "title");
        about["needs"] = json!(if card["status"]["tone"] == "warning" {
            format!("{title} ended the sign-in. Agents can’t reach it until you sign in again.")
        } else {
            format!("Agents can’t reach {title} until you sign in.")
        });
    }
    about
}

/// What it means that it's off everywhere it was, and what's kept meanwhile.
fn off(card: &Value) -> String {
    let rows = card["signIns"].as_array().map(Vec::as_slice).unwrap_or_default();
    let place = if rows.len() > 1 { "Off on all your computers" } else { "Off" };
    // (Its sign-in only where it's known: a locked vault, say, doesn't tell.)
    let signs_in = matches!(opt(card, "auth"), Some("oauth" | "token")) && !rows.is_empty();
    let then = if signs_in && rows.iter().all(|row| row["at"].is_number()) { " It stays signed in." }
        else if signs_in && rows.len() == 1 && rows[0]["line"].is_string() { " You sign in again then." }
        else { "" };
    format!("{place}. No agent uses it until you turn it on.{then}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(about: &Value) -> Vec<(&str, &str)> {
        about["facts"].as_array().unwrap().iter().map(|f| (str_at(f, "name"), str_at(f, "value"))).collect()
    }

    #[test]
    fn a_skills_folder_is_told_in_words() {
        assert_eq!(inside(0, 0, 0), None, "what isn’t known isn’t said");
        assert_eq!(inside(1, 0, 900).unwrap(), ("Only instructions".to_owned(), None));
        assert_eq!(inside(68, 5, 900).unwrap().0, "Instructions and 67 more files");
        assert_eq!(inside(552, 0, 2_936_013).unwrap(), ("Instructions and 551 more files, 2.8 MB".to_owned(), Some("None of them is a script.".to_owned())));
    }

    #[test]
    fn a_skill_from_github_says_whose_it_is_and_what_an_update_changes() {
        let mut card = json!({
            "id": "review-ui", "title": "review-ui", "summary": "Check a screen.", "installed": true, "origin": "github",
            "source": { "repository": "acme/kit", "path": "skills/review-ui", "commit": "abc" },
            "files": [{ "path": "SKILL.md", "data": "" }, { "path": "scripts/check.sh", "data": "" }],
            "available": { "changes": [{ "path": "SKILL.md" }, { "path": "scripts/check.sh" }] },
        });
        let about = skill(&card);
        assert_eq!((str_at(&about, "title"), str_at(&about, "line")), ("Review UI", "by acme"));
        assert_eq!(facts(&about), [("From", "github.com/acme/kit"), ("Inside", "Instructions and 1 more file")]);
        assert_eq!(about["update"], "There’s a newer version. It changes what agents are told.");
        update(&mut card);
        assert_eq!(card["available"]["line"], "by acme");
        assert_eq!(card["available"]["words"], "2 files changed, one of them a script agents can run. Agents follow the new instructions from their next message.");
    }

    #[test]
    fn a_service_says_how_its_signed_in_to_before_and_what_it_needs_after() {
        let new = json!({ "id": "tracker", "title": "Tracker", "summary": "Issues.", "installed": false, "auth": "oauth", "url": "https://mcp.tracker.example/mcp?key=secret" });
        assert_eq!(facts(&integration(&new)), [("Sign-in", "In your browser, on tracker.example"), ("Address", "mcp.tracker.example")]);
        let mut had = new.clone();
        had["installed"] = json!(true);
        had["signedIn"] = json!({ "count": 0, "of": 2, "action": { "count": 2 } });
        had["status"] = json!({ "tone": "warning" });
        assert_eq!(integration(&had)["needs"], "Tracker ended the sign-in. Agents can’t reach it until you sign in again.");
        assert_eq!(facts(&integration(&had)), [("Address", "mcp.tracker.example")]);
    }

    #[test]
    fn a_computers_own_command_is_named_by_where_it_runs() {
        let about = integration(&json!({ "title": "files", "summary": "", "transport": "local", "installed": true, "computerName": "Studio Mini" }));
        assert_eq!(about["line"], "An integration that runs as a command");
        assert_eq!(facts(&about), [("Runs on", "Studio Mini")]);
    }
}
