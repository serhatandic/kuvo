//! The stand-in box's Work Queue, in a box's own shapes (PROTOCOL.md, "The Work Queue"): the view
//! across your computers with its statuses, priorities, labels, who an item may be for and its
//! counts, the same view narrowed by `q`, one item whole, adding one, changing one (what it says,
//! where it stands, its priority, labels, assignee and due day), deleting it and bringing it back,
//! and its labels (made, changed, removed). As a box does, it orders, counts, searches, says what
//! may be done to each item (`can`) and refuses itself: the app draws what it says.

use serde_json::{Value, json};
use std::collections::HashMap;

use super::{DAY, HOUR, MINUTE};
use crate::time;

/// How a saved list that's gone stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// The only computer: it can start empty.
    Alone,
    /// The same, and starting it fails.
    Fails,
    /// Another computer may have the list.
    Elsewhere,
    /// The only computer, on a Kuvo from before one could start empty.
    Older,
}

/// The stand-in's Work Queue.
#[derive(Default)]
pub struct Queue {
    labels: Vec<Value>,
    mention_replies: std::collections::HashMap<String, Value>,
    /// Its items whole, each with its `body`, `notes`, `files` and `links`.
    items: Vec<Value>,
    removed: Vec<Value>,
    next_number: u64,
    next_label: u64,
    /// Its view can't be read now (503).
    pub down: bool,
    /// Its saved items aren't open yet, as its box has just started (503, in the box's words).
    pub starting: bool,
    /// Its view fails outright (500): a real failure, not a computer still starting.
    pub broken: bool,
    /// The saved list is gone (`Missing`), and whether an empty one can be started here.
    pub missing: Option<Missing>,
    /// Whether sessions work from the Work Queue (`useWorkQueue`, on unless turned off).
    pub use_work_queue: bool,
    /// What it says a new item starts as (a status and a priority), where a test says otherwise
    /// than Todo and Normal.
    pub starts: Option<(String, String)>,
    /// It lists a status this app has never heard of (a newer box's), with an item in it.
    pub newer_status: bool,
    /// It lists a closed status this app has never heard of (Shelved), and a label colour (teal):
    /// a newer box's, with an item in it.
    pub newer_closed: bool,
    /// The moment it was last asked at: what "today" is, for what's overdue.
    at: f64,
    /// The day it says it is, where a test says otherwise than that moment's (a box's day is its
    /// own: another zone's, or a clock that's off).
    pub today_said: Option<String>,
    /// What it says a status counts, where a test says otherwise than its items do (a box counts
    /// across what a view may not list whole).
    pub counted: Vec<(String, usize)>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// It's a box from before it placed each sub-item under its parent (`under`) and counted each
    /// lane as it's drawn: it names a sub-item's parent alone.
    pub older: bool,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// It predates the separate count of open items without a label.
    pub before_no_label: bool,
    /// It words its lists and keeps its count (#5622): what a list says when it lists
    /// nothing, and the count until the Work Queue's opened (`POST kuvo/work-queue/seen`).
    pub says: (String, usize),
}

const DEVBOX: (&str, &str, &str) = ("key_devbox", "devbox", "machine");
const STUDIO: (&str, &str, &str) = ("key_studio", "studio-mini", "mac");
/// A Mac on a Kuvo from before a client's changes went between boxes.
const OLD: (&str, &str, &str) = ("key_old", "old-mini", "mac");
/// A machine Macs of different setups share: it hands nothing on to another computer.
const SHARED: (&str, &str, &str) = ("key_shared", "shared-box", "machine");

/// The colours a label may be: the looks' names.
const COLORS: [&str; 10] = ["coral", "orange", "amber", "lime", "mint", "sky", "indigo", "violet", "pink", "graphite"];

fn there(computer: (&str, &str, &str)) -> Value {
    json!({ "key": computer.0, "name": computer.1, "kind": computer.2 })
}

/// The statuses, the same on every box, in the order a client shows them; with `newer`, one a
/// newer box would list, which this app has no mark for; with `shelved`, a closed one a newer box
/// would list.
fn statuses(newer: bool, shelved: bool) -> Value {
    let mut statuses = vec![
        json!({ "id": "needs-you", "name": "Needs you", "closed": false }),
        json!({ "id": "in-review", "name": "In review", "closed": false }),
        json!({ "id": "in-progress", "name": "In progress", "closed": false }),
        json!({ "id": "waiting", "name": "Waiting", "closed": false }),
        json!({ "id": "todo", "name": "Todo", "closed": false }),
        json!({ "id": "backlog", "name": "Backlog", "closed": false }),
        json!({ "id": "done", "name": "Done", "closed": true }),
        json!({ "id": "canceled", "name": "Canceled", "closed": true }),
    ];
    if newer {
        statuses.insert(4, json!({ "id": "blocked", "name": "Blocked", "closed": false }));
    }
    if shelved {
        statuses.push(json!({ "id": "shelved", "name": "Shelved", "closed": true }));
    }
    json!(statuses)
}

/// The conversation a bot of this box keeps its queue in.
fn bot_session(assignee: &Value) -> Option<&'static str> {
    match (assignee["kind"].as_str(), assignee["id"].as_str()) {
        (Some("bot"), Some("bot_mira")) => Some("ses_mira"),
        (Some("bot"), Some("bot_scout")) => Some("ses_scout"),
        _ => None,
    }
}

fn priorities() -> Value {
    json!([{ "id": "urgent", "name": "Urgent" }, { "id": "high", "name": "High" }, { "id": "normal", "name": "Normal" }, { "id": "low", "name": "Low" }])
}

/// Who an item may be for: the box's bots first, each with its look, then the coding agents.
fn assignees() -> Value {
    json!([
        { "kind": "bot", "id": "bot_mira", "name": "Mira", "look": { "color": "sky", "shape": "round", "face": "calm" } },
        { "kind": "bot", "id": "bot_scout", "name": "Scout", "look": { "color": "amber", "shape": "gem", "face": "calm" } },
        { "kind": "agent", "id": "claude-code", "name": "Claude Code" },
        { "kind": "agent", "id": "codex-cli", "name": "Codex" },
        { "kind": "agent", "id": "cursor", "name": "Grok Build" },
    ])
}

/// One of a list by its id or its name, any case: its id.
fn named(list: &Value, said: &str) -> Option<String> {
    list.as_array()?.iter().find(|each| each["id"] == json!(said) || each["name"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(said.trim()))).and_then(|each| each["id"].as_str().map(str::to_owned))
}

fn closed(status: &str) -> bool {
    matches!(status, "done" | "canceled" | "shelved")
}

fn refuse(message: impl Into<String>) -> (u16, Value) {
    (400, json!({ "message": message.into() }))
}

/// A view's filters, as a box takes them from its route.
#[derive(Default)]
struct Filters {
    computers: Option<Vec<String>>,
    sources: Option<Vec<String>>,
    owners: Option<Vec<String>>,
    labels: Option<Vec<String>>,
    statuses: Option<Vec<String>>,
    rows: Option<usize>,
    further: HashMap<String, usize>,
}

impl Filters {
    /// Whether an item is one of those it leaves: any one of each kind asked for.
    fn keeps(&self, item: &Value) -> bool {
        let among = |list: &Option<Vec<String>>, value: &str| list.as_ref().is_none_or(|list| list.iter().any(|each| each == value));
        let labels: Vec<&str> = item["labels"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        among(&self.computers, item["computer"]["key"].as_str().unwrap_or(""))
            && among(&self.sources, item["source"]["kind"].as_str().unwrap_or("none"))
            && self.owners.as_ref().is_none_or(|list| list.iter().any(|each| item["owner"] == each.as_str() || OWNER_FILTERS.iter().any(|filter| filter.1 == each && is_whose(item, filter))))
            && self.labels.as_ref().is_none_or(|list| if labels.is_empty() { list.iter().any(|each| each == "none") } else { labels.iter().any(|label| list.iter().any(|each| each == label)) })
    }

    fn said(&self) -> Option<Value> {
        let mut said = serde_json::Map::new();
        for (name, list) in [("computers", &self.computers), ("sources", &self.sources), ("owners", &self.owners), ("labels", &self.labels), ("statuses", &self.statuses)] {
            if let Some(list) = list {
                said.insert(name.into(), json!(list));
            }
        }
        (!said.is_empty()).then_some(Value::Object(said))
    }
}

impl Queue {
    /// A box with no items yet, and no labels: none is built in.
    pub fn none() -> Queue {
        Queue { next_number: 1, next_label: 1, use_work_queue: true, ..Queue::default() }
    }

    /// The sample queue, as it'd be at `now`.
    pub fn sample(now: f64) -> Queue {
        let mut queue = Queue { next_number: 263, next_label: 1, use_work_queue: true, ..Queue::default() };
        queue.labels = vec![
            json!({ "id": "lbl_bug", "name": "Bug", "color": "coral" }),
            json!({ "id": "lbl_design", "name": "Design", "color": "violet" }),
            json!({ "id": "lbl_docs", "name": "Docs", "color": "sky" }),
            json!({ "id": "lbl_api", "name": "API", "color": "mint" }),
            json!({ "id": "lbl_launch", "name": "Launch", "color": "amber" }),
        ];
        let user = json!({ "user": true });
        let mira = json!({ "session": "ses_mira", "name": "Mira" });
        let mut number = 230;
        let mut add = |queue: &mut Queue, owner: &str, title: &str, status: &str, age: f64, change: &dyn Fn(&mut Value)| {
            number += 1;
            let mut item = json!({
                "id": format!("wqi_{number}"), "number": number, "owner": owner, "title": title, "status": status, "order": number, "priority": "normal", "labels": [],
                "sessions": [], "created": { "at": now - age - 2.0 * DAY, "by": user }, "updated": { "at": now - age, "by": mira },
                "body": "", "notes": [], "events": [], "files": [], "links": [], "handed": [],
            });
            change(&mut item);
            if closed(status) && item.get("doneAt").is_none() {
                item["doneAt"] = json!(now - age);
            }
            queue.items.push(item);
        };
        let plain = |_: &mut Value| {};
        let day = |offset: i64| time::day(now, 0, offset);

        // 231: at work, with everything an item's page shows.
        add(&mut queue, "ses_mira", "Keep what was typed when the sign-up email is taken", "in-progress", 20.0 * MINUTE, &|item| {
            item["priority"] = json!("high");
            item["labels"] = json!(["lbl_bug"]);
            item["assignee"] = json!({ "kind": "bot", "id": "bot_mira", "name": "Mira", "look": { "color": "sky", "shape": "round", "face": "calm" } });
            item["due"] = json!(day(2));
            item["progress"] = json!({ "value": 0.6, "note": "Writing the test for the password field" });
            item["sessions"] = json!([
                { "session": "ses_signup", "title": "Fix the sign-up form wiping on a taken email", "working": true },
                { "session": "ses_cms", "title": "Move the blog to the new CMS", "working": false },
            ]);
            item["body"] = json!("When the email is already taken, the form comes back **empty**. People retype everything, or leave.\n\n## What it should do\n\n- Keep every field as it was typed\n- Say what's wrong under the email field, in the new tone\n- Put the keyboard back in that field\n\n## How to check\n\nSign up twice with the same address:\n\n```sh\nnpm run test -- signup\n```\n\nThe copy is in the [tone guide](https://example.com/tone-guide).");
            item["notes"] = json!([
                { "at": now - 5.0 * HOUR, "by": { "user": true }, "text": "The design review is on Thursday: the error copy should match the new tone guide." },
                { "at": now - 2.0 * HOUR, "by": { "session": "ses_mira", "name": "Mira" }, "text": "The email field keeps its value now. The password field is cleared by the browser on purpose; I kept that and say so under it." },
                { "at": now - 25.0 * MINUTE, "by": { "session": "ses_signup", "name": "Fix the sign-up form wiping on a taken email" }, "text": "`signup.test.ts` covers the taken email. Writing the one for the password field." },
            ]);
            item["files"] = json!([
                { "name": "before.png", "size": 184_320, "type": "image/png", "at": now - 5.0 * HOUR },
                { "name": "tone-guide.pdf", "size": 1_258_291, "type": "application/pdf", "at": now - 5.0 * HOUR },
            ]);
            item["links"] = json!([
                { "url": "https://github.com/acme/website/pull/482", "title": "Keep the sign-up form's fields on a taken email", "kind": "github-pr" },
                { "url": "https://example.com/tone-guide", "title": "Tone guide" },
            ]);
        });
        // 232: only you can move it on.
        add(&mut queue, "ses_limits", "Rate limits for the public API", "needs-you", 50.0 * MINUTE, &|item| {
            item["priority"] = json!("urgent");
            item["labels"] = json!(["lbl_api"]);
            item["assignee"] = json!({ "kind": "agent", "id": "claude-code", "name": "Claude Code" });
            item["progress"] = json!({ "note": "Waiting on you to allow a command" });
            item["sessions"] = json!([{ "session": "ses_limits", "title": "Rate limits for the API", "working": true }]);
            item["body"] = json!("60 requests a minute for a key, 600 for a paid one. Answer `429` with `Retry-After`.");
        });
        // 233: an issue, open on GitHub.
        add(&mut queue, "ses_mira", "The pricing page's table breaks under 400 px", "todo", 3.0 * HOUR, &|item| {
            item["labels"] = json!(["lbl_bug", "lbl_design"]);
            item["source"] = json!({ "kind": "github", "ref": "gh:acme/website#318", "url": "https://github.com/acme/website/issues/318", "host": "github.com", "name": "website#318" });
            item["seen"] = json!({ "state": "open", "at": now - 2.0 * DAY });
            item["closesOn"] = json!("github");
            item["body"] = json!("The third column is cut off on small phones.");
        });
        add(&mut queue, "ses_mira", "Dark mode for the settings page", "todo", 5.0 * HOUR, &plain);
        // 235: a long title, more labels than a row shows, and a day gone by.
        add(&mut queue, "grp_launch", "Write the launch post, with the three screenshots and the short video from the design review", "in-review", 9.0 * HOUR, &|item| {
            item["priority"] = json!("high");
            item["labels"] = json!(["lbl_docs", "lbl_launch", "lbl_design"]);
            item["assignee"] = json!({ "kind": "bot", "id": "bot_scout", "name": "Scout", "look": { "color": "amber", "shape": "gem", "face": "calm" } });
            item["due"] = json!(day(-1));
        });
        add(&mut queue, "ses_wren", "Nightly builds for the Linux packages", "todo", 2.0 * HOUR, &|item| {
            item["priority"] = json!("low");
            item["computer"] = there(DEVBOX);
            // (For a bot of that computer: said by name, with no look from this box.)
            item["assignee"] = json!({ "kind": "bot", "id": "bot_wren", "name": "Wren" });
        });

        // 237 to 241.
        for (ix, title) in ["Get the Lighthouse score above 90", "Move the blog to the new CMS", "Search across the docs", "An RSS feed for the changelog", "Passkeys on sign-in"].iter().enumerate() {
            add(&mut queue, "ses_mira", title, "backlog", 2.0 * DAY, &|item| {
                if ix == 2 {
                    item["labels"] = json!(["lbl_docs"]);
                }
                if ix == 4 {
                    // (On its way to a conversation on another computer.)
                    item["handing"] = json!({ "to": "ses_wren", "name": "Wren" });
                }
                if ix == 3 {
                    // (Said only in what it says: a search finds it, its title doesn't.)
                    item["body"] = json!("Atom, with one entry for each release. Link it from the docs footer.");
                }
            });
        }
        // 242: on a computer that isn't answering.
        add(&mut queue, "ses_scout", "Watch the checks on the release branch", "waiting", 3.0 * DAY, &|item| item["computer"] = there(STUDIO));

        // 243 to 245.
        for title in ["A calmer empty state for the dashboard", "New icons for the mobile tab bar", "The onboarding's second step, simpler"] {
            add(&mut queue, "grp_design", title, "todo", 4.0 * DAY, &|item| item["labels"] = json!(["lbl_design"]));
        }
        // 246 to 249.
        for (title, status) in [("Offline mode for the mobile app", "backlog"), ("A plugin API", "backlog"), ("Self-hosted relay", "canceled"), ("Import from the old wiki", "canceled")] {
            add(&mut queue, "ses_mira", title, status, 12.0 * DAY, &|item| {
                // 247: a pull request (its kind is its own: `github-pr`).
                if title == "A plugin API" {
                    item["source"] = json!({ "kind": "github-pr", "ref": "gh:acme/website#482", "url": "https://github.com/acme/website/pull/482", "host": "github.com", "name": "website#482" });
                    item["seen"] = json!({ "state": "draft", "at": now - 2.0 * DAY });
                    item["closesOn"] = json!("github");
                }
            });
        }
        // 250: an issue GitHub closed.
        add(&mut queue, "ses_mira", "The footer links 404 on the docs site", "done", 6.0 * HOUR, &|item| {
            item["source"] = json!({ "kind": "github", "ref": "gh:acme/website#301", "url": "https://github.com/acme/website/issues/301", "host": "github.com", "name": "website#301" });
            item["seen"] = json!({ "state": "completed", "at": now - 6.0 * HOUR });
            item["closesOn"] = json!("github");
            item["keptIn"] = json!("todo");
            item["doneAs"] = json!("Closed on GitHub");
        });
        // 251 to 261.
        for (ix, title) in ["Cache the avatars", "A sitemap for the docs", "Two-factor codes by mail", "Faster cold start on mobile", "Tidy the CI cache", "Weekly usage mail", "Retire the old API keys", "The status page", "Invoices as PDF", "Team invites by link", "A dark favicon"].iter().enumerate() {
            add(&mut queue, "ses_mira", title, "done", (1.0 + ix as f64) * DAY, &|item| {
                // 251: done after its day; nothing closed is overdue.
                if ix == 0 {
                    item["due"] = json!(day(-3));
                }
            });
        }
        // 262: deleted.
        add(&mut queue, "ses_mira", "A carousel on the home page", "backlog", 2.0 * DAY, &|item| item["due"] = json!(day(-5)));
        // 228 and 229: on a computer that runs an older Kuvo, and on a machine shared outside
        // your setup. Neither takes a change from here.
        for (number, title, computer) in [(228, "Rotate the signing certificate", OLD), (229, "Clean up the shared build cache", SHARED)] {
            queue.items.push(json!({
                "id": format!("wqi_{number}"), "number": number, "owner": "ses_scout", "title": title, "status": "waiting", "order": 242.0 + number as f64 / 1000.0, "priority": "normal", "labels": [],
                "sessions": [], "created": { "at": now - 8.0 * DAY, "by": user }, "updated": { "at": now - 6.0 * DAY, "by": mira }, "computer": there(computer),
                "body": "", "notes": [], "events": [], "files": [], "links": [], "handed": [],
            }));
        }
        let mut gone = queue.items.remove(queue.items.len() - 3);
        gone["removed"] = json!({ "at": now - DAY, "by": { "user": true } });
        queue.removed.push(gone);
        queue
    }

    /// It lists a status a newer box would (Blocked), with an item in it.
    pub fn add_newer_status(&mut self, now: f64) {
        self.newer_status = true;
        self.items.push(json!({
            "id": "wqi_227", "number": 227, "owner": "ses_mira", "title": "Wait for the vendor's new API key", "status": "blocked", "order": 1, "priority": "normal", "labels": [],
            "sessions": [], "created": { "at": now - 3.0 * DAY, "by": { "user": true } }, "updated": { "at": now - DAY, "by": { "user": true } },
            "body": "", "notes": [], "events": [], "files": [], "links": [], "handed": [],
        }));
    }

    /// It lists a closed status (Shelved) and a label colour (teal) a newer box would, with an item
    /// in Shelved.
    pub fn add_newer_closed(&mut self, now: f64) {
        self.newer_closed = true;
        self.items.push(json!({
            "id": "wqi_225", "number": 225, "owner": "ses_mira", "title": "Rework the onboarding emails", "status": "shelved", "order": 1, "priority": "normal", "labels": [],
            "sessions": [], "created": { "at": now - 3.0 * DAY, "by": { "user": true } }, "updated": { "at": now - DAY, "by": { "user": true } }, "doneAt": now - DAY,
            "body": "", "notes": [], "events": [], "files": [], "links": [], "handed": [],
        }));
    }

    /// The colours a label may be, in the order a picker offers them.
    fn colors(&self) -> Vec<&'static str> {
        let mut colors = COLORS.to_vec();
        if self.newer_closed {
            colors.push("teal");
        }
        colors
    }

    /// One of its items stands in a status its view doesn't list (kept as it came from a newer box).
    pub fn add_unlisted_status(&mut self, now: f64) {
        self.items.push(json!({
            "id": "wqi_226", "number": 226, "owner": "ses_mira", "title": "Sort the support inbox", "status": "triage", "order": 1, "priority": "normal", "labels": [],
            "sessions": [], "created": { "at": now - 3.0 * DAY, "by": { "user": true } }, "updated": { "at": now - DAY, "by": { "user": true } },
            "body": "", "notes": [], "events": [], "files": [], "links": [], "handed": [],
        }));
    }

    /// The sample queue with many more labels than a menu shows at once.
    /// `count` more Done items, after the rest (`wqi_d0`…).
    pub fn add_done(&mut self, count: usize, now: f64) {
        for ix in 0..count {
            self.items.push(json!({
                "id": format!("wqi_d{ix}"), "number": 1_000 + ix, "owner": "usr_you", "title": format!("Finished task {ix}"), "status": "done", "order": 1_000 + ix, "priority": "normal", "labels": [],
                "sessions": [], "created": { "at": now - 9.0 * DAY, "by": { "user": true } }, "updated": { "at": now - 8.0 * DAY, "by": { "user": true } }, "doneAt": now - 8.0 * DAY,
                "body": "", "notes": [], "events": [], "files": [], "links": [], "handed": [],
            }));
        }
    }

    pub fn add_many_labels(&mut self) {
        for (ix, name) in ["Accessibility", "Billing", "Performance", "Security", "Onboarding", "Mobile", "Infrastructure", "Research", "Support", "Growth", "Compliance", "Localisation", "Analytics", "Editor"].iter().enumerate() {
            self.labels.push(json!({ "id": format!("lbl_m{ix}"), "name": name, "color": COLORS[ix % COLORS.len()] }));
        }
    }

    /// The feature names a box with this queue says.
    pub fn features(&self) -> Vec<&'static str> {
        let mut features = vec!["work-queue", "work-queue.elsewhere", "work-queue.forward", "work-queue.preferences", "work-queue.badge", "work-queue.notes.edit", "work-queue.start-empty"];
        if !self.older { features.push("work-queue.items"); }
        features
    }

    pub fn item_fixture(&mut self, id: &str, fields: Value) {
        if let Some(item) = self.items.iter_mut().find(|item| item["id"] == id)
            && let (Some(item), Some(fields)) = (item.as_object_mut(), fields.as_object())
        {
            // (A null takes the field out, as the box leaves out what an item hasn't.)
            for (field, value) in fields {
                if value.is_null() {
                    item.remove(field);
                } else {
                    item.insert(field.clone(), value.clone());
                }
            }
        }
    }

    pub(super) fn items(&self) -> &[Value] {
        &self.items
    }

    pub fn mention_fixture(&mut self, text: &str, reply: Value) {
        self.mention_replies.insert(text.to_owned(), reply);
    }

    /// Its answer to `method path` (a route, with its query), if it's one of the Work Queue's.
    pub fn answer(&mut self, method: &str, path: &str, body: &Value, now: f64) -> Option<(u16, Value)> {
        let route = path.split('?').next().unwrap_or(path);
        let segments: Vec<&str> = route.split('/').collect();
        let ["kuvo", "work-queue", rest @ ..] = segments.as_slice() else { return None };
        self.at = now;
        Some(match (method, rest) {
            ("GET", []) if self.missing.is_some() => (500, json!({ "message": "The saved Work Queue is missing on this computer. If you have other computers, turn them on to get the list back." })),
            ("POST", ["start-empty"]) => match (self.missing, body["confirm"] == true) {
                (None, _) | (Some(Missing::Elsewhere), _) => (409, json!({ "message": "You can start empty only if the Work Queue is missing on your only computer." })),
                (Some(Missing::Older), _) => (404, json!({ "message": "Not found." })),
                (Some(Missing::Fails), true) => (500, json!({ "message": "The Work Queue couldn’t be started. Nothing changed. Try again in a moment." })),
                (Some(_), false) => (200, json!({ "started": false })),
                (Some(_), true) => {
                    self.missing = None;
                    self.items.clear();
                    self.removed.clear();
                    self.labels.clear();
                    self.says.0 = "Nothing in the Work Queue yet. Add an item with +, or let your agents add theirs as they work.".into();
                    (200, json!({ "started": true }))
                }
            },
            ("GET", []) if self.broken => (500, json!({ "message": "Its saved items couldn’t be opened." })),
            ("GET", []) if self.down => (503, json!({ "message": "Kuvo on this computer isn’t answering." })),
            ("GET", []) if self.starting => (503, json!({ "message": "The Work Queue is still starting." })),
            ("GET", []) => {
                let words = super::query(path, "q").map(super::decoded).map(|q| q.replace('+', " ")).filter(|q| !q.trim().is_empty());
                // Its filters, each a list separated by commas (an empty name is this box, among
                // computers; nothing, among the rest).
                let list = |name: &str| super::query(path, name).map(|said| said.split(',').map(super::decoded).map(|each| each.trim().to_owned()).filter(|each| !each.is_empty() || name == "computers").collect::<Vec<_>>());
                // How far down each status it lists (`rows`, and `more=status:n` for some), as a box does.
                let rows = super::query(path, "rows").and_then(|rows| rows.parse().ok());
                let further = super::query(path, "more").map(super::decoded).map(|said| said.split(',').filter_map(|pair| {
                    let (status, rows) = pair.split_once(':')?;
                    Some((status.to_owned(), rows.parse().ok()?))
                }).collect()).unwrap_or_default();
                let statuses = list("statuses");
                let filters = Filters { computers: list("computers"), sources: list("sources"), owners: list("owners"), labels: list("labels"), statuses, rows, further };
                let mut view = self.view(words.as_deref(), &filters, now);
                if !self.older && let Some(numbers) = list("items") {
                    view["items"].as_array_mut().unwrap().retain(|row| numbers.contains(&row["number"].to_string()));
                }
                (200, view)
            }
            ("POST", ["refs"]) if self.starting => (503, json!({ "message": "The Work Queue is still starting." })),
            ("POST", ["refs"]) => (200, json!({ "mentions": self.mention_replies.get(body["text"].as_str().unwrap_or_default()).cloned().unwrap_or_else(|| json!([])) })),
            ("GET", ["labels"]) => (200, json!({ "labels": self.labels })),
            ("POST", ["labels"]) => self.change_labels(body),
            ("POST", ["items"]) => self.add(body, now),
            ("GET", ["items", id]) => match self.find(id) {
                Some(item) => (200, json!({ "item": self.whole_of(item) })),
                None => (404, json!({ "message": "There’s no such item." })),
            },
            ("PATCH", ["items", id]) => self.change(id, body, now),
            ("POST", ["items", id, "restore"]) => self.restore(id, now),
            ("DELETE", ["items", id]) => self.delete(id, now),
            ("POST", ["seen"]) => {
                self.says.1 = 0;
                (200, json!({ "badge": 0 }))
            }
            ("GET", ["preferences"]) => (200, self.preferences()),
            ("PATCH", ["preferences"]) => {
                if let Some(using) = body.get("useWorkQueue").and_then(Value::as_bool) {
                    self.use_work_queue = using;
                }
                (200, self.preferences())
            }
            _ => (404, json!({ "message": "Not found." })),
        })
    }

    /// Its choices as `kuvo/work-queue/preferences` answers them.
    fn preferences(&self) -> Value {
        json!({ "useWorkQueue": self.use_work_queue })
    }

    fn find(&self, id: &str) -> Option<&Value> {
        self.items.iter().chain(&self.removed).find(|item| item["id"] == json!(id))
    }

    /// Today, as this box writes a day.
    fn today(&self) -> String {
        self.today_said.clone().unwrap_or_else(|| time::day(self.at, 0, 0))
    }

    /// Why an item on another computer can't be changed now, if it can't.
    fn away(item: &Value) -> Option<(u16, Value)> {
        let key = item["computer"]["key"].as_str().unwrap_or_default();
        if key == STUDIO.0 {
            return Some((503, json!({ "message": "studio-mini isn’t answering. Nothing was changed.", "computer": item["computer"] })));
        }
        // (One that doesn't take it from another box: changed there.)
        (key == OLD.0 || key == SHARED.0).then(|| (409, json!({ "message": can(item)["why"], "computer": item["computer"] })))
    }

    /// An item as a change answers it: a box answers a change with no word of its sessions (each
    /// "New Session", none at work), which the view says again when it's next read.
    fn answered(&self, item: &Value) -> Value {
        let mut said = summary(item, &self.today());
        for session in said["sessions"].as_array_mut().into_iter().flatten() {
            session["title"] = json!("New Session");
            session["working"] = json!(false);
        }
        said
    }

    /// Whether every word is in what an item says: its title, its `#n` or its issue's name, its
    /// labels' names, its description and its notes, any case.
    fn has(&self, item: &Value, words: &str) -> bool {
        let mut said = vec![item["title"].as_str().unwrap_or_default().to_lowercase(), item["body"].as_str().unwrap_or_default().to_lowercase()];
        said.push(match item["source"]["name"].as_str() {
            Some(name) => name.to_lowercase(),
            None => item["number"].as_u64().map(|number| format!("#{number}")).unwrap_or_default(),
        });
        for label in item["labels"].as_array().into_iter().flatten() {
            said.extend(self.labels.iter().filter(|each| &each["id"] == label).filter_map(|each| each["name"].as_str()).map(str::to_lowercase));
        }
        said.extend(item["notes"].as_array().into_iter().flatten().filter_map(|note| note["text"].as_str()).map(str::to_lowercase));
        words.to_lowercase().split_whitespace().all(|word| said.iter().any(|said| said.contains(word)))
    }

    /// The view of every queue: the items in the statuses' order, then each one's own; with `q`,
    /// only those its words are in, and the counts of those.
    fn view(&self, q: Option<&str>, filters: &Filters, now: f64) -> Value {
        let statuses = statuses(self.newer_status, self.newer_closed);
        let place = |item: &Value| statuses.as_array().and_then(|statuses| statuses.iter().position(|status| status["id"] == item["status"])).unwrap_or(usize::MAX);
        let takes = |item: &&Value| q.is_none_or(|q| self.has(item, q)) && filters.keeps(item);
        let mut items: Vec<&Value> = self.items.iter().filter(takes).collect();
        items.sort_by(|a, b| place(a).cmp(&place(b)).then(a["order"].as_f64().unwrap_or(0.).total_cmp(&b["order"].as_f64().unwrap_or(0.))));
        let mut removed: Vec<&Value> = self.removed.iter().filter(takes).collect();
        let is_open = |item: &Value| !closed(item["status"].as_str().unwrap_or_default());
        let by_status_of = |items: &[&Value]| {
            let mut counts = serde_json::Map::new();
            for status in statuses.as_array().into_iter().flatten() {
                counts.insert(status["id"].as_str().unwrap_or_default().to_owned(), json!(items.iter().filter(|item| item["status"] == status["id"]).count()));
            }
            for (status, counted) in &self.counted {
                counts.insert(status.clone(), json!(counted));
            }
            counts
        };
        // The status chips' counts and the Open chip's, before the statuses narrow it; then the
        // statuses picked (Deleted among them as `removed`).
        let chips = by_status_of(&items);
        let open_matching = items.iter().filter(|item| is_open(item)).count();
        if let Some(picked) = &filters.statuses {
            items.retain(|item| picked.iter().any(|status| item["status"] == status.as_str()));
            if !picked.iter().any(|status| status == "removed") {
                removed.clear();
            }
        }
        let count = |list: &Value, of: &dyn Fn(&Value, &Value) -> bool| {
            let mut counts = serde_json::Map::new();
            for each in list.as_array().into_iter().flatten() {
                counts.insert(each["id"].as_str().unwrap_or_default().to_owned(), json!(items.iter().filter(|item| of(item, &each["id"])).count()));
            }
            counts
        };
        let by_status = by_status_of(&items);
        let on = |key: &str| items.iter().filter(|item| item["computer"]["key"].as_str().unwrap_or("") == key).count();
        // From each outside source, by its kind: an issue's and a pull request's are two.
        let mut sources = serde_json::Map::new();
        for kind in items.iter().filter_map(|item| item["source"]["kind"].as_str()) {
            let counted = sources.get(kind).and_then(Value::as_u64).unwrap_or(0);
            sources.insert(kind.to_owned(), json!(counted + 1));
        }
        let today = self.today();
        let whole: Vec<Value> = items.iter().map(|item| self.listed(item, &today)).collect();
        let lanes = (!self.older).then(|| lanes(&whole, &by_status));
        let mut counts = json!({
            "open": items.iter().filter(|item| is_open(item)).count(),
            "statuses": by_status,
            "priorities": count(&priorities(), &|item, id| &item["priority"] == id),
            "labels": count(&json!(self.labels), &|item, id| item["labels"].as_array().is_some_and(|labels| labels.contains(id))),
            "sources": sources,
            "computers": { "": on(""), DEVBOX.0: on(DEVBOX.0), STUDIO.0: on(STUDIO.0), OLD.0: on(OLD.0), SHARED.0: on(SHARED.0) },
            "removed": removed.len(),
        });
        if let Some(lanes) = lanes {
            counts["lanes"] = lanes;
        }
        // The whole queue's open items and each label's, whatever narrows the view; the chips'.
        let open: Vec<&Value> = self.items.iter().filter(|item| is_open(item)).collect();
        let labels_open: serde_json::Map<String, Value> = self.labels.iter().filter_map(|label| label["id"].as_str()).map(|id| {
            (id.to_owned(), json!(open.iter().filter(|item| item["labels"].as_array().is_some_and(|labels| labels.iter().any(|each| each == id))).count()))
        }).collect();
        counts["labels_open"] = labels_open.into();
        counts["open_total"] = json!(open.len());
        if !self.before_no_label {
            counts["no_label_open"] = json!(open.iter().filter(|item| item["labels"].as_array().is_none_or(Vec::is_empty)).count());
        }
        counts["open_matching"] = json!(open_matching);
        counts["selected_statuses"] = counts["statuses"].clone();
        counts["statuses"] = chips.into();
        let computers = if self.items.iter().any(|item| item.get("computer").is_some()) {
            json!([
                { "key": DEVBOX.0, "name": DEVBOX.1, "kind": DEVBOX.2, "id": "devbox", "at": now - 2.0 * MINUTE },
                { "key": STUDIO.0, "name": STUDIO.1, "kind": STUDIO.2, "at": now - 3.0 * HOUR, "away": now - 2.0 * HOUR },
                { "key": OLD.0, "name": OLD.1, "kind": OLD.2, "at": now - 5.0 * MINUTE },
                { "key": SHARED.0, "name": SHARED.1, "kind": SHARED.2, "id": "shared-box", "at": now - 4.0 * MINUTE },
            ])
        } else {
            json!([])
        };
        // Each status as far down as asked, and how many more it has.
        let mut more = serde_json::Map::new();
        if let Some(rows) = filters.rows {
            let mut listed = HashMap::<String, usize>::new();
            let window = |status: &str| filters.further.get(status).copied().unwrap_or(0).max(rows);
            items.retain(|item| {
                let status = item["status"].as_str().unwrap_or_default();
                let shown = listed.entry(status.to_owned()).or_default();
                *shown += 1;
                *shown <= window(status)
            });
            for (status, all) in listed.iter().filter(|(status, all)| **all > window(status)) {
                more.insert(status.clone(), json!(all - window(status)));
            }
        }
        // COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
        // (Each where it's drawn, as a box from before that doesn't say.)
        let rows: Vec<Value> = items.into_iter().map(|item| self.listed(item, &today)).collect();
        let rows = if self.older { rows } else { placed(rows) };
        let mut view = json!({
            "owner": "all",
            "statuses": statuses,
            "priorities": priorities(),
            "labels": self.labels,
            "colors": self.colors(),
            "assignees": assignees(),
            // What an item added with nothing said starts as.
            "new": { "status": self.starts().0, "priority": self.starts().1 },
            // The day it is on this box: what a client counts every day from.
            "today": today,
            "items": rows,
            // (Each owner in the view: those with an item in it.)
            "owners": owners().as_array().map(|owners| owners.iter().filter(|owner| self.items.iter().chain(&self.removed).any(|item| item["owner"] == owner["owner"])).cloned().collect::<Vec<_>>()).unwrap_or_default(),
            "removed": removed.into_iter().map(|item| summary(item, &today)).collect::<Vec<_>>(),
            "computers": computers,
            "counts": counts,
        });
        if let Some(q) = q {
            view["q"] = json!(q);
        }
        if !self.older {
            let all = || self.items.iter().chain(&self.removed);
            view["ownerFilters"] = OWNER_FILTERS.iter().filter(|filter| all().any(|item| is_whose(item, filter))).map(|(kind, id, name, _)| json!({ "kind": kind, "id": id, "name": name })).collect();
        }
        let (empty, badge) = &self.says;
        view["empty"] = json!(if empty.is_empty() { "Nothing matches." } else { empty });
        view["counts"]["badge"] = json!(badge);
        if !more.is_empty() {
            view["more"] = more.into();
        }
        if let Some(filters) = filters.said() {
            view["filters"] = filters;
        }
        view
    }

    fn starts(&self) -> (String, String) {
        self.starts.clone().unwrap_or_else(|| ("todo".into(), "normal".into()))
    }

    fn last_order(&self) -> f64 {
        self.items.iter().filter_map(|item| item["order"].as_f64()).fold(0., f64::max)
    }

    /// The labels a body names (by id or name), as their ids; one that isn't a label is refused.
    fn labels_named(&self, said: &Value) -> Result<Vec<Value>, (u16, Value)> {
        let Some(said) = said.as_array() else { return Err(refuse("Labels are a list of their names.")) };
        if said.len() > 10 {
            return Err(refuse("An item has 10 labels at most."));
        }
        let mut ids: Vec<Value> = Vec::new();
        for label in said {
            let name = label.as_str().unwrap_or_default();
            match named(&json!(self.labels), name) {
                Some(id) if !ids.contains(&json!(id)) => ids.push(json!(id)),
                Some(_) => {}
                None => return Err(refuse(format!("There’s no label called {name}."))),
            }
        }
        Ok(ids)
    }

    /// Who a body says an item is for, as an item names it.
    fn assignee_named(said: &Value) -> Result<Value, (u16, Value)> {
        let list = assignees();
        let found = list.as_array().into_iter().flatten().find(|each| each["kind"] == said["kind"] && each["id"] == said["id"]);
        // (A bot of this box is named with its look.)
        found
            .map(|each| {
                let mut named = json!({ "kind": each["kind"], "id": each["id"], "name": each["name"] });
                if each.get("look").is_some() {
                    named["look"] = each["look"].clone();
                }
                named
            })
            .ok_or_else(|| refuse("There’s no such bot or coding agent on this computer."))
    }

    fn due_said(said: &Value) -> Result<String, (u16, Value)> {
        said.as_str().map(str::trim).filter(|day| time::parse_day(day).is_some()).map(str::to_owned).ok_or_else(|| refuse("A due day is written as a day: 2026-11-30."))
    }

    fn delete(&mut self, id: &str, now: f64) -> (u16, Value) {
        let Some(at) = self.items.iter().position(|item| item["id"] == json!(id)) else {
            return (404, json!({ "message": "There’s no such item." }));
        };
        if let Some(refusal) = Queue::away(&self.items[at]) {
            return refusal;
        }
        let mut item = self.items.remove(at);
        item["removed"] = json!({ "at": now, "by": { "user": true } });
        item["sessions"] = json!([]);
        let said = self.answered(&item);
        self.removed.insert(0, item);
        (200, json!({ "item": said }))
    }

    fn restore(&mut self, id: &str, now: f64) -> (u16, Value) {
        let Some(at) = self.removed.iter().position(|item| item["id"] == json!(id)) else {
            return (404, json!({ "message": "There’s no such deleted item." }));
        };
        let mut item = self.removed.remove(at);
        if let Some(fields) = item.as_object_mut() {
            fields.remove("removed");
        }
        item["updated"] = json!({ "at": now, "by": { "user": true } });
        let said = self.answered(&item);
        self.items.push(item);
        (200, json!({ "item": said }))
    }

    fn add(&mut self, body: &Value, now: f64) -> (u16, Value) {
        let title: String = body["title"].as_str().unwrap_or_default().trim().lines().next().unwrap_or_default().chars().take(200).collect();
        if title.is_empty() {
            return refuse("An item needs a title.");
        }
        let status = match body["status"].as_str() {
            Some(said) => match named(&statuses(self.newer_status, self.newer_closed), said) {
                Some(status) => status,
                None => return refuse(format!("There’s no status called {said}.")),
            },
            None => self.starts().0,
        };
        let priority = match body["priority"].as_str() {
            Some(said) => match named(&priorities(), said) {
                Some(priority) => priority,
                None => return refuse(format!("There’s no priority called {said}.")),
            },
            None => self.starts().1,
        };
        let labels = match body.get("labels").map(|labels| self.labels_named(labels)) {
            Some(Ok(labels)) => labels,
            Some(Err(refusal)) => return refusal,
            None => Vec::new(),
        };
        let number = self.next_number;
        self.next_number += 1;
        let mut item = json!({
            "id": format!("wqi_{number}"), "number": number, "owner": "usr_you", "title": title, "status": status, "order": self.last_order() + 1., "priority": priority, "labels": labels,
            "sessions": [], "created": { "at": now, "by": { "user": true } }, "updated": { "at": now, "by": { "user": true } },
            "body": body["body"].as_str().unwrap_or_default(), "notes": [], "events": [], "files": [], "links": [], "handed": [],
        });
        if let Some(said) = body.get("assignee").filter(|said| !said.is_null()) {
            match Queue::assignee_named(said) {
                Ok(assignee) => {
                    // For a bot of this box, it goes in that bot's queue.
                    if let Some(session) = bot_session(&assignee) {
                        item["owner"] = json!(session);
                    }
                    item["assignee"] = assignee;
                }
                Err(refusal) => return refusal,
            }
        }
        if let Some(said) = body.get("due").filter(|said| !said.is_null()) {
            match Queue::due_said(said) {
                Ok(due) => item["due"] = json!(due),
                Err(refusal) => return refusal,
            }
        }
        if closed(&status) {
            item["doneAt"] = json!(now);
        }
        let said = self.answered(&item);
        self.items.push(item);
        (200, json!({ "item": said }))
    }

    /// An item whole, with its links to the others as each side keeps them (as a box says them),
    /// where it keeps any; else as its fixture says.
    fn whole_of(&self, item: &Value) -> Value {
        let mut item = item.clone();
        identify_notes(&mut item);
        let item = &item;
        let mut said = whole(item, &self.today());
        let here = item.get("computer").is_none() && item.get("handing").is_none() && item.get("removed").is_none();
        if here && item.get("canLinkItems").is_none() {
            said["canLinkItems"] = json!(true);
        }
        if here {
            said["canEditNotes"] = json!(true);
        }
        let id = &item["id"];
        let mut links = Vec::new();
        for other in &self.items {
            for link in other["relations"].as_array().into_iter().flatten() {
                let kind = link["kind"].as_str().unwrap_or_default();
                let (with, kind) = if &other["id"] == id { (link["item"].clone(), kind.to_owned()) } else if &link["item"] == id { (other["id"].clone(), inverse(kind).to_owned()) } else { continue };
                if let Some(with) = self.items.iter().find(|each| each["id"] == with) {
                    links.push(json!({ "id": with["id"], "title": with["title"], "number": with["number"], "kind": kind }));
                }
            }
        }
        if !links.is_empty() || self.items.iter().any(|each| each.get("relations").is_some()) && item.get("itemRelations").is_none() {
            said["itemRelations"] = json!(links);
        }
        said
    }

    /// A list's row: with its parent, and how many of its sub-items are done, as a box says them.
    fn listed(&self, item: &Value, today: &str) -> Value {
        let mut said = summary(item, today);
        if let Some(parent) = self.parent_of(&item["id"]) {
            said["parent"] = parent;
        }
        let children: Vec<&Value> = self.items.iter().filter(|each| self.parent_of(&each["id"]).as_ref() == Some(&item["id"])).collect();
        if !children.is_empty() {
            said["subItems"] = json!({ "done": children.iter().filter(|each| each["status"] == "done").count(), "all": children.len() });
        }
        said
    }

    /// The item `id` is a sub-item of, as either side keeps the link.
    fn parent_of(&self, id: &Value) -> Option<Value> {
        self.items.iter().find_map(|other| other["relations"].as_array().into_iter().flatten().find_map(|link| {
            if &other["id"] == id && link["kind"] == "sub-of" { return Some(link["item"].clone()); }
            (&link["item"] == id && link["kind"] == "parent-of").then(|| other["id"].clone())
        }))
    }

    /// Links an item to another, or takes the link off, as a box does: one link for a pair, kept
    /// on the item it was made from; a sub-item has one parent and is never under itself.
    fn relate(&mut self, at: usize, said: &Value, now: f64) -> (u16, Value) {
        let id = self.items[at]["id"].clone();
        let Some(other) = said["item"].as_str().filter(|other| *other != id).map(|other| json!(other)).filter(|other| self.items.iter().any(|each| &each["id"] == other)) else {
            return refuse("Choose a different item.");
        };
        let kind = said["kind"].as_str();
        if let Some(kind) = kind.filter(|kind| matches!(*kind, "sub-of" | "parent-of")) {
            let (child, parent) = if kind == "sub-of" { (id.clone(), other.clone()) } else { (other.clone(), id.clone()) };
            if self.parent_of(&child).is_some_and(|current| current != parent) {
                return refuse("It’s a sub-item of another item already: take it off there first.");
            }
            let mut above = Some(parent);
            while let Some(ancestor) = above {
                if ancestor == child { return refuse("That would make an item a sub-item of itself."); }
                above = self.parent_of(&ancestor);
            }
        }
        for each in &mut self.items {
            let with = if each["id"] == id { &other } else if each["id"] == other { &id } else { continue };
            let kept: Vec<Value> = each["relations"].as_array().into_iter().flatten().filter(|link| &link["item"] != with).cloned().collect();
            each["relations"] = json!(kept);
        }
        let item = &mut self.items[at];
        let event = match kind {
            Some(kind) => {
                item["relations"].as_array_mut().expect("relations").push(json!({ "item": other, "kind": kind }));
                json!({ "at": now, "by": { "user": true }, "kind": "related", "item": other, "relation": kind })
            }
            None => json!({ "at": now, "by": { "user": true }, "kind": "unrelated", "item": other }),
        };
        item["events"].as_array_mut().expect("events").push(event);
        let mut answer = json!({ "item": self.answered(&self.items[at]) });
        answer["itemRelationApplied"] = json!(true);
        (200, answer)
    }

    /// A change to an item: only what's sent changes, all of it or none.
    fn change(&mut self, id: &str, body: &Value, now: f64) -> (u16, Value) {
        let order = self.last_order() + 1.;
        let Some(at) = self.items.iter().position(|item| item["id"] == json!(id)) else {
            return (404, json!({ "message": "There’s no such item." }));
        };
        let mut item = self.items[at].clone();
        if let Some(refusal) = Queue::away(&item) {
            return refusal;
        }
        if item.get("handing").is_some() {
            return refuse("It’s on its way to another computer: it can be changed once it’s there.");
        }
        // A note edited or deleted, by its id: alone, the activity saying only that it was.
        if body.get("noteEdit").is_some() || body.get("noteDelete").is_some() {
            if body.as_object().is_some_and(|fields| fields.len() > 1) {
                return refuse("Change a note on its own.");
            }
            identify_notes(&mut item);
            let (note, text) = match (body.get("noteEdit"), body.get("noteDelete")) {
                (Some(edit), None) => (edit["id"].clone(), Some(edit["text"].as_str().unwrap_or_default().trim().to_owned())),
                (None, Some(delete)) => (delete["id"].clone(), None),
                _ => return refuse("Edit or delete one note at a time."),
            };
            let Some(place) = item["notes"].as_array().and_then(|notes| notes.iter().position(|each| each["id"] == note)) else {
                return (409, json!({ "message": "That note isn’t there any more." }));
            };
            let kind = match text {
                Some(text) if text.is_empty() => return refuse("A note can’t be empty: delete it instead."),
                Some(text) => {
                    item["notes"][place]["text"] = json!(text);
                    "note-edited"
                }
                None => {
                    item["notes"].as_array_mut().expect("notes").remove(place);
                    "note-deleted"
                }
            };
            item["events"].as_array_mut().expect("events").push(json!({ "at": now, "by": { "user": true }, "kind": kind, "noteId": note }));
            item["updated"] = json!({ "at": now, "by": { "user": true } });
            let said = self.answered(&item);
            self.items[at] = item;
            return (200, json!({ "item": said }));
        }
        // (Saved only over the item as it was when the writing began.)
        if body["ifUpdated"].as_f64().is_some_and(|seen| Some(seen) != item["updated"]["at"].as_f64()) {
            return (409, json!({ "message": "It was changed meanwhile.", "reason": "changed-meanwhile" }));
        }
        if let Some(said) = body.get("itemRelation") {
            return self.relate(at, said, now);
        }
        let before = item.clone();
        let issue = item.get("source").is_some();
        if issue && (body.get("title").is_some() || body.get("body").is_some()) {
            return refuse("Its title and description are GitHub’s: change them there.");
        }
        if let Some(title) = body["title"].as_str() {
            let title: String = title.trim().lines().next().unwrap_or_default().chars().take(200).collect();
            if title.is_empty() {
                return refuse("An item needs a title.");
            }
            item["title"] = json!(title);
        }
        if let Some(text) = body["body"].as_str() {
            item["body"] = json!(text);
        }
        // Files carried with it, kept as a box keeps them: each under an anchor of its own, its
        // draft's link in the description made that one's.
        if let Some(files) = body["files"].as_array().filter(|files| !files.is_empty()) {
            let mut text = item["body"].as_str().unwrap_or_default().to_owned();
            let kept = item["files"].as_array().map_or(0, Vec::len);
            for (index, file) in files.iter().enumerate() {
                let anchor = format!("fil_{}", kept + index);
                let name = file["name"].as_str().unwrap_or("attachment").to_owned();
                let draft = format!("kuvo-attachment:draft/{index}/");
                for (range, url) in kuvo_ui::markdown::image_ranges(&text).into_iter().rev() {
                    if url.starts_with(&draft) {
                        text.replace_range(range, &format!("![{name}](kuvo-attachment:file/{anchor})"));
                    }
                }
                let (kind, data) = file["uri"].as_str().and_then(|uri| uri.strip_prefix("data:")).and_then(|uri| uri.split_once(";base64,")).unwrap_or(("application/octet-stream", ""));
                let size = data.len() / 4 * 3;
                item["files"].as_array_mut().expect("files").push(json!({ "name": name, "size": size, "type": kind, "at": now, "anchor": anchor }));
            }
            item["body"] = json!(text);
        }
        if let Some(said) = body["status"].as_str() {
            let Some(status) = named(&statuses(self.newer_status, self.newer_closed), said) else { return refuse(format!("There’s no status called {said}.")) };
            let was = item["status"].as_str().unwrap_or_default().to_owned();
            if issue && (closed(&status) || closed(&was)) {
                return refuse("This one is closed when its issue is closed on GitHub.");
            }
            if was != status {
                item["status"] = json!(status);
                item["order"] = json!(order);
                if closed(&status) {
                    // Closing it unlinks everyone.
                    item["doneAt"] = json!(now);
                    item["sessions"] = json!([]);
                } else if let Some(fields) = item.as_object_mut() {
                    fields.remove("doneAt");
                }
            }
        }
        if let Some(said) = body["priority"].as_str() {
            let Some(priority) = named(&priorities(), said) else { return refuse(format!("There’s no priority called {said}.")) };
            item["priority"] = json!(priority);
        }
        if let Some(said) = body.get("labels") {
            match self.labels_named(said) {
                Ok(labels) => item["labels"] = json!(labels),
                Err(refusal) => return refusal,
            }
        }
        if let Some(said) = body.get("assignee") {
            if said.is_null() {
                item.as_object_mut().map(|fields| fields.remove("assignee"));
            } else {
                match Queue::assignee_named(said) {
                    Ok(assignee) => {
                        // One of your own, assigned to a bot of this box, goes into that bot's
                        // queue: a hand-off.
                        if let (true, Some(session)) = (item["owner"] == json!("usr_you"), bot_session(&assignee)) {
                            item["owner"] = json!(session);
                            item["handedBy"] = json!("usr_you");
                        }
                        item["assignee"] = assignee;
                    }
                    Err(refusal) => return refusal,
                }
            }
        }
        if let Some(said) = body.get("due") {
            if said.is_null() {
                item.as_object_mut().map(|fields| fields.remove("due"));
            } else {
                match Queue::due_said(said) {
                    Ok(due) => item["due"] = json!(due),
                    Err(refusal) => return refusal,
                }
            }
        }
        let removals = body["removeInlineImages"].as_array();
        if let Some(removals) = removals {
            let mut text = item["body"].as_str().unwrap_or_default().to_owned();
            for (range, url) in kuvo_ui::markdown::image_ranges(&text).into_iter().rev() {
                if removals.iter().any(|removal| removal["url"].as_str() == Some(&url)) {
                    text.replace_range(range, "");
                }
            }
            item["body"] = json!(text);
        }
        if let Some(comment) = body.get("comment") {
            let text = comment["text"].as_str().unwrap_or_default().trim().to_owned();
            if text.is_empty() {
                return refuse("A comment can’t be empty.");
            }
            let mut note = json!({ "at": now, "by": { "user": true }, "text": text });
            if let Some(reply) = comment["replyTo"].as_f64() {
                if !item["notes"].as_array().into_iter().flatten().any(|note| note["at"].as_f64() == Some(reply) && note.get("replyTo").is_none()) {
                    return refuse("That comment isn’t there any more.");
                }
                note["replyTo"] = json!(reply);
            }
            item["notes"].as_array_mut().expect("notes").push(note);
        }
        // What happened, as a box keeps it: a move, and what was edited, with what it became.
        let mut happened = Vec::new();
        if before["status"] != item["status"] {
            happened.push(if item["status"] == "done" { json!({ "at": now, "by": { "user": true }, "kind": "done" }) } else { json!({ "at": now, "by": { "user": true }, "kind": "moved", "from": before["status"], "to": item["status"] }) });
        }
        let fields: Vec<&str> = ["title", "body", "priority", "labels", "assignee", "due"].into_iter().filter(|field| before.get(*field) != item.get(*field)).collect();
        if !fields.is_empty() {
            let values: serde_json::Map<String, Value> = fields.iter().filter(|field| matches!(**field, "priority" | "labels" | "assignee" | "due")).map(|field| ((*field).to_owned(), item.get(*field).cloned().unwrap_or(Value::Null))).collect();
            happened.push(json!({ "at": now, "by": { "user": true }, "kind": "edited", "fields": fields, "values": values }));
        }
        item["events"].as_array_mut().expect("events").extend(happened);
        // (Each change a version of its own, as a box's are, though its clock stands still.)
        let version = before["updated"]["at"].as_f64().map_or(now, |was| now.max(was + 1.));
        item["updated"] = json!({ "at": version, "by": { "user": true } });
        let said = self.answered(&item);
        self.items[at] = item;
        let mut answer = json!({ "item": said });
        if removals.is_some() {
            answer["inlineImagesApplied"] = json!(true);
        }
        (200, answer)
    }

    fn change_labels(&mut self, body: &Value) -> (u16, Value) {
        let colors = self.colors();
        let color_said = |body: &Value| match body["color"].as_str() {
            Some(color) if colors.contains(&color) => Ok(Some(color.to_owned())),
            Some(color) => Err(refuse(format!("There’s no colour called {color}."))),
            None => Ok(None),
        };
        let taken = |queue: &Queue, name: &str, but: Option<usize>| queue.labels.iter().enumerate().any(|(ix, label)| Some(ix) != but && label["name"].as_str().is_some_and(|each| each.eq_ignore_ascii_case(name)));
        let label;
        if let Some(name) = body["add"].as_str() {
            let name = name.trim();
            if name.is_empty() {
                return refuse("A label needs a name.");
            }
            if taken(self, name, None) {
                return refuse(format!("There’s a label called {name} already."));
            }
            if self.labels.len() >= 60 {
                return refuse("There are 60 labels at most: remove one first.");
            }
            let color = match color_said(body) {
                // (The colour the fewest labels have, unless said.)
                Ok(color) => color.unwrap_or_else(|| self.colors().into_iter().min_by_key(|color| self.labels.iter().filter(|label| label["color"] == json!(color)).count()).unwrap_or("graphite").to_string()),
                Err(refusal) => return refusal,
            };
            let made = json!({ "id": format!("lbl_n{}", self.next_label), "name": name, "color": color });
            self.next_label += 1;
            self.labels.push(made.clone());
            label = Some(made);
        } else if let Some(said) = body["change"].as_str() {
            let Some(at) = named(&json!(self.labels), said).and_then(|id| self.labels.iter().position(|label| label["id"] == json!(id))) else {
                return refuse(format!("There’s no label called {said}."));
            };
            if let Some(name) = body["name"].as_str() {
                let name = name.trim();
                if name.is_empty() {
                    return refuse("A label needs a name.");
                }
                if taken(self, name, Some(at)) {
                    return refuse(format!("There’s a label called {name} already."));
                }
                self.labels[at]["name"] = json!(name);
            }
            match color_said(body) {
                Ok(Some(color)) => self.labels[at]["color"] = json!(color),
                Ok(None) => {}
                Err(refusal) => return refusal,
            }
            label = Some(self.labels[at].clone());
        } else if let Some(said) = body["remove"].as_str() {
            let Some(id) = named(&json!(self.labels), said) else { return refuse(format!("There’s no label called {said}.")) };
            // Off every item first, deleted ones too.
            for item in self.items.iter_mut().chain(&mut self.removed) {
                if let Some(labels) = item["labels"].as_array_mut() {
                    labels.retain(|label| label != &json!(id));
                }
            }
            self.labels.retain(|label| label["id"] != json!(id));
            label = None;
        } else {
            return refuse("Say what to do: add, change or remove.");
        }
        let mut answer = json!({ "labels": self.labels });
        if let Some(label) = label {
            answer["label"] = label;
        }
        (200, answer)
    }
}

/// A link's kind, from the other item's side.
fn inverse(kind: &str) -> &str {
    match kind {
        "blocks" => "blocked-by",
        "blocked-by" => "blocks",
        "duplicate-of" => "duplicated-by",
        "duplicated-by" => "duplicate-of",
        "sub-of" => "parent-of",
        "parent-of" => "sub-of",
        other => other,
    }
}

/// Who the Owner filter lists: its kind, id and name, and the conversation that's its own (a bot's)
/// or runs on it (a coding agent's).
const OWNER_FILTERS: [(&str, &str, &str, &str); 5] = [
    ("you", "usr_you", "Your own", "usr_you"),
    ("bot", "bot_mira", "Mira", "ses_mira"),
    ("bot", "bot_scout", "Scout", "ses_scout"),
    ("bot", "bot_wren", "Wren", "ses_wren"),
    ("agent", "claude-code", "Claude Code", "ses_limits"),
];

/// Whether an item is one of that owner's, as a box finds them: kept by it, for it, or worked on in
/// its conversation.
fn is_whose(item: &Value, (_, id, _, session): &(&str, &str, &str, &str)) -> bool {
    item["owner"] == *session || item["assignee"]["id"] == *id || item["sessions"].as_array().into_iter().flatten().any(|link| link["session"] == *session)
}

fn owners() -> Value {
    json!([
        { "owner": "usr_you", "kind": "you", "title": "Your own" },
        { "owner": "ses_mira", "kind": "bot", "title": "Mira", "bot": { "id": "bot_mira", "name": "Mira" } },
        { "owner": "ses_limits", "kind": "session", "title": "Rate limits for the API" },
        { "owner": "grp_launch", "kind": "group", "title": "Launch crew" },
        { "owner": "grp_design", "kind": "group", "title": "Design review" },
        { "owner": "ses_wren", "kind": "bot", "title": "Wren", "bot": { "id": "bot_wren", "name": "Wren" } },
        { "owner": "ses_scout", "kind": "bot", "title": "Scout", "bot": { "id": "bot_scout", "name": "Scout" } },
    ])
}

/// What may be done to an item, as a box says it to a client: a deleted one is only brought back;
/// nothing on a computer that isn't answering; only a delete while it's on its way elsewhere; an
/// issue's words and its closing are GitHub's, and so is where it stands once GitHub closed it.
fn can(item: &Value) -> Value {
    let none = |why: String| json!({ "edit": false, "set": false, "assign": false, "close": false, "delete": false, "restore": false, "why": why });
    match item["computer"]["key"].as_str() {
        Some(key) if key == STUDIO.0 => return none(format!("{} isn't answering now (it may be asleep, off or offline): it can be changed once it's back.", STUDIO.1)),
        Some(key) if key == SHARED.0 => return none(format!("{} needs a newer version of Kuvo to change this from here. It updates by itself: try again once it has.", SHARED.1)),
        Some(key) if key == OLD.0 => return none(format!("{} needs a newer version of Kuvo to change this from here. It updates by itself: try again once it has.", OLD.1)),
        _ => {}
    }
    // (Who an item may be for are this box's bots: one another computer keeps is assigned there.)
    let here = item.get("computer").is_none();
    if item.get("removed").is_some() {
        let mut can = none("It's deleted: bring it back to change it.".into());
        can["restore"] = json!(true);
        return can;
    }
    if let Some(handing) = item.get("handing") {
        let mut can = none(format!("It's on its way to {} on another computer: it can be changed there once it's arrived.", handing["name"].as_str().unwrap_or("a conversation")));
        can["delete"] = json!(true);
        return can;
    }
    if item.get("source").is_some() {
        // (An issue GitHub closed stays Done until it's reopened there.)
        let kept = item.get("keptIn").is_some();
        let mut can = none(if kept { "It's closed on GitHub: it's back where it stood once it's reopened there." } else { "Its title, its description and closing it are GitHub's." }.into());
        can["set"] = json!(!kept);
        can["assign"] = json!(!kept && here);
        can["delete"] = json!(true);
        return can;
    }
    json!({ "edit": true, "set": true, "assign": here, "close": true, "delete": true, "restore": false, "attach": true })
}

/// Each row's parent row, where it's drawn under one, as a box places them: a listed parent holds
/// a sub-item when it's open or in the same status, and none in a ring is under another.
fn parents(rows: &[Value]) -> Vec<Option<usize>> {
    let at = |id: &Value| rows.iter().position(|row| &row["id"] == id);
    let status = |at: usize| rows[at]["status"].as_str().unwrap_or_default();
    let parent_of = |child: usize| at(&rows[child]["parent"]).filter(|parent| *parent != child && (status(*parent) == status(child) || !closed(status(*parent))));
    (0..rows.len()).map(|child| {
        let parent = parent_of(child)?;
        let (mut seen, mut above) = (vec![child], Some(parent));
        while let Some(at) = above {
            if seen.contains(&at) { return None; }
            seen.push(at);
            above = parent_of(at);
        }
        Some(parent)
    }).collect()
}

/// The row `child` is drawn under at the top, and how far under it is.
fn top(parents: &[Option<usize>], child: usize) -> (usize, usize) {
    let (mut at, mut depth) = (child, 0);
    while let Some(parent) = parents[at] {
        (at, depth) = (parent, depth + 1);
    }
    (at, depth)
}

/// The listed rows, each saying where it's drawn (`under`, `depth`).
fn placed(mut rows: Vec<Value>) -> Vec<Value> {
    let parents = parents(&rows);
    for child in 0..rows.len() {
        if let Some(parent) = parents[child] {
            rows[child]["under"] = rows[parent]["id"].clone();
            rows[child]["depth"] = json!(top(&parents, child).1);
        }
    }
    rows
}

/// Each lane's count as it's drawn: a sub-item in its top parent's.
fn lanes(rows: &[Value], statuses: &serde_json::Map<String, Value>) -> Value {
    let mut lanes = statuses.clone();
    let parents = parents(rows);
    for child in 0..rows.len() {
        let (from, to) = (rows[child]["status"].as_str().unwrap_or_default(), rows[top(&parents, child).0]["status"].as_str().unwrap_or_default());
        if from != to {
            let count = |lanes: &serde_json::Map<String, Value>, lane: &str| lanes.get(lane).and_then(Value::as_i64).unwrap_or(0);
            lanes.insert(from.to_owned(), json!((count(&lanes, from) - 1).max(0)));
            lanes.insert(to.to_owned(), json!(count(&lanes, to) + 1));
        }
    }
    Value::Object(lanes)
}

/// Gives each of an item's notes its id and number, as a box keeps them: the next of its own
/// sequence, never one a deleted note had.
fn identify_notes(item: &mut Value) {
    let mut next = item["noteSequence"].as_u64().unwrap_or(0);
    let id = item["id"].as_str().unwrap_or_default().to_owned();
    if let Some(notes) = item["notes"].as_array_mut() {
        for note in notes.iter_mut().filter(|note| note.get("id").is_none()) {
            next += 1;
            note["id"] = json!(format!("{id}-note-{next}"));
            note["number"] = json!(next);
        }
    }
    item["noteSequence"] = json!(next);
}

/// An item as a list shows it: without what it says, with how many notes, files and links it has
/// and what may be done to it.
fn summary(item: &Value, today: &str) -> Value {
    let mut said = item.clone();
    // Late: its day is before today, and it's still open (not closed, not deleted).
    if item.get("removed").is_none() && !closed(item["status"].as_str().unwrap_or_default()) && item["due"].as_str().is_some_and(|due| due < today) {
        said["overdue"] = json!(true);
    }
    let count = |field: &str| item[field].as_array().map_or(0, Vec::len);
    said["noteCount"] = json!(count("notes"));
    said["fileCount"] = json!(count("files"));
    said["linkCount"] = json!(count("links"));
    said["can"] = can(item);
    if let Some(last) = item["notes"].as_array().and_then(|notes| notes.last()) {
        let mut last = last.clone();
        last.as_object_mut().map(|last| last.remove("mentions"));
        said["lastNote"] = last;
    }
    if let Some(fields) = said.as_object_mut() {
        for field in ["body", "notes", "events", "files", "links", "handed", "bodyMentions", "itemRelations", "relations", "canLinkItems", "noteSequence", "activity", "finish", "wordsChangeAt"] {
            fields.remove(field);
        }
    }
    // (Nothing on a computer that isn't answering can be seen at work now.)
    if item["computer"]["key"] == json!(STUDIO.0)
        && let Some(sessions) = said["sessions"].as_array_mut()
    {
        for session in sessions {
            session["working"] = json!(false);
        }
    }
    said
}

/// The sample queue's history, including comments by id in the order they were posted.
fn activity(item: &Value) -> Vec<Value> {
    let mut entries = Vec::new();
    let happened = |stamp: &Value, action: &str| {
        let who = if stamp["by"]["user"] == true { "You" } else { stamp["by"]["name"].as_str().unwrap_or("Someone") };
        json!({ "at": stamp["at"], "words": format!("{who} {action}") })
    };
    if item["created"]["at"].is_number() {
        entries.push(happened(&item["created"], "created it"));
    }
    for event in item["events"].as_array().into_iter().flatten() {
        let values = &event["values"];
        let words = match event["kind"].as_str() {
            Some("edited") => match event["fields"][0].as_str() {
                Some("title") => "renamed it".into(),
                Some("body") => "changed the description".into(),
                Some("priority") if values["priority"].is_string() => {
                    let choices = priorities();
                    let Some(choice) = choices.as_array().unwrap().iter().find(|p| p["id"] == values["priority"]) else { continue };
                    format!("set priority to {}", choice["name"].as_str().unwrap())
                }
                Some("assignee") if values["assignee"]["name"].is_string() => format!("assigned it to {}", values["assignee"]["name"].as_str().unwrap()),
                _ => "edited it".into(),
            },
            Some("note-edited") => "edited a comment".into(),
            Some("note-deleted") => "deleted a comment".into(),
            Some("done") => "marked it Done".into(),
            Some("moved") => "moved it".into(),
            _ => continue,
        };
        entries.push(happened(event, &words));
    }
    let notes = item["notes"].as_array().map(Vec::as_slice).unwrap_or_default();
    for note in notes {
        if note["replyTo"].is_number() && notes.iter().any(|parent| parent["at"] == note["replyTo"] && parent["replyTo"].is_null()) {
            continue;
        }
        let replies: Vec<_> = notes.iter().filter(|reply| reply["replyTo"] == note["at"]).map(|reply| &reply["id"]).collect();
        entries.push(json!({ "at": note["at"], "note": note["id"], "replies": replies }));
    }
    entries.sort_by(|a, b| a["at"].as_f64().unwrap_or_default().total_cmp(&b["at"].as_f64().unwrap_or_default()));
    entries
}

/// An item whole. One on a computer that answers is read there (`told: false`); one on a computer
/// that's away is as it last told it, without what only it keeps.
fn whole(item: &Value, today: &str) -> Value {
    let mut said = summary(item, today);
    let away = item["computer"]["key"] == json!(STUDIO.0);
    if item.get("computer").is_some() {
        said["told"] = json!(away);
    }
    if !away {
        for field in ["bodyMentions", "itemRelations", "canLinkItems", "activity", "finish", "wordsChangeAt"] {
            if let Some(value) = item.get(field) { said[field] = value.clone(); }
        }
    }
    for field in ["body", "notes", "events", "files", "links", "handed"] {
        said[field] = if away { if field == "body" { json!("") } else { json!([]) } } else { item[field].clone() };
    }
    if !away && item.get("activity").is_none() {
        said["activity"] = json!(activity(&said));
        if said["can"]["close"] == true && said["status"] != "done" && item.get("finish").is_none() {
            said["finish"] = json!({ "status": "done", "title": "Mark Done" });
        }
    }
    said
}
