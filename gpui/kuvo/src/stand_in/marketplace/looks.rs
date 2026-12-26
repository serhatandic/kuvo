//! What a pasted text leads to in the stand-in, and the page's rows, as a box with
//! `marketplace.look` says them. Every maker, repository and site here is made up.

use super::*;

pub const SKILL: &str = "https://github.com/harbor-lane/quiet-ui";
pub const HAVE: &str = "https://github.com/acme/agent-skills/tree/main/pr-checklist";
pub const CLASH: &str = "https://github.com/harbor-lane/releases/tree/main/skills/release";
pub const LIST: &str = "https://github.com/northlight/skills";
pub const SITE: &str = "https://fernhill.example/articles/details-that-feel-right";
pub const NPX: &str = "npx skills add northlight/skills --skill accessible-forms";
pub const ZIP: &str = "https://github.com/copperfield/large-type";
pub const REFUSED: &str = "https://github.com/copperfield/everything";
pub const FOLDER: &str = "~/Downloads/team-skills";
pub const SERVICE: &str = "https://mcp.lanternhq.example/mcp";
pub const KNOWN: &str = "https://linear.app";
/// A service that asks for a key once it's added.
pub const KEYED: &str = "https://stats.example.com/mcp";
pub const COMMAND: &str = "npx -y @modelcontextprotocol/server-memory";
pub const NOTHING: &str = "https://fernhill.example/about";
pub const FAILED: &str = "https://github.com/harbor-lane/unreachable";
pub const LOOKING: &str = "https://github.com/harbor-lane/slow";
pub const WAIT: &str = "https://github.com/harbor-lane/waits";

/// What a shot's state has pasted.
pub fn typed(slug: &str) -> Option<&'static str> {
    Some(match slug.strip_prefix("market-look-")?.trim_end_matches("-narrow") {
        "skill" | "added" => SKILL,
        "have" => HAVE,
        "clash" => CLASH,
        "list" | "chosen" | "read" => LIST,
        "site" => SITE,
        "npx" => NPX,
        "zip" => ZIP,
        "refused" => REFUSED,
        "folder" => FOLDER,
        "service" => SERVICE,
        "known" => KNOWN,
        "command" => COMMAND,
        "nothing" => NOTHING,
        "failed" => FAILED,
        "looking" => LOOKING,
        "wait" => WAIT,
        _ => return None,
    })
}

/// Other people's collections, as Browse lists them.
const COLLECTIONS: &[(&str, &str, &str, &str)] = &[
    ("northlight", "skills", "Northlight", "Forms, charts, migrations and release notes."),
    ("harbor-lane", "details", "Harbor Lane", "Small things that make an interface feel made."),
    ("copperfield", "large-type", "Copperfield", "Typography for landing pages and covers."),
];

const NORTHLIGHT: &[(&str, &str, &str)] = &[
    ("accessible-forms", "Accessible forms", "Labels, errors and keyboard order for any form. Use it when building or reviewing one."),
    ("api-errors", "API errors", "Error answers a client can act on. Use it when designing or changing an API."),
    ("chart-choice", "Chart choice", "Picks the chart that answers the question, or says a table would. Use it before drawing one."),
    ("commit-stories", "Commit stories", "Splits a day’s work into commits that explain themselves. Use it before pushing."),
    ("dark-mode", "Dark mode", "A dark theme that isn’t an inverted light one. Use it when adding or fixing one."),
    ("empty-states", "Empty states", "First-time, nothing-found and failed states that lead somewhere. Use it for any list or page."),
    ("migration-plans", "Migration plans", "Database changes that can be rolled back at each step. Use it before writing a migration."),
    ("motion-basics", "Motion basics", "Short, interruptible motion that shows what changed. Use it when something appears, moves or goes."),
    ("naming", "Naming", "Names people understand the first time. Use it for commands, settings and features."),
    ("release", "Release", "Release notes from commits, by what people notice. Use it when a version is ready."),
    ("security-pass", "Security pass", "A first look for injection, secrets and missing checks. Use it on anything that takes input."),
    ("slow-queries", "Slow queries", "Finds why a query is slow and shows the plan before and after. Use it when a page waits on the database."),
];

const QUIET: &str = "---\nname: quiet-ui\ndescription: Interfaces that stay out of the way.\n---\n\n# Quiet UI\n\nStart from what the person came to do, and remove everything that doesn’t help with it.\n\n## Before you draw\n\n- Say the one question the screen answers.\n- List what matters only when something is wrong, and leave it out until then.\n- Use the project’s own components first.\n\n## While you build\n\nDraw the empty, loading and failed states along with the full one. Nothing may move when one becomes another.\n";

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

/// A maker's picture, as the box fetches it once and keeps it: none for the one who hasn't any.
pub(super) fn maker(owner: &str) -> Option<Vec<u8>> {
    let picture: &[u8] = match owner {
        "northlight" => include_bytes!("../fixtures/maker-northlight.png"),
        "harbor-lane" => include_bytes!("../fixtures/maker-harbor.png"),
        _ => return None,
    };
    Some(picture.to_vec())
}

fn offer(owner: &str, repository: &str, name: &str, title: &str, description: &str, (files, scripts): (usize, usize)) -> Value {
    let (inside, note) = about::inside(files, scripts);
    let mut offer = json!({
        "name": name, "title": title, "description": description, "line": description.split_inclusive(". ").next().unwrap_or_default().trim(),
        "from": format!("github.com/{owner}/{repository}"), "by": owner, "picture": format!("kuvo/marketplace/makers/{owner}"), "inside": inside,
        "add": { "repository": format!("{owner}/{repository}"), "path": name },
    });
    if let Some(note) = note { offer["insideNote"] = json!(note); }
    offer
}

fn quiet() -> Value {
    offer("harbor-lane", "quiet-ui", "quiet-ui", "Quiet UI", "Interfaces that stay out of the way: fewer things on screen, each one right, and every state drawn. Use it when designing or reviewing a page, a dialog or a form.", (14, 2))
}

impl Market {
    /// Before this feature: a box that lists by area and takes no pasted text.
    pub(in crate::stand_in) fn looks_advertised(&self) -> bool {
        !self.older
    }

    fn known(&self, id: &str) -> bool {
        self.skills.iter().any(|skill| skill["id"] == json!(id))
    }

    /// What an offer is in this setup: had already, or with a name that's taken.
    fn here(&self, mut offer: Value) -> Value {
        let name = text(&offer, "name");
        let Some(had) = self.skills.iter().find(|skill| skill["id"] == json!(name)) else { return offer };
        if had["source"]["repository"] == offer["add"]["repository"] {
            offer["installed"] = json!(name);
        } else {
            offer["as"] = json!(format!("{name}-2"));
            offer["clash"] = json!(format!("You have one with this name. This one is added as “{} 2”.", text(&offer, "title")));
        }
        offer
    }

    fn many(&self, body: Value, offers: Vec<Value>) -> Value {
        let mut card = body;
        card["kind"] = json!("skills");
        card["skills"] = offers.into_iter().map(|offer| self.here(offer)).collect();
        card
    }

    pub(super) fn look(&self, body: &Value, name: &str) -> Value {
        if let Some(add) = body.get("skill") {
            let wanted = add["path"].as_str().unwrap_or_default();
            let Some((id, title, words)) = NORTHLIGHT.iter().find(|(id, ..)| *id == wanted) else { return json!({ "kind": "nothing", "title": "No skill found there", "line": "It isn’t there any more." }) };
            let mut offer = offer("northlight", "skills", id, title, words, (3, 0));
            offer["text"] = json!(format!("---\nname: {id}\ndescription: {words}\n---\n\n# {title}\n\nRead what’s there before changing it, and say what you found first.\n\n1. Find where it’s used.\n2. Compare it with the project’s own patterns.\n3. Change the least that fixes it.\n"));
            return json!({ "kind": "skill", "skill": self.here(offer) });
        }
        let asked = text(body, "text");
        let asked = asked.trim();
        let first = body["first"] == json!(true);
        if asked == COMMAND {
            return json!({ "kind": "command", "title": "server-memory", "line": "An integration that runs as a command", "command": COMMAND, "note": "This downloads a package from npm and runs it with your permissions. Kuvo hasn’t checked it.", "nameTaken": false, "computers": self.computers(name) });
        }
        if asked == KNOWN && let Some(app) = self.catalog_app("linear") {
            let had = self.apps.iter().find(|(app, _)| app["id"] == "linear");
            let line = if had.is_some() { "This is a service, not a skill. You have it." } else { "This is a service, not a skill. Kuvo knows it." };
            return json!({ "kind": "service", "line": line, "app": self.app_card(&app, had.is_some(), had.is_some_and(|(_, connected)| *connected), true) });
        }
        let link = asked.starts_with("http") || asked.starts_with("npx ") || asked.starts_with('~') || asked.starts_with('/') || asked.starts_with("github.com/");
        if !link {
            return json!({ "kind": "search", "title": asked });
        }
        if first || asked == LOOKING {
            let (title, line, owner, icon) = match asked {
                SITE | NOTHING | SERVICE | KEYED => (asked.trim_start_matches("https://").split('/').next().unwrap_or_default().to_owned(), "Looking at the page and what it links to…".to_owned(), None, "globe"),
                FOLDER => ("team-skills".to_owned(), "Opening it…".to_owned(), None, "folder"),
                NPX => ("skills".to_owned(), "by northlight, looking for its skills…".to_owned(), Some("northlight"), "folder"),
                _ => {
                    let mut parts = asked.trim_start_matches("https://").trim_start_matches("github.com/").split('/');
                    let owner = parts.next().unwrap_or_default();
                    (parts.next().unwrap_or(owner).to_owned(), format!("by {owner}, looking for its skills…"), Some(owner), "folder")
                }
            };
            let mut looking = json!({ "kind": "looking", "title": title, "line": line, "icon": icon });
            if let Some(owner) = owner { looking["owner"] = json!(owner); }
            return looking;
        }
        match asked {
            SKILL => {
                let mut offer = quiet();
                offer["text"] = json!(QUIET);
                json!({ "kind": "skill", "skill": self.here(offer), "others": { "title": "3 more skills in this repository", "text": LIST } })
            }
            HAVE => json!({ "kind": "skill", "skill": self.here(offer("acme", "agent-skills", "pr-checklist", "PR checklist", "Walk a diff for edge cases, error handling, missing tests and regressions.", (2, 0))) }),
            CLASH => {
                let mut offer = offer("harbor-lane", "releases", "release", "Release", "Cut a release: version, changelog, tag and notes. Use it when a version is ready to go out.", (5, 1));
                offer["text"] = json!("# Release\n\nAsk which version it is, then write the changelog from the commits since the last tag.\n");
                json!({ "kind": "skill", "skill": self.here(offer) })
            }
            LIST => self.many(json!({ "title": format!("{} skills by northlight", NORTHLIGHT.len()), "line": "github.com/northlight/skills", "picture": "kuvo/marketplace/makers/northlight" }), NORTHLIGHT.iter().map(|(id, title, words)| offer("northlight", "skills", id, title, words, (3, 0))).collect()),
            NPX => {
                let (id, title, words) = NORTHLIGHT[0];
                let mut offer = offer("northlight", "skills", id, title, words, (3, 0));
                offer["text"] = json!("# Accessible forms\n\nEvery field has a label that stays, and every error says how to fix it.\n");
                json!({ "kind": "skill", "skill": self.here(offer), "others": { "title": "11 more skills in this repository", "text": LIST } })
            }
            SITE => {
                let mut offer = offer("harbor-lane", "details", "details-that-feel-right", "Details that feel right", "The small things that make an interface feel made: spacing, timing, focus and what happens after a press. Use it when something works but feels off.", (9, 0));
                offer["text"] = json!("# Details that feel right\n\nLook at one interaction at a time, slowed down.\n");
                json!({ "kind": "skill", "skill": self.here(offer), "trail": [{ "line": "The page says", "code": "npx skills add harbor-lane/details" }] })
            }
            ZIP => {
                let mut offer = offer("copperfield", "large-type", "large-type", "Large type", "Big, confident typography that still reads well at every width. Use it for a landing page or a cover.", (6, 0));
                offer["inside"] = json!("Instructions and 5 more files, 1.2 MB");
                offer["note"] = json!("The full folder is 117 MB, over Kuvo’s 20 MB. This adds the author’s smaller ZIP, 1.2 MB.");
                offer["text"] = json!("# Large type\n\nPick one size that’s larger than feels comfortable, and let everything else be quiet.\n");
                json!({ "kind": "skill", "skill": self.here(offer) })
            }
            REFUSED => {
                let mut offer = offer("copperfield", "everything", "everything", "Everything", "Every example, font and picture from three years of projects.", (2310, 0));
                offer["inside"] = json!("Instructions and 2,309 more files, 48 MB");
                offer["refused"] = json!("This skill is 48 MB. Kuvo takes up to 20 MB, and its author has no smaller ZIP.");
                json!({ "kind": "skill", "skill": offer })
            }
            FOLDER => self.many(json!({ "title": "2 skills in team-skills", "line": "From this computer. Kuvo keeps its own copy." }), [("handoff", "Handoff", "Writes what the next person needs to know. Use it at the end of a piece of work."), ("standup", "Standup", "Three plain lines from yesterday’s commits. Use it in the morning.")].into_iter().map(|(id, title, words)| json!({ "name": id, "title": title, "description": words, "line": words.split_inclusive(". ").next().unwrap_or_default().trim(), "from": FOLDER, "inside": "Only instructions", "add": { "local": FOLDER, "path": id } })).collect()),
            KEYED => json!({ "kind": "service", "line": "This is a service, not a skill. Kuvo doesn’t know it.", "custom": { "kind": "web", "ready": true, "title": "Stats", "name": "Stats", "id": "stats", "url": KEYED, "host": "stats.example.com", "keySupported": true, "nameTaken": false } }),
            SERVICE => json!({ "kind": "service", "line": "This is a service, not a skill. Kuvo doesn’t know it.", "custom": { "kind": "web", "ready": true, "title": "Lantern", "name": "Lantern", "id": "lantern", "url": SERVICE, "host": "mcp.lanternhq.example", "keySupported": true, "nameTaken": false } }),
            FAILED => json!({ "kind": "failed", "title": "Kuvo couldn’t look there", "line": "GitHub didn’t answer in 45 seconds." }),
            WAIT => json!({ "kind": "wait", "title": "waits", "owner": "harbor-lane", "line": "by harbor-lane", "until": 1_795_000_000_000_i64 }),
            _ => json!({ "kind": "nothing", "title": "No skill found there", "line": "That page doesn’t name a repository or a command to add a skill.", "hint": "Skills are usually on GitHub, or shown as a line that starts with npx skills add. Paste either one here.", "url": asked }),
        }
    }

    /// A link GitHub makes this computer wait for stays in Yours until it's looked at.
    pub(super) fn keep_wait(&mut self, body: &Value, answer: &Value) {
        if body["first"] == json!(true) || !body["text"].is_string() {
            return;
        }
        self.waits.retain(|wait| wait["look"] != body["text"]);
        if answer["kind"] == "wait" {
            let title = text(answer, "title");
            self.waits.push(json!({
                "id": format!("wait:{title}"), "kind": "wait", "title": title, "by": answer["owner"], "icon": "clock", "look": body["text"], "until": answer["until"],
                "picture": format!("kuvo/marketplace/makers/{}", text(answer, "owner")), "line": "GitHub is busy. Kuvo looks again at {time}.",
                "action": { "id": "stop", "title": "Stop" }, "find": title,
            }));
        }
    }

    pub(super) fn look_add(&mut self, body: &Value) -> Value {
        let (mut added, mut failed) = (Vec::new(), Vec::new());
        for one in body["skills"].as_array().into_iter().flatten() {
            let id = one["as"].as_str().or(one["name"].as_str()).unwrap_or_default().to_owned();
            let title = NORTHLIGHT.iter().find(|(name, ..)| *name == id).map_or_else(|| title_of(&id), |(_, title, _)| (*title).to_owned());
            if self.look_fails_on.as_deref() == Some(id.as_str()) {
                failed.push(json!({ "name": id, "title": title, "message": "GitHub didn’t answer. Try again." }));
                continue;
            }
            if !self.known(&id) {
                let words = NORTHLIGHT.iter().find(|(name, ..)| *name == id).map_or("Interfaces that stay out of the way.", |(_, _, words)| words);
                let mut kept = json!({ "id": id, "title": id, "summary": words, "category": "Your skills", "origin": "folder", "files": [file("SKILL.md", &skill_md(&id, words, "Read what’s there before changing it."))] });
                if one["add"]["repository"].is_string() {
                    kept["origin"] = json!("github");
                    kept["source"] = json!({ "repository": one["add"]["repository"], "path": one["add"]["path"], "commit": "3f2c9a1d0b7e" });
                }
                self.skills.push(kept);
            }
            added.push(json!({ "id": id, "title": title }));
        }
        json!({ "added": added, "failed": failed, "problems": [] })
    }

    /// An integration's row from its card.
    fn integration_row(&self, item: &Value) -> Value {
        let action = |item: &Value, id: &str| item["actions"].as_array().into_iter().flatten().find(|action| action["id"] == id && action["enabled"] != json!(false)).cloned();
        let mut row = json!({ "id": item["id"], "kind": "integration", "title": item["title"], "line": item["summary"], "icon": if item["transport"] == "local" { "terminal" } else { "globe" } });
        if item["logo"].is_string() { row["picture"] = item["logo"].clone(); }
        if item["installed"] != json!(true) {
            if let Some(mut add) = action(item, "add") {
                if add["title"] == "Install" { add["title"] = json!("Add"); }
                row["action"] = add;
            }
            return row;
        }
        let (address, computer) = (text(item, "address"), text(item, "computerName"));
        if item["transport"] == "local" { row["line"] = json!(format!("A command on {computer}")); } else if !address.is_empty() { row["line"] = json!(address.trim_start_matches("https://")); }
        // (Where it's off is said first.)
        if let Some(off) = item["off"]["words"].as_str() { row["state"] = json!(off); }
        let (tone, words, signed) = (text(&item["status"], "tone"), text(&item["status"], "words"), &item["signedIn"]);
        if signed["action"].is_object() || (!signed.is_object() && (tone == "warning" || item["connection"] == json!("sign-in"))) {
            row["needs"] = json!(true);
            row["line"] = json!(if signed["count"].as_u64().unwrap_or(0) > 0 { words } else { "Needs you to sign in".to_owned() });
            row["action"] = json!({ "id": "sign-in", "title": "Sign In" });
        } else if item["off"].is_null() && !words.is_empty() {
            row["state"] = json!(if tone == "good" && item["transport"] != "local" { "Connected".to_owned() } else { words });
        }
        row
    }

    /// One integration's row by itself, as the list has it.
    pub(super) fn row(&self, card: &Value) -> Value {
        let mut row = self.integration_row(card);
        find(&mut row, card);
        row
    }

    /// The page's rows from its areas, as the box says them.
    pub(super) fn drawn_page(&self, answer: &Value) -> Value {
        let items = |area: &str| answer["areas"].as_array().into_iter().flatten().find(|each| each["id"] == area).and_then(|each| each["items"].as_array().cloned()).unwrap_or_default();
        let action = |item: &Value, id: &str| item["actions"].as_array().into_iter().flatten().find(|action| action["id"] == id && action["enabled"] != json!(false)).cloned();
        let integration = |item: &Value| self.integration_row(item);
        let skill = |item: &Value| {
            let origin = text(item, "origin");
            let owner = item["source"]["repository"].as_str().and_then(|repository| repository.split('/').next()).map(str::to_owned);
            let kuvos = origin == "catalog";
            let mut row = json!({
                "id": item["id"], "kind": "skill", "title": if kuvos { text(item, "title") } else { title_of(&text(item, "title")) }, "line": text(item, "summary").split_inclusive(". ").next().unwrap_or_default().trim(),
                "icon": if kuvos { "sparkle" } else if origin == "created" || origin == "local" { "pencil" } else { "folder" },
            });
            if let Some(owner) = &owner { row["picture"] = json!(format!("kuvo/marketplace/makers/{owner}")); }
            if item["installed"] != json!(true) {
                if let Some(mut add) = action(item, "add") { add["title"] = json!("Add"); row["action"] = add; }
                return row;
            }
            let by = if kuvos { "Kuvo".to_owned() } else { owner.unwrap_or_else(|| "You".to_owned()) };
            row["by"] = json!(by);
            if let Some(place) = item["detail"].as_str() { row["place"] = json!(place); }
            row["on"] = item["enabled"].clone();
            if let Some(update) = action(item, "update") { row["action"] = update; }
            row
        };
        let section = |id: &str, title: &str, line: &str, items: &[Value], had: bool, row: &dyn Fn(&Value) -> Value| {
            let mut rows: Vec<Value> = items.iter().filter(|item| (item["installed"] == json!(true)) == had).map(|item| {
                let mut row = row(item);
                find(&mut row, item);
                row
            }).collect();
            rows.sort_by_key(|row| (row["needs"] != json!(true) && row["action"]["id"] != "update", text(row, "title").to_lowercase()));
            json!({ "id": id, "title": title, "line": line, "rows": rows })
        };
        let (apps, skills) = (items("apps"), items("skills"));
        let mut page = json!({
            "line": "For every agent, on all your computers.",
            "yours": [section("integrations", "Integrations", "What your agents can reach", &apps, true, &integration), section("skills", "Skills", "What your agents know how to do", &skills, true, &skill)],
            "browse": [section("integrations", "Integrations", "What your agents can reach", &apps, false, &integration), section("kuvo-skills", "Skills by Kuvo", "Short and general, for every agent", &skills, false, &skill)],
        });
        if let Some(rows) = page["yours"][1]["rows"].as_array_mut() {
            rows.splice(0..0, self.waits.clone());
        }
        let others: Vec<Value> = COLLECTIONS.iter().map(|(owner, name, title, line)| json!({
            "id": format!("collection:{owner}/{name}"), "kind": "collection", "title": title, "by": format!("{owner}/{name}"), "line": line, "icon": "folder",
            "picture": format!("kuvo/marketplace/makers/{owner}"), "look": format!("https://github.com/{owner}/{name}"), "find": format!("{title}\n{owner}/{name}\n{line}").to_lowercase(),
        })).collect();
        if let Some(browse) = page["browse"].as_array_mut() {
            browse.push(json!({ "id": "collections", "title": "Skills by others", "line": "Published on GitHub. Kuvo hasn’t checked them.", "rows": others }));
        }
        match self.list_state {
            Some("checking") => page["late"] = json!(format!("Checking with {}…", self.main_name())),
            Some("unanswered") => page["late"] = json!(format!("{} isn’t answering. Something added elsewhere may be missing here.", self.main_name())),
            Some("catalog") => page["catalogLate"] = json!("The catalog couldn’t be refreshed. Showing the last available copy."),
            _ => {}
        }
        page
    }
}

/// What typed words are looked for in.
fn find(row: &mut Value, item: &Value) {
    row["find"] = json!(format!("{}\n{}\n{}\n{}\n{}", text(row, "title"), text(row, "by"), text(row, "line"), text(item, "id"), text(item, "summary")).to_lowercase());
}

/// A folder's name as a title.
pub(super) fn title_of(name: &str) -> String {
    let words = name.replace('-', " ").replace("pr ", "PR ");
    let mut letters = words.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}
