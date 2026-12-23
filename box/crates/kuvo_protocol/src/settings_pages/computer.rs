//! A computer's page: what needs you there (what macOS doesn't allow), then what it keeps: how much
//! is free, whether it stays awake while agents work, and whether your other computers may start work
//! on it. Its version and its coding agents' updates are under them.

use serde_json::{Value, json};

use super::storage::{Disk, about, apart};
use super::{file_size, in_words, page as made, titled};

/// Who is at a Mac's screen, as macOS says (the owner of its console).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtScreen {
    /// This account: what Kuvo opens shows on the screen.
    You,
    /// Nobody: the Mac is at its login window.
    Nobody,
    /// Another account: what Kuvo opens stays out of sight, in this account's session.
    Someone,
}

/// What the page is made from: the computer's title as the page names it ("This Mac") and its name,
/// whether the page is asked for on it, its update (`kuvo/update`'s answer; null: not read) and
/// whether it's the setup's main computer, whether coding agents update themselves, its disk (none:
/// not known) and what the worktrees you're done with take there (none: not measured, or not looked at),
/// how it's kept awake (`kuvo/work/settings`; none: not read), whether your other computers may start
/// work there (none: you have no other), and what macOS allows its helper (`kuvo/box/permissions`;
/// none: not read), with who is at the Mac's screen (none: not known) and the permissions whose
/// System Settings pane was opened there just now.
pub struct Computer<'a> {
    pub title: &'a str,
    pub name: &'a str,
    pub here: bool,
    pub update: &'a Value,
    pub main: bool,
    pub agents_update: bool,
    pub disk: Option<Disk>,
    pub done_with: Option<u64>,
    pub work: Option<&'a Value>,
    pub others: Option<Result<bool, ()>>,
    pub permissions: Option<&'a Value>,
    pub screen: Option<AtScreen>,
    pub opened: &'a [String],
    /// What keeps every coding agent from working there; none where one can, or it isn't certain.
    pub idle: Option<NoAgent>,
}

/// No coding agent can work on a computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoAgent {
    SignedOut,
    NotInstalled,
}

/// Whether no agent can work, from its accounts as listed (`kuvo/accounts/catalog?layout=rows`):
/// only where each of them is known not to. One that couldn't be checked may well be signed in.
pub fn no_agent(catalog: &Value) -> Option<NoAgent> {
    let agents = catalog["agents"].as_array().filter(|agents| !agents.is_empty() && catalog["agentsDown"].is_null())?;
    let cant = |row: &Value| matches!(row["state"].as_str(), Some("signedOut" | "ended" | "problem" | "notInstalled"));
    let missing = |row: &Value| row["state"] == "notInstalled";
    let shown = || agents.iter().filter(|row| row["section"] != "addCodingAgent");
    // (OpenCode works with its providers' sign-ins, read only while it runs.)
    let opencode = agents.iter().find(|row| row["id"] == "opencode-agent");
    let providers_known = catalog["engineDown"].is_null() || opencode.is_none_or(missing);
    let providers = catalog["engine"].as_array().map(Vec::as_slice).unwrap_or_default();
    if !providers_known || !shown().all(cant) || !providers.iter().filter(|row| row["id"] != "github-work-queue").all(cant) {
        return None;
    }
    Some(if shown().all(missing) { NoAgent::NotInstalled } else { NoAgent::SignedOut })
}

/// What picking `value` on the row that keeps it awake (`awake`) sets; none for what it doesn't offer.
pub fn awake_given(value: &Value) -> Option<Value> {
    // (A switch, or where the Mac has a battery, one of three.)
    match value.as_bool() {
        Some(on) => Some(json!({ "keepsAwake": on })),
        None => AWAKE.iter().find(|(id, ..)| value == id)
            .map(|(_, _, on, battery)| if *on { json!({ "keepsAwake": on, "awakeOnBattery": battery }) } else { json!({ "keepsAwake": on }) }),
    }
}

/// The page.
pub fn page(computer: &Computer) -> Value {
    let where_ = in_words(computer.title);
    let mut groups = Vec::new();
    let blocked = computer.permissions.map(|permissions| blocked(permissions, computer)).unwrap_or_default();
    if !blocked.is_empty() {
        groups.push(apart("macos", blocked));
    }
    if let Some(idle) = computer.idle {
        let at = if computer.here { "here" } else { "there" };
        let (line, button) = match idle {
            NoAgent::SignedOut => (format!("Sign in to a coding agent {at}."), "Sign In…"),
            NoAgent::NotInstalled => (format!("Install a coding agent {at}."), "Install…"),
        };
        groups.push(apart("agents", vec![json!({ "id": "no-agent", "title": format!("Agents can’t work on {where_} yet"), "line": line,
            "kind": "open", "section": "accounts", "icon": "key", "plainIcon": true, "actions": [{ "id": "open", "title": button }] })]));
    }
    let mut rows = vec![storage(computer)];
    rows.extend(awake(computer.work));
    rows.extend(computer.others.map(others));
    groups.push(apart("computer", rows));
    groups.push(titled("updates", "Updates", vec![version(computer.update, computer.main, &where_), json!({ "id": "agents-update", "title": "Update coding agents automatically", "kind": "switch",
        "value": computer.agents_update, "can": true, "line": "Off: each agent keeps its version until you update it in Accounts. On: agents update themselves as they run." })]));
    made("computer", computer.title, groups)
}

/// How much is free, opening Storage; almost full, what there is to win by it.
fn storage(computer: &Computer) -> Value {
    let mut row = json!({ "id": "storage", "title": "Storage", "kind": "open", "section": "storage" });
    let Some(disk) = &computer.disk else {
        row["line"] = json!("Kuvo couldn’t ask how much is free.");
        return row;
    };
    let free = about(disk.free);
    if disk.almost_full {
        let win = computer.done_with.filter(|bytes| *bytes > 0).map(|bytes| format!(" Worktrees you’re done with take {}.", file_size(bytes))).unwrap_or_default();
        row["line"] = json!(format!("Only {free} free.{win}"));
        row["tone"] = json!("warning");
        row["actions"] = json!([{ "id": "open", "title": "Make Room" }]);
    } else {
        row["line"] = json!(format!("{free} free"));
    }
    row
}

/// The choices of a Mac with a battery, and what each means (`keepsAwake`, `awakeOnBattery`).
pub const AWAKE: [(&str, &str, bool, bool); 3] = [("never", "Off", false, false), ("plugged-in", "When plugged in", true, false), ("always", "Always", true, true)];

/// A Mac's: a switch, or where it has a battery, a choice. Nothing where Kuvo doesn't keep it awake.
pub fn awake(work: Option<&Value>) -> Option<Value> {
    let mut row = json!({ "id": "keep-awake", "title": "Keep awake while agents work", "keywords": ["sleep", "battery"] });
    let Some(work) = work else {
        row["kind"] = json!("status");
        row["value"] = json!("Couldn’t be read");
        row["tone"] = json!("warning");
        return Some(row);
    };
    let on = work["keepsAwake"].as_bool()?;
    row["can"] = json!(true);
    match work["awakeOnBattery"].as_bool() {
        None => {
            row["kind"] = json!("switch");
            row["value"] = json!(on);
        }
        Some(battery) => {
            let now = AWAKE.iter().find(|(_, _, keeps, also)| *keeps == on && (!on || *also == battery)).expect("one of them").0;
            row["kind"] = json!("choice");
            row["value"] = json!(now);
            row["choices"] = AWAKE.iter().map(|(id, title, ..)| json!({ "id": id, "title": title })).collect();
        }
    }
    Some(row)
}

/// Whether your other computers may start work there (an error: it couldn't be read).
pub fn others(may: Result<bool, ()>) -> Value {
    let mut row = json!({ "id": "other-computers", "title": "Your other computers can start work here" });
    match may {
        Ok(may) => {
            row["kind"] = json!("switch");
            row["value"] = json!(may);
            row["can"] = json!(true);
        }
        Err(()) => {
            row["kind"] = json!("status");
            row["value"] = json!("Couldn’t be read");
            row["tone"] = json!("warning");
        }
    }
    row
}

/// Its version, and whether it's updating or can be updated now (from the main computer).
fn version(update: &Value, main: bool, where_: &str) -> Value {
    let title = update["version"].as_str().map_or_else(|| "Kuvo Code".to_owned(), |version| format!("Kuvo Code {version}"));
    let mut row = json!({ "id": "version", "title": title, "kind": "status" });
    if update.is_null() {
        row["line"] = json!("Updates couldn’t be read just now.");
        row["tone"] = json!("warning");
    } else if let Some(updating) = update["updating"].as_str() {
        let checking = updating == "checking";
        row["line"] = json!(if checking { "Looking for a newer version." } else { "Getting the release ready." });
        row["busy"] = json!(if checking { "Checking…" } else { "Updating…" });
    } else if update["setUp"] != true || update["blocked"].is_string() {
        row["line"] = json!(update["blocked"].as_str().map_or_else(|| format!("Updates aren’t set up for {where_} yet."), str::to_owned));
    } else {
        let failed = update["last"]["result"] == "failed";
        row["line"] = json!(update["last"]["message"].as_str().filter(|_| failed).unwrap_or("This computer updates with your setup."));
        row["kind"] = json!(if main { "actions" } else { "status" });
        if let Some(version) = update.get("version") {
            row["value"] = version.clone();
        }
        row["actions"] = if main { json!([{ "id": "update", "title": "Update Now" }]) } else { json!([]) };
    }
    row
}

/// What macOS doesn't allow the helper, and only that, said by what it stops. Its button opens the
/// System Settings pane on that Mac's own screen; with nobody there to see it, the line says where it is.
fn blocked(permissions: &Value, computer: &Computer) -> Vec<Value> {
    let Computer { name, here, screen, opened, .. } = *computer;
    let helper = permissions["name"].as_str().unwrap_or("Kuvo Helper");
    let list = permissions["list"].as_array().filter(|_| permissions["applies"] == true);
    list.into_iter().flatten().filter(|each| each["allowed"] == false).filter_map(|each| {
        let id = each["id"].as_str()?;
        let (title, wanted) = match id {
            "screenRecording" => ("macOS hides the screen from agents", "see the screen"),
            "accessibility" => ("macOS stops agents from clicking and typing", "click and type in apps"),
            "fullDiskAccess" => ("macOS keeps some folders from agents", "open every folder"),
            _ => return None,
        };
        let pane = pane_words(id);
        let there = format!("Do this there or by Screen Sharing: System Settings › Privacy & Security › {pane}.");
        let is_open = opened.iter().any(|each| each == id);
        let line = match screen {
            _ if here && is_open => format!("Turn on {helper} in {pane}. This line goes once you have."),
            _ if here => format!("Allow it if you want agents to {wanted}."),
            Some(AtScreen::You) if is_open => format!("Turn on {helper} in {pane}. System Settings is open on {name}’s screen."),
            Some(AtScreen::You) => format!("Allow it if you want agents to {wanted}."),
            Some(AtScreen::Nobody) => format!("Nobody is signed in at {name}. {there}"),
            Some(AtScreen::Someone) => format!("Someone else is signed in at {name}. {there}"),
            None => there,
        };
        let mut row = json!({ "id": format!("allows-{id}"), "title": title, "line": line, "kind": "status", "icon": "hand", "plainIcon": true });
        if here || screen == Some(AtScreen::You) {
            row["kind"] = json!("actions");
            row["actions"] = json!([{ "id": format!("open-{id}"), "title": if is_open { "Open Again" } else { "Allow…" }, "busyWords": "Opening…" }]);
        }
        Some(row)
    }).collect()
}

/// Nobody is at `name`'s screen to open System Settings on, and how to go on.
pub fn nobody_at(name: &str) -> String {
    format!("Nobody is signed in on {name}’s screen, so System Settings can’t open there yet. Sign in on its screen or through Screen Sharing first.")
}

/// Another account is at `name`'s screen, and how to go on.
pub fn someone_at(name: &str) -> String {
    format!("Another account is using {name}’s screen, so System Settings can’t open there for you. Switch to yours on its screen or through Screen Sharing first.")
}

/// Who is at `name`'s screen couldn't be told, so nothing was opened: where to find the pane for
/// `id` there.
pub fn screen_unknown(name: &str, id: &str) -> String {
    format!("Kuvo couldn’t tell who is signed in on {name}’s screen, so System Settings didn’t open there. Open it there, on its screen or through Screen Sharing, at Privacy & Security › {}.", pane_words(id))
}

/// macOS didn't open the pane for `id` on `name`: where to find it there.
pub fn not_opened(name: &str, id: &str) -> String {
    format!("System Settings couldn’t open on {name}. Open it there, on its screen or through Screen Sharing, at Privacy & Security › {}.", pane_words(id))
}

/// Where in Privacy & Security a permission is, in macOS's words.
fn pane_words(id: &str) -> &'static str {
    match id {
        "screenRecording" => "Screen Recording",
        "accessibility" => "Accessibility",
        _ => "Full Disk Access",
    }
}

/// Something only the person does with a computer, and that no row here offers: what an agent calls
/// it (`row`, `action`), what the person's own button says, and why it isn't an agent's, with where
/// the person does it.
struct Persons {
    row: &'static str,
    action: &'static str,
    title: &'static str,
    button: &'static str,
    why: &'static str,
}

const STOP: Persons = Persons {
    row: "state",
    action: "stop",
    title: "Stop Kuvo",
    button: if cfg!(target_os = "macos") { "Stop Kuvo on this Mac…" } else { "Stop Kuvo" },
    why: if cfg!(target_os = "macos") {
        "Only the person stops Kuvo, as nothing here could start it again: the Kuvo icon in this Mac’s menu bar › Stop Kuvo on this Mac…"
    } else {
        "Only the person stops Kuvo, as nothing here could start it again. Settings has no button for it."
    },
};
const COMPUTERS: Persons = Persons {
    row: "devices",
    action: "add",
    title: "Which computers are connected",
    button: "Add a Computer…",
    why: "Only the person adds or removes computers: Settings › Add a Computer…, or Remove… in the … menu beside a computer’s name.",
};
const REMOVE: Persons = Persons {
    row: "remove-kuvo",
    action: "remove-kuvo",
    title: "Remove Kuvo",
    button: "Remove…",
    why: "Only the person takes Kuvo off a computer: Settings › this computer › Remove… in the … menu beside its name.",
};
const CANCEL: Persons = Persons {
    row: "cancel-sandbox",
    action: "cancel-sandbox",
    title: "Cancel Sandbox",
    button: "Cancel Sandbox…",
    why: "Only the person cancels a computer they pay for: Settings › this computer › Cancel Sandbox… in the … menu beside its name.",
};

/// What only the person does with this computer, as an agent reading its page is told it: the page
/// itself has none of it, being beside its name or off Settings. A `rented` one is cancelled, never
/// removed.
pub fn persons(rented: bool) -> Value {
    let rows = [STOP, COMPUTERS, if rented { CANCEL } else { REMOVE }].map(|each| json!({ "id": each.row, "title": each.title, "line": each.why,
        "kind": "actions", "actions": [{ "id": each.action, "title": each.button }] }));
    titled("persons", "Only the Person Does These", rows.into())
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("keep-awake", None),
    super::marks::asks("other-computers", None),
    super::marks::asks("version", Some("update")),
    super::marks::asks("agents-update", None),
    super::marks::asks("allows-*", Some("open-*")),
    super::marks::never(STOP.row, Some(STOP.action), STOP.why),
    super::marks::never(COMPUTERS.row, None, COMPUTERS.why),
    super::marks::never(COMPUTERS.row, Some("*"), COMPUTERS.why),
    super::marks::never(REMOVE.row, Some(REMOVE.action), REMOVE.why),
    super::marks::never(CANCEL.row, Some(CANCEL.action), CANCEL.why),
];
