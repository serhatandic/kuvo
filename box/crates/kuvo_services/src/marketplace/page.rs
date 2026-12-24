//! The page as every app draws it: Yours, what this setup has, with what needs someone first; and
//! Browse, what it hasn't. A row carries all a list shows. Its details are its item's, by id, in
//! the answer's `areas`.

use super::*;
use super::look::first_sentence;

/// A Kuvo skill's own mark; any other is drawn as a skill. (The last ones are no longer offered,
/// but stay with whoever added them.)
const MARKS: &[(&str, &str)] = &[
    ("bugfix", "search"), ("every-interaction", "hand"), ("first-principles", "question"), ("kuvo-export", "bots"),
    ("check-a-handoff", "hand"), ("check-documentation", "file"), ("compare-sources", "library"), ("review-changes", "branch"),
    ("summarize-meeting", "note"), ("triage-bugs", "bolt"), ("triage-inbox", "list"), ("write-release-notes", "compose"),
];

fn text(item: &Value, key: &str) -> Option<String> { opt(item, key).filter(|s| !s.is_empty()).map(str::to_owned) }

fn action(id: &str, title: &str) -> Value { json!({ "id": id, "title": title }) }

/// What typed words are looked for in, in small letters.
fn findable(row: &mut Value, more: &[&str]) {
    let words = ["title", "by", "place", "line"].iter().filter_map(|key| opt(row, key)).chain(more.iter().copied()).collect::<Vec<_>>().join("\n").to_lowercase();
    row["find"] = json!(words);
}

fn by_title(rows: &mut [Value]) { rows.sort_by_key(|row| (row["needs"] != true && row["action"]["id"] != "update", str_at(row, "title").to_lowercase())); }

/// An integration this setup has. Someone's needed where a sign-in ended or was never made; the
/// other computers that are only away or still answering need nobody.
fn had_integration(item: &Value) -> Value {
    let title = str_at(item, "title");
    let mut row = json!({ "id": item["id"], "kind": "integration", "title": title });
    if let Some(logo) = text(item, "logo") { row["picture"] = json!(logo); }
    let command = item["transport"] == "local";
    row["icon"] = json!(if command { "terminal" } else { "globe" });
    let computer = text(item, "computerName");
    row["line"] = json!(match (command, computer, text(item, "address")) {
        (true, Some(computer), _) => format!("A command on {computer}"),
        (_, Some(computer), Some(address)) => format!("{}, on {computer}", plain_address(&address)),
        (_, _, Some(address)) => plain_address(&address),
        _ => str_at(item, "summary").to_owned(),
    });
    let status = &item["status"];
    let words = str_at(status, "words");
    let signed = &item["signedIn"];
    // (Where it's off is said first: it's what someone chose, whatever its sign-ins are.)
    let off = opt(&item["off"], "words");
    if let Some(off) = off { row["state"] = json!(off); }
    if signed.is_object() {
        let (count, of) = (signed["count"].as_u64().unwrap_or(0), signed["of"].as_u64().unwrap_or(0));
        let missing = signed["missing"].as_u64().unwrap_or(0);
        if signed["action"].is_object() {
            row["needs"] = json!(true);
            row["line"] = json!(match (count, status["tone"] == "warning") {
                (0, true) => "Needs you to sign in again".to_owned(),
                (0, false) => "Needs you to sign in".to_owned(),
                _ => words.to_owned(),
            });
            row["action"] = action("sign-in", "Sign In");
        } else if off.is_none() {
            row["state"] = json!(if of > 0 && count == of { "Connected".to_owned() }
                else if item["signIns"].as_array().into_iter().flatten().any(|s| s["state"] == "checking") { "Checking…".to_owned() }
                else if count > 0 { format!("On {count} of {of} computers") }
                else if missing > 0 { words.to_owned() }
                else { "Can’t tell right now".to_owned() });
        }
        return row;
    }
    match str_at(status, "tone") {
        _ if off.is_some() => {}
        "warning" | "failed" => { row["needs"] = json!(true); row["line"] = json!(match words { "Needs sign-in" => "Needs you to sign in", other => other }); }
        "good" if !command => row["state"] = json!("Connected"),
        _ if !words.is_empty() => row["state"] = json!(words),
        _ => {}
    }
    row
}

/// One integration's row by itself, as the list has it.
pub(super) fn integration(card: &Value) -> Value {
    let mut row = had_integration(card);
    findable(&mut row, &[str_at(card, "id"), str_at(card, "summary")]);
    row
}

fn plain_address(address: &str) -> String { address.trim_start_matches("https://").trim_start_matches("http://").to_owned() }

/// Whose a skill is, as far as it's known.
fn whose(item: &Value) -> Option<String> {
    match opt(item, "origin") {
        Some("catalog") => Some("Kuvo".to_owned()),
        Some("found") if item["location"] == "Built in" => Some("Kuvo".to_owned()),
        Some("created") => Some("You".to_owned()),
        _ => opt(&item["source"], "repository").and_then(|r| r.split_once('/')).map(|(owner, _)| owner.to_owned()),
    }
}

pub(super) fn skill(item: &Value) -> Value {
    let id = str_at(item, "id");
    let kuvos = opt(item, "origin") == Some("catalog") || item["location"] == "Built in";
    let mut row = json!({
        "id": id, "kind": "skill", "title": if kuvos { str_at(item, "title").to_owned() } else { plain_title(str_at(item, "title")) },
        "line": first_sentence(str_at(item, "summary")),
    });
    if let Some(by) = whose(item) { row["by"] = json!(by); }
    // Where it is, when that isn't everywhere: said in the row instead of whose it is.
    if let Some(place) = text(item, "detail") { row["place"] = json!(place); }
    let owner = opt(&item["source"], "repository").and_then(|r| r.split_once('/')).map(|(owner, _)| owner);
    if let Some(owner) = owner { row["picture"] = json!(look::picture_route(owner)); }
    row["icon"] = json!(match opt(item, "origin") {
        _ if kuvos => MARKS.iter().find(|(name, _)| *name == id).map_or("sparkle", |(_, mark)| mark),
        Some("created") => "pencil",
        _ => "folder",
    });
    row
}

fn had_skill(item: &Value) -> Value {
    let mut row = skill(item);
    if item["actions"].as_array().into_iter().flatten().any(|a| a["id"] == "update") { row["action"] = action("update", "Update"); }
    if let Some(on) = item["enabled"].as_bool() { row["on"] = json!(on); }
    if let Some(why) = text(item, "switchWhy") { row["onWhy"] = json!(why); }
    row
}

fn section(id: &str, title: &str, line: &str, mut rows: Vec<Value>, items: &HashMap<String, Value>) -> Value {
    for row in &mut rows {
        let (name, summary) = items.get(str_at(row, "id")).map_or((String::new(), String::new()), |i| (str_at(i, "id").to_owned(), str_at(i, "summary").to_owned()));
        findable(row, &[&name, &summary]);
    }
    by_title(&mut rows);
    json!({ "id": id, "title": title, "line": line, "rows": rows })
}

/// `apps` and `skills`: the areas' items before anything filters them. `waits`: what's still
/// looked for, over the skills that are there.
pub(super) fn page(apps: &[Value], skills: &[Value], list: &list_state::ListState, waits: Vec<Value>) -> Value {
    let known = list.confirmed();
    let items: HashMap<String, Value> = apps.iter().chain(skills).map(|i| (str_at(i, "id").to_owned(), i.clone())).collect();
    let had = |item: &&Value| item["installed"] == true;
    let offered = |item: &Value, mut row: Value| {
        // (Not in a list that isn't confirmed: it may be added elsewhere, so it isn't offered yet.)
        if known && let Some(add) = item["actions"].as_array().into_iter().flatten().find(|a| a["id"] == "add") {
            row["action"] = action("add", if add["title"] == "Install" { "Add" } else { str_at(add, "title") });
        }
        row
    };
    let new_app = |item: &Value| {
        let mut row = json!({ "id": item["id"], "kind": "integration", "title": item["title"], "line": item["summary"], "icon": "globe" });
        if let Some(logo) = text(item, "logo") { row["picture"] = json!(logo); }
        offered(item, row)
    };
    let new_skill = |item: &Value| {
        let mut row = skill(item);
        if let Some(row) = row.as_object_mut() { row.remove("by"); }
        offered(item, row)
    };
    let mut page = json!({
        "line": "For every agent, on all your computers.",
        "yours": [
            section("integrations", "Integrations", "What your agents can reach", apps.iter().filter(had).map(had_integration).collect(), &items),
            section("skills", "Skills", "What your agents know how to do", skills.iter().filter(had).map(had_skill).collect(), &items),
        ],
        "browse": [
            section("integrations", "Integrations", "What your agents can reach", apps.iter().filter(|i| !had(i)).map(new_app).collect(), &items),
            section("kuvo-skills", "Skills by Kuvo", "Short and general, for every agent", skills.iter().filter(|i| !had(i)).map(new_skill).collect(), &items),
        ],
    });
    if let Some(rows) = page["yours"][1]["rows"].as_array_mut() { rows.splice(0..0, waits); }
    if let Some(browse) = page["browse"].as_array_mut() { browse.push(collections::section()); }
    if let Some(late) = list.late() { page["late"] = json!(late); }
    page
}
