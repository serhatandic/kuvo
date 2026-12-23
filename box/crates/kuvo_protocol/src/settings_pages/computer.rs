//! This computer's page: how Kuvo stands on it, its version, whether your devices connect, keeping
//! it awake while agents work, its coding agents' updates, and what macOS allows the program its
//! agents run under.

use serde_json::{Value, json};

use super::{in_words, page as made, titled};

/// Device settings: unread, a Mac’s saved preference (none if unavailable),
/// or a computer you added, which always lets them in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Devices {
    Unread,
    Mac(Option<bool>),
    Added,
}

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
/// whether it's a Mac and the page is asked for on it, whether Kuvo runs there (none: not read)
/// and whether agents are at work (none: not known), its update (`kuvo/update`'s answer; null:
/// not read) and whether it's the setup's main computer, your devices, whether coding agents
/// update themselves, how it's kept awake (`kuvo/work/settings`; none: not read) and what macOS
/// allows its helper (`kuvo/box/permissions`; none: not read). Asked from another computer, who is
/// at the Mac's screen (none: not known) and the permissions whose System Settings pane was opened
/// there just now: the Mac opens a pane on its own screen.
pub struct Computer<'a> {
    pub title: &'a str,
    pub name: &'a str,
    pub mac: bool,
    pub here: bool,
    pub running: Option<bool>,
    pub working: Option<bool>,
    pub update: &'a Value,
    pub main: bool,
    pub devices: Devices,
    pub agents_update: bool,
    pub work: Option<&'a Value>,
    pub permissions: Option<&'a Value>,
    pub screen: Option<AtScreen>,
    pub opened: &'a [String],
}

/// The page.
pub fn page(computer: &Computer) -> Value {
    let Computer { title, name, mac, here, running, working, update, main, devices, agents_update, work, permissions, screen, opened } = *computer;
    let where_ = in_words(title);
    let stops = match working {
        Some(true) => format!("Agents are at work on {where_} now: what they’re doing stops."),
        Some(false) => format!("Nothing is at work on {where_} now."),
        None => format!("What agents are doing on {where_} now stops."),
    };
    let state = match running {
        None => json!({ "id": "state", "title": "Kuvo’s state couldn’t be read", "kind": "status", "tone": "warning" }),
        Some(running) => {
            let line = if !running { "OpenCode isn’t running here. Other coding agents can still work." } else if mac { "Kuvo Helper keeps it running, and starts it at login." } else { "It runs whether or not an app is open." };
            let mut actions = vec![json!({ "id": "restart", "title": "Restart…", "confirm": { "title": format!("Restart Kuvo on {where_}?"), "body": format!("{stops} Kuvo is back in a moment."), "button": "Restart" } })];
            // A Mac's Kuvo, run by Kuvo Helper, stops until it next starts; only on the Mac itself.
            if mac {
                actions.push(if here {
                    json!({ "id": "stop", "title": "Stop Kuvo Here…", "style": "destructive", "confirm": {
                        "title": format!("Stop Kuvo on {where_}?"),
                        "body": format!("{stops} Your other computers and devices can’t reach {where_} until Kuvo Helper starts it again, at your next login. Your sessions, settings and files stay."),
                        "button": "Stop Kuvo" } })
                } else {
                    json!({ "id": "stop", "title": "Stop Kuvo…", "can": {
                        "why": format!("Stopping Kuvo disconnects {name}, so you can only stop it there. Click the Kuvo icon in that Mac’s menu bar and choose “Stop Kuvo on this Mac…”.")
                    } })
                });
            }
            let mut state = json!({ "id": "state", "title": if running { "Running" } else { "Not running" }, "kind": "actions", "value": running, "line": line, "actions": actions });
            if !running {
                state["tone"] = json!("warning");
            }
            state
        }
    };
    let mut groups = vec![titled("computer", "Kuvo Code", vec![state, version(update, main, &where_), devices_row(devices, here, &where_)])];
    // A Mac's box keeps its Mac awake while agents work, unless you turn it off.
    match work {
        Some(work) => {
            if let Some(on) = work["keepsAwake"].as_bool() {
                let line = if work["awakeNow"] == true { "Awake now: agents are at work. The display can still sleep." } else { "Only while agents work. The display can still sleep." };
                let mut rows = vec![json!({ "id": "keep-awake", "title": format!("Keep {where_} awake while agents work"), "line": line, "kind": "switch", "value": on, "can": true })];
                // (A laptop's: on battery too, or only while it's plugged in.)
                if let Some(battery) = work["awakeOnBattery"].as_bool() {
                    let mut also = json!({ "id": "awake-on-battery", "title": "Also on battery", "line": "Off: only while it’s plugged in.", "kind": "switch", "value": battery, "can": true });
                    if !on {
                        also["can"] = json!({ "why": "Keep it awake while agents work first." });
                    }
                    rows.push(also);
                }
                groups.push(titled("awake", "While Agents Work", rows));
            }
        }
        None => groups.push(titled("awake", "While Agents Work", vec![json!({ "id": "keep-awake", "title": "Couldn’t read in time", "kind": "status", "tone": "warning" })])),
    }
    groups.push(titled("agents", "Coding Agents", vec![json!({ "id": "agents-update", "title": "Update coding agents automatically", "kind": "switch", "value": agents_update, "can": true,
        "line": "Off: each agent keeps its version until you update it in Accounts. On: agents update themselves as they run." })]));
    if let Some(permissions) = permissions.filter(|permissions| permissions["applies"] == true) {
        groups.push(allows(permissions, name, here, screen, opened));
    }
    made("computer", title, groups)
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

fn devices_row(devices: Devices, here: bool, where_: &str) -> Value {
    let title = "Let my devices connect";
    let check = if here {
        "Check Computers to see which computers are connected.".to_owned()
    } else {
        format!("Check Computers to see if {where_} is connected.")
    };
    match devices {
        Devices::Unread => json!({ "id": "devices", "title": title, "kind": "status",
            "value": "Couldn’t be read", "tone": "warning", "line": check }),
        Devices::Mac(Some(on)) if here => json!({ "id": "devices", "title": title, "kind": "switch",
            "value": on, "line": format!("This switch shows the last saved setting. {check}"),
            "can": { "why": "You can’t change this setting here." } }),
        Devices::Mac(Some(on)) => json!({ "id": "devices", "title": title, "kind": "status",
            "value": if on { "On when saved" } else { "Off when saved" },
            "line": format!("You can’t change this setting here. {check}") }),
        Devices::Mac(None) => json!({ "id": "devices", "title": title, "kind": "status",
            "value": "Unknown", "line": format!("Kuvo couldn’t read a saved setting. {check}") }),
        Devices::Added => json!({ "id": "devices", "title": title, "kind": "status", "value": "On",
            "line": format!("Your other computers reach {where_}, end to end encrypted. A computer you added always lets them in.") }),
    }
}

/// What macOS allows the helper, as `kuvo/box/permissions` says it. One not allowed opens its
/// System Settings pane: the app on the Mac opens it itself; asked from anywhere else, the Mac
/// opens it on its own screen, and the row says what's left to do there. Where it can't open
/// (nobody or another account at that screen, or who's there isn't known), the row only says
/// "Not allowed", as an allowed one says "Allowed".
fn allows(permissions: &Value, name: &str, here: bool, screen: Option<AtScreen>, opened: &[String]) -> Value {
    let helper = permissions["name"].as_str().unwrap_or("Kuvo Helper");
    let opens = here || screen == Some(AtScreen::You);
    let rows = permissions["list"].as_array().into_iter().flatten().map(|each| {
        let id = each["id"].as_str().unwrap_or_default();
        let line = each["line"].as_str().unwrap_or_default();
        let mut row = json!({ "id": format!("allows-{id}"), "title": each["name"], "line": line, "kind": "status", "value": "Allowed" });
        if each["allowed"] == false && !opens {
            row["value"] = json!("Not allowed");
        } else if each["allowed"] == false {
            row["tone"] = json!("warning");
            row["kind"] = json!("actions");
            row["value"] = json!("Not allowed");
            let not = match id {
                "screenRecording" => "Not allowed. Agents can’t look at the screen.",
                "accessibility" => "Not allowed. Agents can’t click or type in other apps.",
                "fullDiskAccess" => "Not allowed. Agents may be blocked from opening protected files.",
                _ => line,
            };
            row["line"] = json!(if !here && opened.iter().any(|each| each == id) {
                format!("System Settings opened on {name}, at Privacy & Security › {}. Turn on {helper} there, on its screen or through Screen Sharing.", pane_words(id))
            } else {
                not.to_owned()
            });
            row["actions"] = json!([if here {
                json!({ "id": format!("open-{id}"), "title": "Open System Settings", "opens": each["settings"] })
            } else {
                json!({ "id": format!("open-{id}"), "title": "Open System Settings", "busyWords": "Opening System Settings…" })
            }]);
        } else if each["allowed"] != true {
            row["value"] = json!("Not known yet");
            row["line"] = json!(format!("{} {line}", each["unknownLine"].as_str().unwrap_or_default()).trim());
        }
        row
    }).collect();
    let mut card = titled("macos", format!("What macOS Allows {helper}"), rows);
    card["note"] = json!(format!("{helper} is the program your agents run under. Only you allow these, in System Settings."));
    card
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

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("keep-awake", None),
    super::marks::does("awake-on-battery", None),
    super::marks::asks("state", Some("restart")),
    super::marks::never("state", Some("stop"), "Only the person stops Kuvo, as nothing here could start it again: Settings › this computer › Stop Kuvo."),
    super::marks::asks("version", Some("update")),
    super::marks::asks("agents-update", None),
    super::marks::never("devices", None, "Which devices reach this computer is the person’s to change, in Computers."),
    super::marks::asks("allows-*", Some("open-*")),
];
