//! What a page says over its facts (`about` on details), as the box words it.

use super::*;

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn fact(name: &str, value: &str, under: Option<&str>) -> Value {
    let mut fact = json!({ "name": name, "value": value });
    if let Some(under) = under {
        fact["under"] = json!(under);
    }
    fact
}

/// What's in a folder of `files` files, `scripts` of them an agent can run.
pub(super) fn inside(files: usize, scripts: usize) -> (String, Option<String>) {
    let words = match files {
        1 => return ("Only instructions".into(), None),
        2 => "Instructions and 1 more file".to_owned(),
        n => format!("Instructions and {} more files", n - 1),
    };
    let runs = match scripts {
        0 => "None of them is a script.".to_owned(),
        1 => "One of them is a script an agent can run. Your permissions decide if it asks first.".to_owned(),
        n => format!("{n} of them are scripts an agent can run. Your permissions decide if it asks first."),
    };
    (words, Some(runs))
}

pub(super) fn skill(card: &Value) -> Value {
    let (origin, repository) = (text(card, "origin"), card["source"]["repository"].as_str());
    let owner = repository.and_then(|repository| repository.split('/').next());
    let kuvos = origin == "catalog";
    let title = if kuvos { text(card, "title").to_owned() } else { looks::title_of(text(card, "title")) };
    let line = match (kuvos, owner, origin) {
        (true, ..) => "by Kuvo".to_owned(),
        (_, Some(owner), _) => format!("by {owner}"),
        (_, _, "created") => "Written by you".to_owned(),
        (_, _, "folder") => "Added from a folder or a ZIP".to_owned(),
        _ => String::new(),
    };
    let mut about = json!({ "title": title, "line": line, "description": card["summary"], "icon": if kuvos { "sparkle" } else if matches!(origin, "created" | "local") { "pencil" } else { "folder" } });
    if let Some(owner) = owner {
        about["picture"] = json!(format!("kuvo/marketplace/makers/{owner}"));
    }
    let mut facts = Vec::new();
    if kuvos {
        facts.push(fact("From", "Kuvo’s list", None));
    } else if let Some(repository) = repository {
        let mut from = fact("From", &format!("github.com/{repository}"), card["source"]["path"].as_str().filter(|path| !path.is_empty()));
        from["link"] = json!(format!("https://github.com/{repository}"));
        facts.push(from);
    }
    if let Some(files) = card["files"].as_array().filter(|_| origin != "local") {
        let (words, runs) = inside(files.len(), files.iter().filter(|file| text(file, "path").ends_with(".sh")).count());
        facts.push(fact("Inside", &words, runs.as_deref()));
    }
    if let Some(place) = card["detail"].as_str() {
        facts.push(fact("Where", place, None));
    }
    about["facts"] = json!(facts);
    if card["installed"] == true && card["available"]["changes"].is_array() {
        about["update"] = json!("There’s a newer version. It changes what agents are told.");
    }
    about
}

/// What an update changes, over its diff.
pub(super) fn update(card: &mut Value) {
    let Some(changes) = card["available"]["changes"].as_array().map(Vec::len) else { return };
    let whose = card["source"]["repository"].as_str().and_then(|repository| repository.split('/').next()).unwrap_or("Kuvo").to_owned();
    card["available"]["line"] = json!(format!("by {whose}"));
    card["available"]["words"] = json!(format!("{changes} files changed, and no scripts. Agents follow the new instructions from their next message."));
}

pub(super) fn integration(card: &Value) -> Value {
    let (had, command) = (card["installed"] == true, card["transport"] == "local");
    let site = text(card, "url").trim_start_matches("https://").split('/').next().unwrap_or_default().trim_start_matches("mcp.").trim_start_matches("api.").to_owned();
    let mut facts = Vec::new();
    if !had && let Some(auth) = card["auth"].as_str() {
        let once = Some("Once on each of your computers, for every agent there.");
        facts.push(match auth {
            "open" => fact("Sign-in", "None needed. It’s public.", None),
            "token" => fact("Sign-in", &format!("With a token you make on {site}"), once),
            _ => fact("Sign-in", &format!("In your browser, on {site}"), once),
        });
    }
    let address = card["url"].as_str().and_then(|url| url.strip_prefix("https://")).map(|rest| rest.split('?').next().unwrap_or(rest));
    if let Some(address) = address.filter(|_| !command) {
        facts.push(fact("Address", address, None));
    }
    if let Some(computer) = card["computerName"].as_str() {
        facts.push(fact("Runs on", computer, Some("Only agents on that computer can use it.")));
    }
    let line = match (command, text(card, "summary")) {
        (true, _) => "An integration that runs as a command",
        (_, "" | "Custom MCP server.") => "An integration you added",
        (_, summary) => summary,
    };
    let mut about = json!({ "title": card["title"], "line": line, "icon": if command { "terminal" } else { "globe" }, "facts": facts });
    if card["logo"].is_string() {
        about["picture"] = card["logo"].clone();
    }
    if had && card["off"]["everywhere"] == true {
        let rows = card["signIns"].as_array().map(Vec::as_slice).unwrap_or_default();
        let signs_in = matches!(card["auth"].as_str(), Some("oauth" | "token")) && !rows.is_empty();
        let then = if signs_in && rows.iter().all(|row| row["at"].is_number()) {
            " It stays signed in."
        } else if signs_in && rows.len() == 1 && rows[0]["line"].is_string() {
            " You sign in again then."
        } else {
            ""
        };
        about["off"] = json!(format!("{}. No agent uses it until you turn it on.{then}", if rows.len() > 1 { "Off on all your computers" } else { "Off" }));
    }
    let signed = &card["signedIn"];
    if had && signed["count"] == 0 && signed["action"].is_object() {
        let title = text(card, "title");
        about["needs"] = json!(if card["status"]["tone"] == "warning" { format!("{title} ended the sign-in. Agents can’t reach it until you sign in again.") } else { format!("Agents can’t reach {title} until you sign in.") });
    }
    about
}
