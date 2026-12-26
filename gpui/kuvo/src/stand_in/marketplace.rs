//! The Marketplace as a stand-in box answers it (`kuvo/marketplace`, PROTOCOL.md "Marketplace"):
//! the real catalog the box ships, with each app's own logo, and what's been added to this made-up
//! setup: apps connected, a custom server, skills from the catalog, GitHub and this computer's own
//! folder, and the bots made from agents. Nothing real is reached: a GitHub link previews a made-up
//! skill, and a sign-in finishes when a test says so.

use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use serde_json::{Value, json};

use super::bots::Bots;

mod about;
mod fleet;
pub(crate) mod import;
pub mod looks;
pub use fleet::{Layout, Script};

/// The catalog the box ships (`catalog/index.json`), logos and all.
const CATALOG: &str = include_str!("../../../../catalog/index.json");

/// What the setup has added, for a sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Sample {
    /// Nothing added yet: the catalog alone.
    #[default]
    Fresh,
    /// A setup in use: apps connected, a custom server, skills of every kind, a second computer.
    InUse,
}

pub struct Market {
    pub(super) catalog: Value,
    /// Apps added, by id: their card fields, and whether connected on this computer.
    apps: Vec<(Value, bool)>,
    /// Skills installed or yours: `{id, title, summary, category, origin, files, version?, source?}`.
    skills: Vec<Value>,
    /// Skills the engine finds in other folders.
    found: Vec<Value>,
    disabled: HashSet<String>,
    deleted: Vec<Value>,
    places: Vec<String>,
    previews: HashMap<String, Value>,
    /// Sign-ins started (attempt → app), and those finished.
    attempts: HashMap<String, String>,
    finished: HashSet<String>,
    /// Bots made from each agent.
    made: HashMap<String, usize>,
    /// A second computer in the setup.
    pub other: Option<(String, String)>,
    /// Local integrations, each on its computer: `{computer, server, transport, connection, words, tone}`.
    locals: Vec<Value>,
    /// The filtered line in words of its own (as a box in another language would say it).
    pub filtered_words: Option<String>,
    /// Add Integration advertised in words of its own: the button, the sheet, its field, its button.
    pub add_words: Option<[String; 4]>,
    /// Add Integration refuses a pasted key under both usual headers, until a header name is given.
    pub key_refused: bool,
    /// Add Integration saves the integration but cannot turn it on for this computer.
    pub enable_fails: bool,
    /// A computer doesn't answer as something is turned off or on there.
    pub turn_fails: bool,
    /// How often something was turned off or on here, and those following it.
    pub turns: u64,
    pub turn_followers: HashMap<u64, std::sync::mpsc::Sender<String>>,
    /// Whether its list is confirmed with the main computer (`listState`: `confirmed`, `checking`,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// `unanswered`), as the box says it; none as an older box, which doesn't say.
    pub list_state: Option<&'static str>,
    /// Each computer's sign-in (a box with `marketplace.remote-sign-in`), once made.
    fleet: Option<fleet::Fleet>,
    /// Installed skills with a newer version known, by id: what its details carry as `available`.
    pub updates: HashMap<String, Value>,
    /// Import from other agents: whether the scan fails, or finds nothing.
    pub import_fails: bool,
    pub import_empty: bool,
    /// The source skill whose copy fails partway through an import.
    pub import_fail_on: Option<String>,
    next: usize,
    /// A box from before one field took any text (`marketplace.look`).
    pub(super) older: bool,
    /// The skill whose adding fails, as one GitHub doesn't answer for does.
    pub(super) look_fails_on: Option<String>,
    /// Links GitHub makes this computer wait for, as Yours lists them.
    pub waits: Vec<Value>,
}

impl Default for Market {
    fn default() -> Self {
        let catalog: Value = serde_json::from_str(CATALOG).expect("the catalog reads");
        Market {
            catalog,
            apps: Vec::new(),
            skills: Vec::new(),
            found: Vec::new(),
            disabled: HashSet::new(),
            deleted: Vec::new(),
            places: Vec::new(),
            previews: HashMap::new(),
            attempts: HashMap::new(),
            finished: HashSet::new(),
            made: HashMap::new(),
            other: None,
            locals: Vec::new(),
            filtered_words: None,
            add_words: None,
            key_refused: false,
            enable_fails: false,
            turn_fails: false,
            turns: 0,
            turn_followers: HashMap::new(),
            list_state: None,
            fleet: None,
            updates: HashMap::new(),
            import_fails: false,
            import_empty: false,
            import_fail_on: None,
            older: false,
            look_fails_on: None,
            waits: Vec::new(),
            next: 1,
        }
    }
}

/// An `https://` address's origin, as the box shows a link of your own.
fn origin(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?;
    (!host.is_empty()).then(|| format!("https://{host}"))
}

fn file(path: &str, text: &str) -> Value {
    json!({ "path": path, "data": base64::engine::general_purpose::STANDARD.encode(text), "sha256": format!("{:064x}", text.len()) })
}

fn use_it_when() -> Value {
    json!({ "id": "description", "title": "Use it when", "kind": "lines", "placeholder": "Writing release notes from the commits since the last tag", "line": "The agent reads this to decide when the skill is needed, and loads the instructions only then." })
}

fn instructions() -> Value {
    json!({ "id": "instructions", "title": "Instructions", "kind": "lines", "mono": true, "line": "Markdown. Mention any other files in the skill so the agent knows to use them." })
}

fn create_form() -> Value {
    json!({ "title": "New Skill", "submit": "Create Skill", "fields": [{ "id": "name", "title": "Name", "placeholder": "release-notes" }, use_it_when(), instructions()] })
}

fn preview_form() -> Value {
    json!({ "title": "Add a Skill", "submit": "Preview", "fields": [{ "id": "from", "title": "GitHub link or folder", "placeholder": "https://github.com/owner/repository/tree/main/skill" }] })
}

fn edit_form(title: &str, description: &str, body: &str) -> Value {
    let mut when = use_it_when();
    when["value"] = json!(description);
    let mut what = instructions();
    what["value"] = json!(body);
    json!({ "title": format!("Edit {title}"), "submit": "Save", "fields": [when, what] })
}

/// A skill row's line about where it is, as the box says it: one not shared, on this computer
/// alone; a shared one this computer keeps its own version of.
fn place_line(skill: &Value, here: &str) -> Option<String> {
    if skill["onlyHere"] == true {
        Some(format!("Only on {here}"))
    } else if skill["ownHere"] == true {
        Some(format!("{here} uses its own version"))
    } else {
        None
    }
}

fn skill_md(name: &str, description: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n")
}

const PR_CHECKLIST: &str = "# PR checklist\n\nWalk the diff once for each of these, and say what you found:\n\n1. Edge cases: empty input, one item, very many.\n2. Errors: what fails, and what the user sees then.\n3. Tests: what changed that no test covers.\n4. Regressions: what used to work that this could break.\n\nUse `examples/review-template.md` for the write-up.";

impl Market {
    pub fn sample(&mut self, sample: Sample) {
        *self = Market::default();
        if sample == Sample::Fresh {
            return;
        }
        for (id, connected) in [("github", false), ("notion", true), ("cloudflare-docs", true), ("linear", false), ("sentry", true)] {
            if let Some(app) = self.catalog_app(id) {
                self.apps.push((app, connected));
            }
        }
        self.apps.push((json!({ "id": "internal-deploy", "title": "internal-deploy", "category": "Yours", "summary": "Staging builds and release checks.", "origin": "custom", "auth": "oauth", "url": "https://deploy.example.com/mcp" }), true));
        if let Some(skill) = self.catalog_skill("bugfix") {
            self.skills.push(skill);
        }
        self.skills.push(json!({
            "id": "pr-checklist", "title": "PR checklist", "summary": "Walk a diff for edge cases, error handling, missing tests and regressions.",
            "category": "Your skills", "origin": "github", "source": { "repository": "acme/agent-skills", "path": "pr-checklist", "commit": "3f2c9a1d0b7e" },
            "files": [file("SKILL.md", &skill_md("pr-checklist", "Walk a diff for edge cases, error handling, missing tests and regressions.", PR_CHECKLIST)), file("examples/review-template.md", "## What I checked\n\n- Edge cases:\n- Errors:\n- Tests:\n- Regressions:\n")],
        }));
        self.skills.push(json!({
            "id": "release", "title": "Release", "summary": "Write release notes from the commits since the last tag.", "category": "Your skills", "origin": "local",
            "files": [file("SKILL.md", &skill_md("release", "Write release notes from the commits since the last tag.", "List the commits since the last tag, group them by what users notice, and write one plain line for each."))],
        }));
        // An older one of this computer's that the other has differently (`onlyHere`), and a
        // shared one this computer keeps its own version of (`ownHere`): the box's lines for them.
        self.skills.push(json!({
            "id": "frontend-design", "title": "Frontend design", "summary": "Distinctive, production-grade front ends that don't look templated.", "category": "Your skills", "origin": "local", "onlyHere": true,
            "location": "~/.kuvo-code/config/opencode/skills/frontend-design",
            "files": [file("SKILL.md", &skill_md("frontend-design", "Distinctive, production-grade front ends that don't look templated.", "Pick a clear aesthetic direction before writing any code, and carry it through type, colour and motion."))],
        }));
        self.skills.push(json!({
            "id": "write-changelog", "title": "Write changelog", "summary": "One plain line for each change people will notice.", "category": "Your skills", "origin": "local", "ownHere": true,
            "files": [file("SKILL.md", &skill_md("write-changelog", "One plain line for each change people will notice.", "Say what people see, in their words, under Unreleased."))],
        }));
        self.found.push(json!({ "id": "pdf", "title": "PDF", "summary": "Read, fill and merge PDF files.", "category": "Your skills", "origin": "found", "location": "~/.claude/skills/pdf" }));
        self.disabled.insert("pdf".into());
        self.deleted.push(json!({ "id": "meeting-notes-1794600000", "title": "Meeting notes", "summary": "Turn a meeting transcript into decisions and next steps." }));
        self.other = Some(("mini-key".into(), "Studio Mini".into()));
        self.locals.push(json!({ "computer": "here-key", "server": "filesystem", "transport": "local", "connection": "running", "words": "Running", "tone": "good" }));
        self.locals.push(json!({ "computer": "mini-key", "server": "postgres", "transport": "local", "connection": "running", "words": "Running", "tone": "good" }));
    }

    /// Skill `id` knows a newer version: a modified SKILL.md and a new supporting file, with the
    /// changes, SKILL.md's diff, and for a GitHub skill the staged preview to install it.
    pub(super) fn skill_update(&mut self, id: &str) {
        let Some(skill) = self.skills.iter().find(|skill| skill["id"] == json!(id)).cloned() else { return };
        let old_files = skill["files"].as_array().cloned().unwrap_or_default();
        let mut new_files = Vec::new();
        let (mut old_md, mut new_md) = (String::new(), String::new());
        for f in &old_files {
            let path = f["path"].as_str().unwrap_or_default().to_owned();
            if path == "SKILL.md" {
                let text = f["data"].as_str().and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok()).and_then(|bytes| String::from_utf8(bytes).ok()).unwrap_or_default();
                old_md = text.clone();
                new_md = format!("{text}\nAn extra step for the new version.\n");
                new_files.push(file("SKILL.md", &new_md));
            } else {
                new_files.push(f.clone());
            }
        }
        let added_path = "examples/new-step.md";
        let added_text = "A new supporting file.\n";
        new_files.push(file(added_path, added_text));
        let old_lines: Vec<&str> = old_md.lines().collect();
        let new_lines: Vec<&str> = new_md.lines().collect();
        let mut patch = format!("--- a/SKILL.md\n+++ b/SKILL.md\n@@ -1,{} +1,{} @@\n", old_lines.len(), new_lines.len());
        for line in &old_lines { patch.push(' '); patch.push_str(line); patch.push('\n'); }
        patch.push_str("+An extra step for the new version.\n");
        let changes = json!([
            { "path": "SKILL.md", "status": "modified", "patch": patch, "additions": 1, "deletions": 0 },
            { "path": added_path, "status": "added", "patch": format!("--- a/{added_path}\n+++ b/{added_path}\n@@ -0,0 +1,1 @@\n+A new supporting file.\n"), "additions": 1, "deletions": 0 },
        ]);
        let mut available = json!({
            "version": "2.0.0",
            "revision": format!("rev-update-{id}"),
            "files": new_files.clone(),
            "changes": changes,
        });
        if let Some(source) = skill.get("source").cloned() {
            let preview = format!("preview-update-{id}");
            let mut new_source = source.clone();
            if let Some(obj) = new_source.as_object_mut() {
                obj.insert("commit".into(), json!("9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b"));
            }
            self.previews.insert(preview.clone(), json!({
                "skill": {
                    "id": id, "name": skill["title"], "description": skill["summary"],
                    "origin": "github", "source": new_source,
                },
                "files": new_files,
            }));
            available["preview"] = json!(preview);
        }
        self.updates.insert(id.to_owned(), available);
    }

    fn computer_name(&self, key: &str, here: &str) -> Option<String> {
        if key == "here-key" {
            return Some(here.to_owned());
        }
        self.other.as_ref().filter(|(each, _)| each == key).map(|(_, name)| name.clone())
    }

    /// A local integration's row, as the box lists every computer's.
    fn local_card(&self, local: &Value, here: &str) -> Value {
        let (computer, server) = (local["computer"].as_str().unwrap_or_default(), local["server"].as_str().unwrap_or_default());
        let off = local["connection"] == json!("off");
        let mut card = json!({
            "id": format!("local:{computer}:{server}"), "title": server, "category": "", "summary": "",
            "kind": "local", "transport": local["transport"], "origin": "custom", "installed": true, "added": true,
            "connection": local["connection"], "status": { "words": local["words"], "tone": local["tone"] },
            "actions": [{ "id": "remove", "title": "Remove", "style": "destructive", "confirm": {
                "title": format!("Remove {server}?"), "body": format!("Agents on {} can’t reach it any more.", self.computer_name(computer, here).unwrap_or_default()), "button": "Remove" } }],
            "server": server, "computer": computer, "computerName": self.computer_name(computer, here).unwrap_or_default(),
            "checklistActions": [if off { json!({ "id": "turn-on", "title": "Turn On" }) } else { json!({ "id": "turn-off", "title": "Turn Off" }) }],
        });
        if off {
            card["off"] = json!({ "words": "Off", "everywhere": true });
        }
        card
    }

    /// One field, as the box reads it: a link (`://`) is for every computer; anything else is a
    /// command on the computer chosen (this one, unless said).
    fn custom(&mut self, body: &Value, here: &str) -> (u16, Value) {
        let input = body["input"].as_str().unwrap_or_default().trim().to_owned();
        let check = body["check"] == json!(true);
        let title = body["title"].as_str().map(str::trim).filter(|title| !title.is_empty()).map(str::to_owned);
        if input.is_empty() {
            return (400, json!({ "message": "Enter a link or a command." }));
        }
        if input.split_whitespace().next().is_some_and(|first| first.contains("://")) {
            let host = input.strip_prefix("https://").map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default().to_owned()).filter(|host| host.contains('.') && !input.contains(' '));
            let Some(host) = host else {
                return (400, json!({ "message": "Enter a valid HTTPS address." }));
            };
            // (A server that names itself, with its own icon, as a box that kept each computer's sign-in reads it.)
            let discovered = (self.fleet.is_some() && host == "mcp.cloudflare.com").then_some("Cloudflare");
            let title = title.or_else(|| discovered.map(str::to_owned)).unwrap_or_else(|| host.clone());
            let id: String = title.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join("-");
            if body["headers"].as_object().is_some_and(|headers| headers.iter().any(|(name, value)| name.eq_ignore_ascii_case("authorization") && !value.as_str().unwrap_or_default().contains("{env:"))) {
                return (400, json!({ "message": "Enter the key in API key." }));
            }
            let catalog = self.catalog_app(&id).is_some();
            let taken = catalog || self.apps.iter().any(|(app, _)| app["id"] == json!(id));
            if check {
                let mut answer = json!({ "kind": "web", "ready": true, "title": title, "name": title, "id": id, "url": input, "host": host });
                answer["keySupported"] = json!(true);
                if matches!(host.as_str(), "stats.example.com" | "shared.example.com") {
                    answer["suggestedKey"] = json!({"name":"Stats","id":"v_stats","changed":12,"shared":host == "shared.example.com"});
                }
                answer["nameTaken"] = json!(taken);
                return (200, answer);
            }
            if host == "stats.example.com" && body["apiKey"].is_null() {
                return (409,json!({"needsKey":true,"host":host}));
            }
            if self.key_refused && !body["apiKey"].is_null() {
                let header = body["apiKey"]["header"].as_str().unwrap_or_default().trim();
                if header.is_empty() {
                    return (422, json!({
                        "message": "The key was refused as Authorization: Bearer and as X-API-Key. Check the key, or enter the name your service’s setup gives.",
                        "reason": "headerNeeded",
                    }));
                }
            }
            if taken {
                return (409, json!({ "message": "An app already uses that name." }));
            }
            // (A server that takes an API key from the Vault, or one that asks for a sign-in, here
            // one whose address says so.)
            let vault = body["apiKey"].is_object();
            let oauth = !vault && (host.contains("signin") || discovered.is_some());
            let mut app = json!({ "id": id, "title": title, "category": "", "summary": "Custom MCP server.", "origin": "custom", "auth": if vault { "vault" } else if oauth { "oauth" } else { "open" }, "url": input });
            if discovered.is_some() {
                app["logoRoute"] = json!("kuvo/marketplace/apps/cloudflare-docs/logo");
            }
            self.apps.push((app, vault));
            let mut answer = json!({ "id": id, "kind": "web", "problems": [] });
            if self.enable_fails && vault {
                answer["savedKey"] = json!({"id": format!("v_{id}"), "name": title, "changed": 1, "shared": false});
                answer["enableError"] = json!("The integration was added, but couldn’t be turned on here. Try again.");
            }
            // (Asked to sign in everywhere: the checklist and Sign In on All do it, not this answer.)
            let leads = body["signInAll"] != json!(true);
            if leads && host.contains("broken") {
                answer["signInError"] = json!("The service didn’t provide a sign-in page.");
            } else if leads && oauth {
                let attempt = format!("attempt-{}", self.next);
                self.next += 1;
                self.attempts.insert(attempt.clone(), id.clone());
                answer["signIn"] = json!({ "attempt": attempt, "opens": format!("https://auth.example.com/{id}/authorize?state={attempt}"), "title": format!("Sign in to {title}"), "callbackLabel": "Paste the address the sign-in page ends on", "submit": "Finish Sign-in" });
            }
            return (200, answer);
        }
        let computer = body["computer"].as_str().unwrap_or("here-key").to_owned();
        let Some(computer_name) = self.computer_name(&computer, here) else {
            return (400, json!({ "message": "Choose a computer in your setup." }));
        };
        let words: Vec<&str> = input.split_whitespace().collect();
        let program = words[0].rsplit('/').next().unwrap_or(words[0]);
        let suggested = if matches!(program, "npx" | "bunx" | "uvx") {
            let package = words.iter().skip(1).find(|word| !word.starts_with('-')).copied().unwrap_or(program);
            package.rsplit('/').next().unwrap_or(package).split('@').next().unwrap_or(program).to_owned()
        } else {
            program.to_owned()
        };
        let suggested = suggested.strip_prefix("server-").unwrap_or(&suggested).to_owned();
        let title = title.unwrap_or(suggested);
        let server: String = title.replace(' ', "-").chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).collect();
        if server.is_empty() {
            return (400, json!({ "message": "Choose another name." }));
        }
        let taken = self.locals.iter().any(|local| local["computer"] == json!(computer) && local["server"] == json!(server));
        if taken && !check {
            return (409, json!({ "message": "That computer already has an integration with that name." }));
        }
        let mut answer = json!({ "kind": "local", "server": server, "computer": computer, "computerName": computer_name, "id": format!("local:{computer}:{server}") });
        if check {
            answer["ready"] = json!(true);
            answer["title"] = json!(title);
            answer["nameTaken"] = json!(taken);
            return (200, answer);
        }
        self.locals.push(json!({ "computer": computer, "server": server, "transport": "local", "connection": "added", "words": "Added", "tone": "quiet" }));
        (200, answer)
    }

    fn list(&self, kind: &str) -> Vec<Value> {
        self.catalog[kind].as_array().cloned().unwrap_or_default()
    }

    fn offered_apps(&self) -> Vec<Value> {
        self.list("apps").into_iter().filter(|app| app["auth"] != json!("broker")).collect()
    }

    /// Names an entry as the catalog has it now, as the box's digest does.
    pub(super) fn digest(entry: &Value) -> String {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        entry.to_string().hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    /// An integration's entry in the catalog changes.
    pub(super) fn app_changes(&mut self, id: &str, field: &str, value: Value) {
        for app in self.catalog["apps"].as_array_mut().into_iter().flatten().filter(|app| app["id"] == json!(id)) {
            app[field] = value.clone();
        }
    }

    fn catalog_app(&self, id: &str) -> Option<Value> {
        self.offered_apps().into_iter().find(|app| app["id"] == json!(id)).map(|app| {
            json!({ "id": app["id"], "title": app["title"], "category": app["category"], "summary": app["summary"], "origin": "catalog", "auth": app["auth"], "url": app["url"] })
        })
    }

    fn catalog_skill(&self, id: &str) -> Option<Value> {
        self.list("skills").into_iter().find(|skill| skill["id"] == json!(id)).map(|mut skill| {
            skill["origin"] = json!("catalog");
            skill
        })
    }

    pub(super) fn agents(&self) -> Vec<Value> {
        let offered: Vec<String> = self.offered_apps().iter().filter_map(|app| app["id"].as_str().map(str::to_owned)).collect();
        self.list("agents").into_iter().filter(|agent| agent["apps"].as_array().is_none_or(|apps| apps.iter().all(|id| id.as_str().is_some_and(|id| offered.iter().any(|each| each == id))))).collect()
    }

    fn connected(&self, id: &str) -> bool {
        self.apps.iter().any(|(app, connected)| app["id"] == json!(id) && (*connected || app["auth"] == json!("open")))
    }

    fn app_card(&self, app: &Value, installed: bool, connected: bool, details: bool) -> Value {
        let open = app["auth"] == json!("open");
        let vault = app["auth"] == json!("vault");
        let off = installed && self.off_here(app["id"].as_str().unwrap_or_default());
        let ready = installed && (connected || open || vault) && !off;
        let mut card = json!({
            "id": app["id"], "title": app["title"], "category": app["category"], "summary": app["summary"], "origin": app["origin"],
            "installed": installed, "connection": if !installed { Value::Null } else if off { json!("off") } else if ready { json!("ready") } else { json!("sign-in") },
        });
        card["kind"] = json!("web");
        card["added"] = json!(installed);
        if app["origin"] == json!("custom") {
            card["category"] = json!("");
            // (Only its origin: a path or a query may hold a key.)
            if let Some(address) = app["url"].as_str().and_then(origin) {
                card["address"] = json!(address);
            }
        }
        if app["origin"] == json!("catalog") {
            card["logo"] = json!(format!("kuvo/marketplace/apps/{}/logo", app["id"].as_str().unwrap_or_default()));
        } else if let Some(route) = app["logoRoute"].as_str() {
            card["logo"] = json!(route);
        }
        if off {
            card["status"] = json!({ "words": "Off", "tone": "quiet" });
        } else if ready {
            card["status"] = json!({ "words": if open { "Added" } else { "Connected" }, "tone": "good" });
        }
        card["actions"] = if installed {
            let mut actions = Vec::new();
            if !open && !vault && !off {
                actions.push(json!({ "id": "connect", "title": if ready { "Reconnect" } else { "Sign In" } }));
                if ready {
                    actions.push(json!({ "id": "disconnect", "title": "Disconnect on This Computer" }));
                }
            }
            let removed = if vault {
                "Agents can’t reach it any more, on any computer."
            } else {
                "Agents can’t reach it any more, on any computer. The sign-in is deleted."
            };
            actions.push(json!({ "id": "remove", "title": "Remove from All Computers", "style": "destructive", "confirm": {
                "title": format!("Remove {}?", app["title"].as_str().unwrap_or_default()),
                "body": removed, "button": "Remove" } }));
            json!(actions)
        } else {
            card["digest"] = json!(Self::digest(app));
            json!([{ "id": "add", "title": if open { "Add" } else { "Connect" } }])
        };
        if details {
            card["url"] = app["url"].clone();
            card["auth"] = app["auth"].clone();
            if app["auth"] == json!("token") {
                let mut form = json!({ "title": format!("Connect {}", app["title"].as_str().unwrap_or_default()), "submit": "Connect", "fields": [{ "id": "token", "title": "Personal access token", "kind": "password" }] });
                if app["id"] == json!("github") {
                    form["help"] = json!("https://github.com/settings/personal-access-tokens/new");
                }
                card["form"] = form;
            }
        }
        if installed {
            self.checklist_card(app, &mut card);
            if card["signIns"].as_array().is_some_and(|rows| rows.iter().any(|row| matches!(row["state"].as_str(), Some("checking" | "waiting-for-integration" | "waiting-for-key")))) {
                card["readAgainIn"] = json!(1000);
            }
        }
        card
    }

    fn computers(&self, name: &str) -> Value {
        if let Some(computers) = self.fleet_computers() {
            return json!(computers);
        }
        let mut list = vec![json!({ "key": "here-key", "name": name, "here": true, "available": true, "integrations": true })];
        if let Some((key, name)) = &self.other {
            list.push(json!({ "key": key, "name": name, "here": false, "available": true, "integrations": true }));
        }
        json!(list)
    }

    fn here_skills(&self, name: &str) -> Value {
        json!({
            "computer": name, "switchTitle": format!("Use on {name}"),
            "deleted": { "title": "Recently Deleted", "note": "Deleted skills are kept for 30 days, then removed for good.", "items": self.deleted, "action": { "id": "restore", "title": "Restore" } },
            "places": {
                "title": "Other Places", "note": "A folder, or the address of a skill catalog with an index.json, where agents also find skills.",
                "items": self.places.iter().enumerate().map(|(ix, place)| json!({ "id": ix.to_string(), "title": place })).collect::<Vec<_>>(),
                "add": { "id": "add", "title": "Add Place", "form": { "title": "Add a Place", "submit": "Add", "fields": [{ "id": "place", "title": "A folder, or the address of a skill catalog" }] } },
                "remove": { "id": "remove", "title": "Remove" },
            },
        })
    }

    fn browse(&self, query: &dyn Fn(&str) -> Option<String>, name: &str) -> Value {
        let mut apps: Vec<Value> = self.apps.iter().map(|(app, connected)| self.app_card(app, true, *connected, false)).collect();
        for app in self.offered_apps() {
            let id = app["id"].as_str().unwrap_or_default();
            if !self.apps.iter().any(|(each, _)| each["id"] == app["id"]) {
                apps.push(self.app_card(&self.catalog_app(id).unwrap_or_default(), false, false, false));
            }
        }
        apps.extend(self.locals.iter().map(|local| self.local_card(local, name)));
        let agents: Vec<Value> = self
            .agents()
            .into_iter()
            .map(|mut agent| {
                let id = agent["id"].as_str().unwrap_or_default().to_owned();
                if let Some(card) = agent.as_object_mut() {
                    for field in ["instructions", "wantsProject", "personality"] {
                        card.remove(field);
                    }
                }
                let count = self.made.get(&id).copied().unwrap_or(0);
                let mut detail: Vec<String> = agent["apps"].as_array().into_iter().flatten().filter_map(|id| self.offered_apps().into_iter().find(|app| &app["id"] == id).and_then(|app| app["title"].as_str().map(str::to_owned))).collect();
                let skills = agent["skills"].as_array().map_or(0, Vec::len);
                detail.push(format!("{skills} skill{}", if skills == 1 { "" } else { "s" }));
                if count > 0 {
                    detail.push(format!("{count} bot{} added", if count == 1 { "" } else { "s" }));
                }
                agent["botCount"] = json!(count);
                agent["detail"] = json!(detail.join(" · "));
                agent["actions"] = json!([{ "id": "add", "title": "Add" }]);
                agent
            })
            .collect();
        let installed: HashSet<String> = self.skills.iter().filter_map(|skill| skill["id"].as_str().map(str::to_owned)).collect();
        let mut skills: Vec<Value> = self
            .list("skills")
            .into_iter()
            .map(|mut skill| {
                let id = skill["id"].as_str().unwrap_or_default().to_owned();
                skill.as_object_mut().map(|skill| skill.remove("files"));
                skill["origin"] = json!("catalog");
                skill["installed"] = json!(installed.contains(&id));
                if installed.contains(&id) {
                    skill["enabled"] = json!(!self.disabled.contains(&id));
                    if self.updates.contains_key(&id) {
                        skill["actions"] = json!([{ "id": "update", "title": "Update" }]);
                    }
                } else {
                    skill["actions"] = json!([{ "id": "add", "title": "Install" }]);
                }
                skill
            })
            .collect();
        for skill in self.skills.iter().filter(|skill| skill["origin"] != json!("catalog")).chain(&self.found) {
            let mut shown = skill.clone();
            shown.as_object_mut().map(|skill| skill.remove("files"));
            if let Some(detail) = place_line(skill, name) {
                shown["detail"] = json!(detail);
            }
            shown.as_object_mut().map(|skill| (skill.remove("onlyHere"), skill.remove("ownHere")));
            shown["installed"] = json!(true);
            shown["enabled"] = json!(!self.disabled.contains(skill["id"].as_str().unwrap_or_default()));
            if self.updates.contains_key(skill["id"].as_str().unwrap_or_default()) {
                shown["actions"] = json!([{ "id": "update", "title": "Update" }]);
            }
            skills.push(shown);
        }
        let area = |id: &str, title: &str, line: &str, items: Vec<Value>, actions: Value| -> Value {
            let added = id == "apps" && query("added").as_deref() == Some("true");
            // Not Signed In (#5571): only what's still to sign in on some computer.
            let missing = id == "apps" && query("missing").as_deref() == Some("true");
            let mut categories: Vec<(String, usize)> = Vec::new();
            for item in &items {
                let category = item["category"].as_str().unwrap_or_default().to_owned();
                if id == "apps" && category.is_empty() {
                    continue;
                }
                let counted = usize::from((!added || item["added"] == json!(true)) && (!missing || Self::missing(item)));
                match categories.iter_mut().find(|(each, _)| *each == category) {
                    Some((_, count)) => *count += counted,
                    None => categories.push((category, counted)),
                }
            }
            // In the order shown, as the box puts them: your own skills first, your own apps last.
            let mine = match id { "skills" => Some("Your skills"), "apps" => Some("Yours"), _ => None };
            if let Some(mine) = mine
                && let Some(at) = categories.iter().position(|(title, _)| title == mine)
            {
                let yours = categories.remove(at);
                if id == "skills" { categories.insert(0, yours) } else { categories.push(yours) }
            }
            let words = query("q").unwrap_or_default().trim().to_lowercase();
            let category = query("category");
            let shown: Vec<Value> = items
                .iter()
                .filter(|item| !added || item["added"] == json!(true))
                .filter(|item| !missing || Self::missing(item))
                .filter(|item| category.as_deref().is_none_or(|category| item["category"] == json!(category)))
                .filter(|item| words.is_empty() || format!("{}\n{}", item["title"].as_str().unwrap_or_default(), item["summary"].as_str().unwrap_or_default()).to_lowercase().contains(&words))
                .cloned()
                .collect();
            let shown_count = shown.len();
            let mut area = json!({
                "id": id, "title": title, "line": line, "count": items.len(),
                "categories": categories.into_iter().map(|(title, count)| json!({ "title": title, "count": count })).collect::<Vec<_>>(),
                "items": shown, "actions": actions,
                "empty": if id == "agents" && items.is_empty() { "No ready-made bots yet." }
                    else if words.is_empty() { "There’s nothing here yet." }
                    else if id == "agents" { "No bots match your search." }
                    else { "No items match your search." },
            });
            if category.is_some() || added || missing {
                let count = shown_count;
                let noun = match id { "apps" => "integration", "agents" => "bot", _ => "skill" };
                let mut words = format!("{count} {}{noun}{}", if added { "added " } else { "" }, if count == 1 { "" } else { "s" });
                if missing {
                    words.push_str(" not signed in everywhere");
                }
                if let Some(category) = &category {
                    words.push_str(&format!(" in {category}"));
                }
                area["filteredLine"] = json!(self.filtered_words.clone().unwrap_or(words));
                area["filteredCount"] = json!(count);
            }
            if id == "apps" {
                let mut filters = vec![json!({ "id": "added", "title": "Added", "count": items.iter().filter(|item| item["added"] == json!(true)).count() })];
                let not_signed_in = items.iter().filter(|item| Self::missing(item)).count();
                if not_signed_in > 0 || missing {
                    filters.push(json!({ "id": "not-signed-in", "title": "Not Signed In", "count": not_signed_in }));
                }
                area["filters"] = json!(filters);
            } else if id != "agents" {
                area["filters"] = json!([{ "id": "kuvo", "title": "Kuvo" }, { "id": "yours", "title": "Yours" }]);
            }
            area
        };
        let custom = {
            let [button, sheet, field, submit] = self.add_words.clone().unwrap_or_else(|| ["Add Integration", "Add Integration", "Link or command", "Add"].map(str::to_owned));
            json!([{ "id": "custom", "title": button, "form": { "title": sheet, "submit": submit, "fields": [
                { "id": "input", "title": field, "placeholder": "https://example.com/mcp" },
            ] } }])
        };
        let mut skills_area = area("skills", "Skills", "Instructions that teach an agent a task.", skills, json!([{ "id": "preview", "title": "Add from Link or Folder", "form": preview_form() }, { "id": "create", "title": "New Skill", "form": create_form() }]));
        skills_area["here"] = self.here_skills(name);
        let mut page = json!({
            "title": "Marketplace", "computers": self.computers(name), "searchPlaceholder": "Search, or paste a GitHub link",
            "areas": [
                area("apps", "Integrations", if self.fleet_on() { "Tools your agents can use across your computers." } else { "Connect services once for all your computers." }, apps, custom),
                area("agents", "Bots", "Ready-made bots, with their instructions, skills and the apps they need.", agents, json!([])),
                skills_area,
            ],
        });
        if let Some(state) = self.list_state {
            page["listState"] = json!(state);
            self.unconfirmed(&mut page);
        }
        if !self.older {
            page["page"] = self.drawn_page(&page);
        }
        page
    }

    /// The main computer's name, as the box says it in a list's state.
    fn main_name(&self) -> String {
        self.other.as_ref().map_or_else(|| "Studio Mini".to_owned(), |(_, name)| name.clone())
    }

    /// A list not confirmed with the main computer, as the box draws it: what's added shows,
    /// nothing else is offered to add nor counted, the lines say so, and the page is read again.
    fn unconfirmed(&self, page: &mut Value) {
        let (main, state) = (self.main_name(), self.list_state.unwrap_or("confirmed"));
        // ("catalog": Kuvo's own list couldn't be checked, which says nothing of the main.)
        if matches!(state, "confirmed" | "catalog") {
            return;
        }
        page["readAgainIn"] = json!(if state == "checking" { 1000 } else { 5000 });
        for area in page["areas"].as_array_mut().into_iter().flatten() {
            let what = match area["id"].as_str() { Some("apps") => "integrations", Some("skills") => "skills", _ => continue };
            let line = if state == "checking" {
                format!("Checking with {main} for {what} added on your other computers…")
            } else {
                format!("{main} isn’t answering, so {what} added on your other computers may be missing here. You can add one once it answers.")
            };
            area["line"] = json!(line);
            area["empty"] = json!(line);
            for item in area["items"].as_array_mut().into_iter().flatten() {
                if item["installed"] != json!(true) {
                    item["actions"] = json!([]);
                }
            }
            for filter in area["filters"].as_array_mut().into_iter().flatten() {
                if filter["id"] == "added" {
                    filter.as_object_mut().map(|filter| filter.remove("count"));
                }
            }
            if let Some(area) = area.as_object_mut() {
                area.remove("filteredLine");
                area.remove("filteredCount");
            }
            for action in area["actions"].as_array_mut().into_iter().flatten() {
                action["enabled"] = json!(false);
            }
        }
    }

    /// An integration not in an unconfirmed list, on its own sheet, as the box says it.
    fn not_known(&self, card: &mut Value) {
        let (main, state) = (self.main_name(), self.list_state.unwrap_or("confirmed"));
        let words = match state {
            "checking" => format!("Checking with {main} whether it’s added…"),
            "unanswered" => format!("{main} isn’t answering, so this can’t be added yet. It may already be added on your other computers."),
            _ => return,
        };
        card["status"] = json!({ "words": words, "tone": "quiet" });
        for action in card["actions"].as_array_mut().into_iter().flatten() {
            action["enabled"] = json!(false);
        }
        card["readAgainIn"] = json!(if state == "checking" { 1000 } else { 5000 });
    }

    /// An integration's details, with what its page says (a newer box does).
    fn told(&self, card: &mut Value) {
        if !self.older {
            card["about"] = about::integration(card);
        }
    }

    fn skill_details(&self, id: &str, name: &str) -> Option<Value> {
        let mine = self.skills.iter().find(|skill| skill["id"] == json!(id)).cloned();
        let listed = self.catalog_skill(id);
        let info = mine.clone().or_else(|| listed.clone())?;
        let mut shown = info.clone();
        if let Some(detail) = place_line(&info, name) {
            shown["detail"] = json!(detail);
        }
        let other = self.other.as_ref().map_or("Studio Mini", |(_, other)| other.as_str());
        if info["onlyHere"] == true {
            shown["status"] = json!({ "words": format!("{other} has a different {id}. Each computer keeps its own."), "tone": "quiet" });
        } else if info["ownHere"] == true {
            shown["status"] = json!({ "words": format!("{name} keeps its own {id}. Agents there use that one."), "tone": "quiet" });
        }
        shown.as_object_mut().map(|skill| (skill.remove("onlyHere"), skill.remove("ownHere")));
        shown["installed"] = json!(mine.is_some());
        if mine.is_some() { shown["enabled"] = json!(!self.disabled.contains(id)); }
        if shown["revision"].is_null() { shown["revision"] = json!(format!("rev-{id}")); }
        if let Some(available) = self.updates.get(id) {
            shown["available"] = available.clone();
        } else if mine.is_none() && let Some(listed) = &listed {
            shown["available"] = json!({ "version": listed["version"], "revision": format!("rev-{id}") });
        }
        shown["actions"] = match &mine {
            None => json!([{ "id": "add", "title": "Install Skill" }]),
            Some(skill) => {
                let mut actions = vec![json!({ "id": "remove", "title": "Remove", "style": "destructive", "confirm": {
                    "title": format!("Remove {}?", skill["title"].as_str().unwrap_or(id)), "body": if skill["origin"] == json!("catalog") { "No agent uses it any more, on any computer. You can add it again from Browse." } else { "No agent uses it any more, on any computer. You can restore it for 30 days." }, "button": "Remove" } })];
                if skill.get("source").is_some_and(Value::is_object) {
                    actions.push(json!({ "id": "update-preview", "title": "Check for Update" }));
                } else if skill["origin"] != json!("catalog") {
                    let text = skill["files"][0]["data"].as_str().and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok()).and_then(|bytes| String::from_utf8(bytes).ok()).unwrap_or_default();
                    let body = text.splitn(3, "---").nth(2).unwrap_or_default().trim().to_owned();
                    actions.push(json!({ "id": "edit", "title": "Edit", "form": edit_form(skill["title"].as_str().unwrap_or(id), skill["summary"].as_str().unwrap_or_default(), &body) }));
                }
                json!(actions)
            }
        };
        if !self.older {
            shown["changes"] = json!(mine.is_some());
            shown["about"] = about::skill(&shown);
            about::update(&mut shown);
        }
        Some(shown)
    }

    /// A skill added here, as the card it's changed on starts out: its title, when it's used, its
    /// instructions, and whose it is, if someone else's.
    pub(super) fn skill_written(&self, id: &str) -> Option<(String, String, String, Option<String>)> {
        let skill = self.skills.iter().find(|each| each["id"] == json!(id))?;
        let text = skill["files"][0]["data"].as_str().and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok()).and_then(|bytes| String::from_utf8(bytes).ok())?;
        let said = |key: &str| skill[key].as_str().unwrap_or_default().to_owned();
        let from = skill["source"]["repository"].as_str().and_then(|repository| repository.split('/').next()).map(str::to_owned);
        Some((looks::title_of(&said("title")), said("summary"), text.splitn(3, "---").nth(2).unwrap_or_default().trim().to_owned(), from))
    }

    fn preview(&mut self, body: &Value) -> (u16, Value) {
        let from = body["from"].as_str().map(str::trim).unwrap_or_default();
        let folder = (from.starts_with('/') || from.starts_with('~')).then_some(from);
        let (name, source) = if let Some(folder) = folder {
            (folder.trim_end_matches('/').rsplit('/').next().unwrap_or("skill").to_owned(), None)
        } else if let Some(link) = body["link"].as_str().or(Some(from).filter(|from| !from.is_empty())) {
            let link = link.trim();
            let Some(rest) = link.strip_prefix("https://github.com/") else {
                return (400, json!({ "message": "Paste a GitHub link to a skill’s folder." }));
            };
            let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
            if parts.len() < 2 {
                return (400, json!({ "message": "Paste a GitHub link to a skill’s folder." }));
            }
            let name = parts.last().copied().unwrap_or("skill").to_owned();
            (name, Some(json!({ "repository": format!("{}/{}", parts[0], parts[1]), "path": parts.get(4..).map(|rest| rest.join("/")).unwrap_or_default(), "commit": "3f2c9a1d0b7e5c44" })))
        } else if let Some(folder) = body["folder"].as_str() {
            (folder.trim_end_matches('/').rsplit('/').next().unwrap_or("skill").to_owned(), None)
        } else {
            return (400, json!({ "message": "Paste a GitHub link to a skill’s folder." }));
        };
        let description = "Walk a diff for edge cases, error handling, missing tests and regressions.";
        let files = vec![
            file("SKILL.md", &skill_md(&name, description, PR_CHECKLIST)),
            file("examples/review-template.md", "## Review\n\n- Edge cases:\n- Errors:\n- Tests:\n- Regressions:\n"),
        ];
        let id = format!("{:064x}", self.next);
        self.next += 1;
        let mut skill = json!({ "id": name, "name": name, "description": description, "origin": if source.is_some() { "github" } else { "folder" }, "installed": false });
        if let Some(source) = &source {
            skill["source"] = source.clone();
        }
        self.previews.insert(id.clone(), json!({ "skill": skill, "files": files }));
        (200, json!({ "preview": id, "skill": skill, "installed": false, "files": files, "action": { "id": "install", "title": "Install Skill" } }))
    }

    fn import_scan(&self) -> Value {
        let agents: Vec<Value> = if self.import_empty {
            Vec::new()
        } else {
            import::SOURCES
                .iter()
                .map(|source| {
                    let skills: Vec<Value> = source
                        .skills
                        .iter()
                        .map(|skill| {
                            let exists = self.skills.iter().any(|each| each["id"] == skill.name);
                            let clash = skill.alternative.is_some() || exists;
                            let alternative = skill.alternative.map(str::to_owned).or_else(|| {
                                clash.then(|| format!("{}-{}", skill.name, source.service))
                            });
                            let mut value = json!({
                                "id": skill.name,
                                "name": skill.name,
                                "title": looks::title_of(skill.name),
                                "description": import::description(skill.name),
                                "synced": skill.synced,
                                "clash": clash,
                            });
                            if let Some(alternative) = alternative {
                                value["alternativeTitle"] = json!(looks::title_of(&alternative));
                                value["alternative"] = json!(alternative);
                            }
                            value
                        })
                        .collect();
                    let blocked: Vec<Value> = source.blocked.iter().map(|blocked| json!({ "name": blocked.name, "title": looks::title_of(blocked.name), "state": blocked.state })).collect();
                    json!({ "id": source.service, "title": source.title, "skills": skills, "blocked": blocked })
                })
                .collect()
        };
        json!({ "agents": agents })
    }

    fn import_apply(&mut self, body: &Value) -> (u16, Value) {
        let Some(picks) = body["picks"].as_array().filter(|picks| !picks.is_empty()) else {
            return (400, json!({ "message": "Choose at least one skill to import." }));
        };
        let mut copied = Vec::new();
        let mut skipped = Vec::new();
        let mut failed = Vec::new();
        let mut not_tried = Vec::new();
        let mut taken: HashSet<String> = self.skills.iter().filter_map(|skill| skill["id"].as_str().map(str::to_owned)).collect();
        for (index, pick) in picks.iter().enumerate() {
            let (agent, skill_id) = (pick["agent"].as_str().unwrap_or_default(), pick["skill"].as_str().unwrap_or_default());
            let choice = pick["choice"].as_str();
            let Some(source) = import::SOURCES.iter().find(|source| source.service == agent) else {
                return (404, json!({ "message": "That coding agent isn’t installed on this computer." }));
            };
            let Some(skill) = source.skills.iter().find(|skill| skill.name == skill_id) else {
                return (409, json!({ "message": "A chosen skill is no longer in that agent’s folder. Open Import again." }));
            };
            if choice == Some("skip") {
                skipped.push(json!({ "agent": source.service, "source": source.title, "name": skill.name }));
                continue;
            }
            let exists = self.skills.iter().any(|each| each["id"] == skill.name);
            let clash = skill.alternative.is_some() || exists;
            let target = match (clash, choice) {
                (true, Some("keepBoth")) => skill.alternative.map(str::to_owned).unwrap_or_else(|| format!("{}-{}", skill.name, source.service)),
                (true, _) => {
                    return (409, json!({ "message": format!("A skill named {} already exists in Kuvo. Choose Keep Both or Skip for it.", skill.name) }));
                }
                (false, Some("keepBoth")) => format!("{}-{}", skill.name, source.service),
                (false, _) => skill.name.to_owned(),
            };
            if !taken.insert(target.clone()) {
                return (409, json!({ "message": format!("A skill named {target} already exists in Kuvo.") }));
            }
            if self.import_fail_on.as_deref() == Some(skill.name) {
                failed.push(json!({ "agent": source.service, "source": source.title, "name": target, "title": looks::title_of(&target), "reason": "The skill couldn’t be copied." }));
                for later in &picks[index + 1..] {
                    let (agent, skill_id) = (later["agent"].as_str().unwrap_or_default(), later["skill"].as_str().unwrap_or_default());
                    let Some(source) = import::SOURCES.iter().find(|source| source.service == agent) else { continue };
                    let Some(skill) = source.skills.iter().find(|skill| skill.name == skill_id) else { continue };
                    let choice = later["choice"].as_str();
                    if choice == Some("skip") {
                        skipped.push(json!({ "agent": source.service, "source": source.title, "name": skill.name }));
                        continue;
                    }
                    let exists = self.skills.iter().any(|each| each["id"] == skill.name);
                    let clash = skill.alternative.is_some() || exists;
                    let name = match (clash, choice) {
                        (true, Some("keepBoth")) => skill.alternative.map(str::to_owned).unwrap_or_else(|| format!("{}-{}", skill.name, source.service)),
                        (false, Some("keepBoth")) => format!("{}-{}", skill.name, source.service),
                        _ => skill.name.to_owned(),
                    };
                    not_tried.push(json!({ "agent": source.service, "source": source.title, "name": name }));
                }
                break;
            }
            let text = skill_md(&target, &format!("Imported from {}.", source.title), "Instructions from the original.");
            self.skills.push(json!({
                "id": target, "title": looks::title_of(&target), "summary": format!("Imported from {}.", source.title),
                "category": "Your skills", "origin": "folder", "files": [file("SKILL.md", &text)]
            }));
            copied.push(json!({ "agent": source.service, "source": source.title, "name": target, "title": looks::title_of(&target), "from": skill.name }));
        }
        (200, json!({ "copied": copied, "skipped": skipped, "failed": failed, "notTried": not_tried, "problems": [] }))
    }

    /// Its answer to `method route` (a status, a type and the bytes), or none where it isn't the
    /// Marketplace's. `bots`: where Add makes a bot.
    pub fn answer(&mut self, method: &str, route: &str, query: &dyn Fn(&str) -> Option<String>, body: &Value, name: &str, bots: &mut Bots, now: f64) -> Option<(u16, &'static str, Vec<u8>)> {
        let rest = route.strip_prefix("kuvo/marketplace")?;
        let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
        let json_answer = |status: u16, value: Value| Some((status, "application/json", value.to_string().into_bytes()));
        let missing = || json_answer(404, json!({ "message": "There’s no Marketplace item here." }));
        match (method, parts.as_slice()) {
            ("GET", []) => json_answer(200, self.browse(query, name)),
            ("POST", ["look"]) if !self.older => {
                let answer = self.look(body, name);
                self.keep_wait(body, &answer);
                json_answer(200, answer)
            }
            ("POST", ["look", "stop"]) if !self.older => {
                self.waits.retain(|wait| wait["look"] != body["text"]);
                json_answer(200, json!({}))
            }
            ("POST", ["look", "add"]) if !self.older => {
                let done = self.look_add(body);
                json_answer(200, done)
            }
            ("GET", ["makers", owner]) => looks::maker(owner).map(|picture| (200, "image/png", picture)).or_else(missing),
            ("POST", ["refresh"]) => json_answer(200, json!({ "refreshed": true })),
            ("GET", ["apps", id, "logo"]) => {
                let logo = self.offered_apps().into_iter().find(|app| app["id"] == json!(id)).and_then(|app| app["logo"].as_str().map(str::to_owned))?;
                Some((200, "image/png", base64::engine::general_purpose::STANDARD.decode(logo).ok()?))
            }
            ("POST", ["apps", "custom"]) if body.get("input").is_some() => {
                let (status, value) = self.custom(body, name);
                json_answer(status, value)
            }
            ("GET", ["apps", id]) if id.starts_with("local:") => {
                match self.locals.iter().find(|local| format!("local:{}:{}", local["computer"].as_str().unwrap_or_default(), local["server"].as_str().unwrap_or_default()) == *id) {
                    Some(local) => {
                        let mut card = self.local_card(local, name);
                        self.told(&mut card);
                        json_answer(200, card)
                    }
                    None => missing(),
                }
            }
            ("DELETE", ["apps", id]) if id.starts_with("local:") => {
                let before = self.locals.len();
                self.locals.retain(|local| format!("local:{}:{}", local["computer"].as_str().unwrap_or_default(), local["server"].as_str().unwrap_or_default()) != *id);
                if self.locals.len() == before {
                    return missing();
                }
                json_answer(200, json!({ "kind": "local" }))
            }
            ("GET", ["apps", id]) => match self.apps.iter().find(|(app, _)| app["id"] == json!(id)) {
                Some((app, connected)) => {
                    let mut card = self.app_card(app, true, *connected, true);
                    if let Some(computer) = query("computer") {
                        fleet::focus_card(&mut card, &computer);
                    }
                    self.told(&mut card);
                    json_answer(200, card)
                }
                None => match self.catalog_app(id) {
                    Some(app) => {
                        let mut card = self.app_card(&app, false, false, true);
                        self.not_known(&mut card);
                        self.told(&mut card);
                        json_answer(200, card)
                    }
                    None => missing(),
                },
            },
            ("POST", ["apps", id, "add"]) => {
                let app = self.catalog_app(id)?;
                if body.get("digest").is_some_and(|shown| *shown != json!(Self::digest(&app))) {
                    return json_answer(409, json!({ "message": "This integration changed. Look at it again before adding it.", "app": self.app_card(&app, false, false, true) }));
                }
                if !self.apps.iter().any(|(each, _)| each["id"] == json!(id)) {
                    self.apps.push((app, false));
                }
                json_answer(200, json!({ "installed": true, "problems": [] }))
            }
            ("DELETE", ["apps", id]) => {
                self.apps.retain(|(app, _)| app["id"] != json!(id));
                json_answer(200, json!({ "installed": false, "problems": [] }))
            }
            ("POST", ["apps", id, action]) if self.fleet_on() && matches!(*action, "sign-in" | "sign-in-again" | "try-again" | "sign-out" | "sign-in-all" | "rename" | "remove" | "finish" | "cancel" | "save-token") => {
                let (status, value) = self.fleet_post(id, action, body);
                json_answer(status, value)
            }
            ("POST", ["apps", id, turn @ ("turn-off" | "turn-on")]) => {
                let (status, value) = self.turned(id, *turn == "turn-on", body, name);
                json_answer(status, value)
            }
            ("POST", ["reminders", "later"]) if self.fleet_on() => {
                // (Reminders are gone (#5571): an app from before may still dismiss one.)
                let (status, value) = (200, json!({ "dismissed": true }));
                json_answer(status, value)
            }
            ("POST", ["apps", id, action]) => {
                let Some(at) = self.apps.iter().position(|(app, _)| app["id"] == json!(id)) else {
                    return json_answer(409, json!({ "message": "Add the app first." }));
                };
                let auth = self.apps[at].0["auth"].as_str().unwrap_or("open").to_owned();
                match *action {
                    "connect" if auth == "token" => {
                        if body["token"].as_str().is_none_or(|token| token.len() < 4) {
                            return json_answer(400, json!({ "message": "Enter the personal access token issued by the service." }));
                        }
                        self.apps[at].1 = true;
                        json_answer(200, json!({ "connection": "ready", "problems": [] }))
                    }
                    "connect" if auth == "oauth" => {
                        let attempt = format!("attempt-{}", self.next);
                        self.next += 1;
                        self.attempts.insert(attempt.clone(), (*id).to_owned());
                        let title = self.apps[at].0["title"].as_str().unwrap_or_default().to_owned();
                        json_answer(202, json!({ "attempt": attempt, "opens": format!("https://auth.example.com/{id}/authorize?state={attempt}"), "title": format!("Sign in to {title}"), "callbackLabel": "Paste the address the sign-in page ends on", "submit": "Finish Sign-in" }))
                    }
                    "connect" => json_answer(200, json!({ "connection": "ready", "problems": [] })),
                    "finish" => {
                        let attempt = body["attempt"].as_str().unwrap_or_default().to_owned();
                        if self.attempts.remove(&attempt).is_none() {
                            return json_answer(404, json!({ "message": "That sign-in has ended. Start again." }));
                        }
                        self.finished.insert(attempt);
                        self.apps[at].1 = true;
                        json_answer(200, json!({ "connection": "ready", "problems": [] }))
                    }
                    "cancel" => {
                        self.attempts.remove(body["attempt"].as_str().unwrap_or_default());
                        json_answer(200, json!({ "state": "cancelled" }))
                    }
                    "disconnect" => {
                        self.apps[at].1 = false;
                        json_answer(200, json!({ "connection": "sign-in", "problems": [] }))
                    }
                    _ => missing(),
                }
            }
            ("GET", ["apps", _, "status"]) => {
                let attempt = query("attempt").unwrap_or_default();
                json_answer(200, json!({ "state": if self.finished.contains(&attempt) { "connected" } else { "waiting" } }))
            }
            ("GET", ["agents", id]) => {
                let agent = self.agents().into_iter().find(|agent| agent["id"] == json!(id))?;
                let mut shown = agent.clone();
                shown.as_object_mut().map(|agent| agent.remove("instructions"));
                let skills: Vec<String> = agent["skills"].as_array().into_iter().flatten().filter_map(|skill| skill.as_str().map(str::to_owned)).collect();
                shown["bots"] = json!([]);
                shown["actions"] = json!([{ "id": "add", "title": "Add Bot" }]);
                shown["computers"] = self.computers(name);
                shown["labels"] = json!({
                    "computer": "Runs on", "model": "Account and model", "routine": "Enable scheduled routines", "name": "Name", "apps": "Needed apps", "routines": "Routines",
                    "skills": if skills.is_empty() { Value::Null } else { json!(format!("Includes {} skill{}: {}", skills.len(), if skills.len() == 1 { "" } else { "s" }, skills.join(", "))) },
                    "off": "Routines stay off until you turn them on.",
                });
                json_answer(200, shown)
            }
            ("GET", ["agents", id, "options"]) => {
                let agent = self.agents().into_iter().find(|agent| agent["id"] == json!(id))?;
                let computer = query("computer").unwrap_or_default();
                let here = computer == "here-key";
                let other = self.other.as_ref().filter(|(key, _)| *key == computer).map(|(_, name)| name.clone());
                if !here && other.is_none() {
                    return json_answer(400, json!({ "message": "Choose a computer in your setup." }));
                }
                let missing: Vec<Value> = agent["apps"].as_array().into_iter().flatten().filter_map(|id| id.as_str()).filter(|id| !self.connected(id)).map(|id| {
                    let title = self.offered_apps().into_iter().find(|app| app["id"] == json!(id)).map(|app| app["title"].clone()).unwrap_or(json!(id));
                    match &other {
                        Some(name) => json!({ "id": id, "title": title, "connect": false, "words": format!("Connect it on {name} first") }),
                        None => json!({ "id": id, "title": title, "connect": true, "words": "Not connected" }),
                    }
                }).collect();
                let models: Vec<Value> = super::models().into_iter().map(|(mut model, efforts)| {
                    model["side"] = json!("engine");
                    model["efforts"] = json!(efforts);
                    model["aliases"] = json!([]);
                    model
                }).collect();
                let providers: Vec<Value> = super::PROVIDERS.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect();
                let routines: Vec<Value> = agent["routines"].as_array().into_iter().flatten().map(|routine| { let mut routine = routine.clone(); routine["enabled"] = json!(false); routine }).collect();
                let blocked = (!missing.is_empty()).then(|| format!("{} app{} still to connect", missing.len(), if missing.len() == 1 { "" } else { "s" }));
                json_answer(200, json!({ "models": models, "providers": providers, "known": { "engine": true, "agents": true }, "starting": { "providerID": "anthropic", "id": "claude-sonnet-5-5" }, "missing": missing, "routines": routines, "blocked": blocked }))
            }
            ("POST", ["agents", id, "add"]) => {
                let agent = self.agents().into_iter().find(|agent| agent["id"] == json!(id))?;
                if !body["model"].is_object() {
                    return json_answer(400, json!({ "message": "Choose a model and account, and send the original Add request ID." }));
                }
                if agent["apps"].as_array().into_iter().flatten().filter_map(|id| id.as_str()).any(|id| !self.connected(id)) {
                    return json_answer(409, json!({ "message": "Connect the required apps on This Mac before adding this bot." }));
                }
                let made_name = body["name"].as_str().filter(|name| !name.trim().is_empty()).unwrap_or(agent["title"].as_str().unwrap_or_default());
                let made = bots.answer("POST", "kuvo/bots", &|_| None, &json!({ "name": made_name, "model": body["model"], "request": body["request"] }), &[], self, now);
                let Some((201, made)) = made else { return made.map(|(status, value)| (status, "application/json", value.to_string().into_bytes())) };
                let paused = body["routines"].as_array().is_none_or(Vec::is_empty) && agent["routines"].as_array().is_some_and(|routines| !routines.is_empty());
                let bot_id = made["bot"]["id"].clone();
                if let Some(bot) = bots.bots.iter_mut().find(|bot| bot["id"] == bot_id) {
                    bot["job"] = agent["summary"].clone();
                    bot["paused"] = json!(paused);
                }
                *self.made.entry((*id).to_owned()).or_default() += 1;
                let mut made = made;
                made["bot"]["job"] = agent["summary"].clone();
                made["bot"]["paused"] = json!(paused);
                json_answer(201, made)
            }
            ("GET", ["skill-import"]) => {
                if self.import_fails {
                    json_answer(500, json!({ "message": "Kuvo couldn’t read the skills folders on this computer. Try again." }))
                } else {
                    json_answer(200, self.import_scan())
                }
            }
            ("POST", ["skill-import"]) => {
                let (status, value) = self.import_apply(body);
                json_answer(status, value)
            }
            ("POST", ["skills", "preview"]) => {
                let (status, value) = self.preview(body);
                json_answer(status, value)
            }
            ("POST", ["skills", id, "update-preview"]) => {
                let Some(skill) = self.skills.iter().find(|each| each["id"] == json!(id)) else { return missing() };
                if self.look_fails_on.as_deref() == Some(*id) {
                    return json_answer(502, json!({ "message": "GitHub didn’t answer. Try again." }));
                }
                let mut shown = json!({ "id": id, "name": skill["title"], "description": skill["summary"], "origin": skill["origin"], "source": skill["source"], "installed": true });
                shown["revision"] = json!(format!("rev-{id}"));
                let staged = self.updates.get(*id).and_then(|update| update["preview"].as_str().map(str::to_owned));
                json_answer(200, json!({ "preview": staged.clone().unwrap_or_else(|| format!("preview-same-{id}")), "skill": shown, "installed": true, "files": [], "action": { "id": "install", "title": "Update" }, "current": staged.is_none() }))
            }
            ("POST", ["skills", "install"]) => {
                let Some(preview) = body["preview"].as_str().and_then(|id| self.previews.remove(id)) else {
                    return json_answer(400, json!({ "message": "Preview the skill again first." }));
                };
                let skill = &preview["skill"];
                let id = skill["id"].clone();
                self.skills.retain(|each| each["id"] != id);
                let mut kept = json!({ "id": id, "title": skill["name"], "summary": skill["description"], "category": "Your skills", "origin": skill["origin"], "files": preview["files"] });
                if let Some(source) = skill.get("source") {
                    kept["source"] = source.clone();
                }
                self.skills.push(kept);
                if let Some(id) = id.as_str() { self.updates.remove(id); }
                json_answer(200, json!({ "id": id, "problems": [] }))
            }
            ("POST", ["skills", "create"]) => {
                let id = body["name"].as_str().unwrap_or_default().trim().to_lowercase().replace(' ', "-");
                let description = body["description"].as_str().unwrap_or_default().trim().to_owned();
                if id.is_empty() || description.is_empty() {
                    return json_answer(400, json!({ "message": "Fill in the name, description and instructions." }));
                }
                let text = skill_md(&id, &description, body["instructions"].as_str().unwrap_or_default());
                self.skills.push(json!({ "id": id, "title": id, "summary": description, "category": "Your skills", "origin": "created", "files": [file("SKILL.md", &text)] }));
                json_answer(200, json!({ "id": id, "problems": [] }))
            }
            ("POST", ["skills", "restore"]) => {
                let Some(at) = self.deleted.iter().position(|each| each["id"] == body["id"]) else {
                    return json_answer(400, json!({ "message": "That isn’t an entry in Recently Deleted." }));
                };
                let entry = self.deleted.remove(at);
                let (title, id) = (entry["title"].as_str().unwrap_or_default(), entry["id"].as_str().unwrap_or_default());
                let name = id.rsplit_once('-').map_or(id, |(name, _)| name).to_owned();
                let summary = entry["summary"].as_str().unwrap_or_default().to_owned();
                self.skills.push(json!({ "id": name, "title": title, "summary": summary, "category": "Your skills", "origin": "local", "files": [file("SKILL.md", &skill_md(&name, &summary, "Instructions."))] }));
                json_answer(200, json!({}))
            }
            ("POST", ["skills", "places"]) => match body["place"].as_str().map(str::trim).filter(|place| !place.is_empty()) {
                Some(place) => {
                    self.places.push(place.to_owned());
                    json_answer(200, json!({}))
                }
                None => json_answer(400, json!({ "message": "Give a folder or catalog address." })),
            },
            ("DELETE", ["skills", "places"]) => {
                let index = body["index"].as_u64().map(|index| index as usize).filter(|index| *index < self.places.len());
                match index {
                    Some(index) => {
                        self.places.remove(index);
                        json_answer(200, json!({}))
                    }
                    None => json_answer(400, json!({ "message": "Choose a place to remove." })),
                }
            }
            ("POST", ["skills", id, "enabled"]) => {
                let on = body["on"].as_bool()?;
                if on {
                    self.disabled.remove(*id);
                } else {
                    self.disabled.insert((*id).to_owned());
                }
                json_answer(200, json!({ "enabled": on }))
            }
            ("POST", ["skills", id, "add"]) => {
                if let Some(update) = self.updates.remove(*id) {
                    if let Some(skill) = self.skills.iter_mut().find(|each| each["id"] == json!(id)) {
                        skill["files"] = update["files"].clone();
                        skill["version"] = update["version"].clone();
                    }
                    return json_answer(200, json!({ "installed": true, "problems": [] }));
                }
                let skill = self.catalog_skill(id)?;
                if body["version"] != skill["version"] {
                    return json_answer(409, json!({ "message": "Review the current version before installing it." }));
                }
                if !self.skills.iter().any(|each| each["id"] == json!(id)) {
                    self.skills.push(skill);
                }
                json_answer(200, json!({ "installed": true, "problems": [] }))
            }
            ("GET", ["skills", id]) => match self.skill_details(id, name) {
                Some(details) => json_answer(200, details),
                None => missing(),
            },
            ("PATCH", ["skills", id]) => {
                let Some(skill) = self.skills.iter_mut().find(|each| each["id"] == json!(id)) else { return missing() };
                let revision = skill["revision"].as_str().map(str::to_owned).unwrap_or_else(|| format!("rev-{id}"));
                if body["was"] != revision {
                    return json_answer(409, json!({"message":"This skill changed."}));
                }
                let description = body["description"].as_str().unwrap_or_default().trim().to_owned();
                if description.is_empty() {
                    return json_answer(400, json!({ "message": "Give the skill a description and instructions." }));
                }
                let text = skill_md(id, &description, body["instructions"].as_str().unwrap_or_default());
                skill["revision"] = json!(format!("{revision}~"));
                skill["summary"] = json!(description);
                skill["files"] = json!([file("SKILL.md", &text)]);
                json_answer(200, json!({ "installed": true }))
            }
            ("DELETE", ["skills", id]) => {
                let Some(at) = self.skills.iter().position(|each| each["id"] == json!(id)) else { return missing() };
                let skill = self.skills.remove(at);
                if skill["origin"] != json!("catalog") {
                    self.deleted.push(json!({ "id": format!("{id}-{}", now as u64 / 1000), "title": looks::title_of(id), "summary": skill["summary"] }));
                }
                json_answer(200, json!({ "installed": false }))
            }
            _ => missing(),
        }
    }
}
