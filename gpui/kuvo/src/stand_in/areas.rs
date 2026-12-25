//! What the stand-in box says of the app's areas, in a box's own shapes (PROTOCOL.md): your
//! computers; the accounts' limits, each row with its rings and every window its level; and how
//! many things wait on you. As a box does, it counts, levels and picks the rings itself: the app
//! draws what it says.

use serde_json::{Value, json};

use super::{DAY, HOUR, MINUTE};

/// How the stand-in answers for the areas.
#[derive(Clone, Debug, Default)]
pub struct Areas {
    /// Its computers as the website's pictures show them (`StandIn::landing`), in place of the sample's.
    pub landing: Option<Vec<Value>>,
    /// This computer's Kuvo, where it isn't `HERE_KUVO` (it updated under the app).
    pub here_kuvo: Option<String>,
    /// A first run: no bots, chats, other computers or accounts.
    pub empty: bool,
    /// Its computers' Kuvo describes removing Kuvo from them (`remove-kuvo`).
    pub removes_kuvo: bool,
    /// The setup's account (#5112), where the box holds one (`account.plans`).
    pub cloud: Option<super::cloud::Cloud>,
    /// The setup's one update, as the box says it with your computers (`setupUpdate`).
    pub setup_update: Option<Value>,
    /// Messages this computer keeps for one that's away, and whether that one is asleep.
    pub messages_waiting: usize,
    pub asleep: bool,
    pub usage: UsageSample,
    pub first_ring: Option<String>,
    /// What Insights answers, where a test or shot chose.
    pub insights: Option<super::insights::Sample>,
    pub usage_refresh_failed: bool,
    /// The time every moment on its cards is said with, and when that changes (`words`,
    /// `wordsChangeAt`); none: it plays an older box, which sends the moments alone.
    pub usage_words: Option<(String, f64)>,
    /// The resets used (`limits/reset`, confirmed): Codex's card has that many fewer.
    pub resets_used: u32,
    /// The accounts pinned to their agents' rings (`limits/ring-pin`), by agent, and how many
    /// times they've changed (`ringPinsVersion`).
    pub ring_pins: std::collections::BTreeMap<String, String>,
    pub ring_pins_version: u32,
    /// A pin waits for the main computer (202) until it's taken (`StandIn::take_ring_pin`) or
    /// refused (`StandIn::refuse_ring_pin`): those waiting, the oldest first, each with its
    /// operation, and every one's receipt (`data/edits/:operation`).
    pub ring_pin_held: bool,
    pub ring_pins_waiting: Vec<(String, String, Option<String>)>,
    pub ring_pin_receipts: std::collections::BTreeMap<String, Value>,
    /// The next pin is kept as asked, but its answer never arrives.
    pub ring_pin_answer_lost: bool,
    /// Until when the rings' readings hold (`meter.freshUntil`), where the box says.
    pub meters_fresh_until: Option<f64>,
    /// A box before the rings' `meter` and pins (79e6955c34): its rings drawn from `rows[].rings`.
    pub before_meters: bool,
    /// A box before a card's rows and foot came whole (`lines[].name`, `foot`).
    pub before_rows: bool,
    /// How many times the limits were refreshed (`limits/refresh`, a card's ↻).
    pub usage_refreshes: u32,
    /// How many times the app asked for a read on attention (`limits/attention`), answered or not;
    /// `attention_route`: this box has the route (an older one answers 404).
    pub usage_attentions: u32,
    pub attention_route: bool,
    /// The backup row a computer from before backups to another computer were retired says.
    pub backup: Option<BackupSample>,
    pub usage_refresh_delayed: bool,
    pub usage_refresh_pending: bool,
    pub usage_refresh_completed: bool,
    /// Its list of computers can't be read now (503).
    pub computers_down: bool,
    /// What waits on you can't be counted now (503, its saved items not open yet as it starts).
    pub waiting_starting: bool,
    /// The computers it says are away (beside studio-mini, always away), by key.
    pub away: Vec<String>,
    /// Its list of computers has this computer alone (the rest of the sample stays).
    pub computers_alone: bool,
    /// So many more machines listed (a long list).
    pub more_computers: usize,
    /// The computers removed (`DELETE kuvo/computers/<key>`), by key.
    pub removed: Vec<String>,
    /// The computers being reached again (`POST kuvo/computers/<key>/connect`), by key.
    pub reaching: Vec<String>,
    /// Why it adds no computers (`can: false`), in its words; none: it does.
    pub add_cannot: Option<String>,
    /// Its tries at adding, setting up again and uninstalling (`kuvo/computers/add`), newest first.
    pub tries: Vec<Value>,
    /// The machines it added over SSH, by the address each was added under.
    pub added: Vec<String>,
    /// How many tries it has begun (their ids).
    pub tried: usize,
    /// What renaming or removing says instead of doing it, as a box that can't ask the computer
    /// writing its record says (`503`).
    pub manage_refused: Option<String>,
    /// The old Kuvo Code app is open on the Mac that writes your machines' records: removing waits.
    pub old_app: bool,
    /// It isn't a Mac's own box, which Kuvo Helper runs and draws in the menu bar (`kuvo/box/at-work`'s `applies`).
    pub no_menu_bar: bool,
    /// How many of the Work Queue's items need you (`kuvo/waiting`).
    pub queue_needs: usize,
    /// The machines whose Kuvo it brings up to date (`computers.update`), by key: how that stands
    /// (`waiting`, `updating`, `failed`), whether it has waited long, and how many sessions are at
    /// work there (Update Now asks first while any are).
    pub updates: Vec<Updating>,
    /// The setup's update to its accepted release (`fleetUpdate`, `update.fleet`): its summary,
    /// and each computer's progress by key (one not given reports none, as an older Kuvo).
    pub fleet: Option<Value>,
    pub fleet_rows: Vec<(String, Value)>,
    /// The release its app carries, waiting for it (`computers.update.here`): its own row says how
    /// that stands, with Update Now.
    pub here_update: Option<Updating>,
    pub here_update_words: Option<(String, String)>,
    /// The machines it offers to set up again over SSH (Set Up Again) without bringing them up to
    /// date itself, by key.
    pub set_up_again: Vec<String>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// The older machines it didn't set up over SSH, by key: it says to set each up over SSH from
    /// here (`add`).
    pub to_set_up: Vec<String>,
    /// The computers it lists as Macs (`kind: mac`), by key.
    pub as_macs: Vec<String>,
    /// The SSH destination each computer is listed at (`id`), by key, where the sample has another.
    pub ids: Vec<(String, String)>,
    /// Override `system` strings for computers, by key (`None` removes `system`).
    pub systems: Vec<(String, Option<String>)>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// The older computers it can't bring up itself, by key, with why in its words (no action).
    pub cant_bring_up: Vec<(String, String)>,
    /// An empty box that lists your computers all the same (another computer's, in a test).
    pub lists_yours: bool,
    /// Your setup, where the stand-in is in one (`kuvo/setup`): its main computer by key, and its
    /// epoch; its computers are those listed.
    pub roles: Option<Roles>,
    /// What Try Again for a computer is refused with (`409`), as a box whose release moved on says.
    pub retry_refused: Option<String>,
    /// What renaming named each computer, by key.
    pub renamed: Vec<(String, String)>,
    /// Fields the box says of a computer's row, by key, over the sample's.
    pub row_says: Vec<(String, Value)>,
    /// The machines still joining (`joining`), as the box lists them.
    pub joining: Vec<Value>,
    /// The setup code it last made (`kuvo/computers/add/code`): the code and when it ends (ms).
    pub setup_code: Option<(String, f64)>,
    /// How many setup codes it made.
    pub setup_codes: usize,
    pub desktop_join: Option<Value>,
    pub legacy_setup_codes: bool,
    /// Who used a code, and that code's ticket.
    pub setup_applicant: Option<(String, String)>,
    /// Its request hasn't come yet.
    pub setup_request_waits: bool,
    /// The relay isn't reached: no code, and nothing about one.
    pub relay_away: bool,
    /// Why it refuses to make a setup code, in its words; none: it does.
    pub setup_code_refusal: Option<String>,
}

/// Who leads the stand-in's setup.
#[derive(Clone, Debug)]
pub struct Roles {
    pub primary: String,
    pub epoch: u64,
}

/// What a box answering leadership, renaming and removal adds to its `features`.
const MANAGES: [&str; 3] = ["setup", "setup.shared-saves", "computers.removal"];

/// Your setup and what changes who leads it, and removing a computer from it, as a box answers
/// them (`kuvo/setup`, `kuvo/computers/<key>/unlink…`): its answer, and
/// whether the list of computers changed. None where the stand-in isn't in a setup (removing
/// answers in any).
pub fn setup(areas: &mut Areas, method: &str, route: &str) -> Option<((u16, Value), bool)> {
    let led = areas.roles.clone();
    let keys: Vec<Value> = listed(areas).into_iter().collect();
    match (method, route) {
        ("GET", "kuvo/setup") => {
            let roles = led?;
            let computers: Vec<Value> = keys.iter().map(|computer| json!({ "key": computer["key"], "name": computer["name"], "kind": computer["kind"], "role": if computer["key"] == json!(roles.primary) { "primary" } else { "member" }, "app": computer["kind"] == json!("mac") })).collect();
            let primary = keys.iter().find(|computer| computer["key"] == json!(roles.primary)).map(|computer| json!({ "key": computer["key"], "name": computer["name"], "kind": computer["kind"] }));
            let view = json!({ "setup": "setup_stand_in", "epoch": roles.epoch, "primary": primary, "you": { "key": "key_stand_in", "role": if roles.primary == "key_stand_in" { "primary" } else { "member" } }, "computers": computers, "startsFromOthers": { "value": null, "default": "off" }, "heldBy": [], "welcomed": true });
            Some(((200, view), false))
        }
        ("POST", _) => {
            let rest = route.strip_prefix("kuvo/computers/")?;
            let (key, wipe) = match (rest.strip_suffix("/unlink-and-wipe"), rest.strip_suffix("/unlink")) {
                (Some(key), _) => (key, true),
                (None, Some(key)) => (key, false),
                _ => return None,
            };
            let computer = keys.iter().find(|computer| computer["key"] == json!(key)).cloned()?;
            if let Some(refused) = areas.manage_refused.clone() {
                return Some(((503, json!({ "message": refused })), false));
            }
            let here = computer["here"] == json!(true);
            // (The main computer of more: its role goes to another first, as the box does.)
            if led.is_some_and(|roles| key == roles.primary) && let Some(next) = keys.iter().find(|other| other["key"] != json!(key)) {
                let roles = areas.roles.as_mut()?;
                roles.primary = next["key"].as_str().unwrap_or_default().to_owned();
                roles.epoch += 1;
                let message = format!("{} is becoming the main computer. Then {} is {}.", next["name"].as_str().unwrap_or_default(), computer["name"].as_str().unwrap_or_default(), if wipe { "unlinked and wiped" } else { "unlinked" });
                return Some(((202, json!({ "primary": roles.primary, "epoch": roles.epoch, "unlinking": true, "message": message, "removal": { "state": "handing-over", "accessRemoved": false } })), true));
            }
            let state = match (wipe, computer["reach"].as_str()) {
                (false, _) => "unlinked",
                (true, Some("away")) => "wipe-pending",
                (true, _) => "wiped",
            };
            let mut said = json!({ "removal": { "operation": "rm_stand_in", "state": state, "accessRemoved": true } });
            if here && wipe {
                said["offer"] = json!("reinstall-local");
            }
            areas.removed.push(key.to_owned());
            Some(((200, said), true))
        }
        _ => None,
    }
}

/// How a computer from before backups to another computer were retired says its backup row
/// (`kuvo/box/backups/status`, as released boxes still answer it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupSample {
    /// The last try failed: Try Again.
    Failed,
}

/// Its backup row, as a released box words it.
fn backup_row(sample: BackupSample) -> Value {
    match sample {
        BackupSample::Failed => json!({ "tone": "warning", "words": [{ "text": "Backup failed · disk full" }], "action": { "id": "now", "label": "Try Again" } }),
    }
}

/// Usage responses drawn by the screenshot harness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageSample {
    #[default]
    Default,
    Many,
    One,
    UnmeasuredClaude,
    Failed,
    Stale,
    /// The website's pictures (kuvo.run): four plans, one ring each, Claude's two plans behind one,
    /// Max nearly used up and Pro with room.
    Landing,
    /// The same, Max's 5-hour used up until it resets at 15:11.
    LandingOut,
    /// The box's cards and rings (#952): Claude's two accounts behind one ring (Max active, $20 used up), Codex with two resets, and 20 Antigravity accounts behind one ring.
    Cards,
    /// The same with four Antigravity accounts, Claude before its first reading, and Codex with no reset.
    CardsFew,
    /// One Antigravity account last read three hours ago (not running here since): its last numbers, as of then.
    CardsAsOf,
    /// One Antigravity account just read by a ↻ while it wasn't running (#5305), with the numbers
    /// the Mac mini's ↻ read on Dec 9: Gemini's week nearly used, Claude and GPT's barely.
    CardsRead,
    /// Only Claude and GPT Weekly came back on refresh.
    CardsMixed,
    /// The Cards sample with each ring's own state (#5803): Antigravity's readings three hours old,
    /// Claude's and Codex's current.
    CardsOneOld,
    /// The Cards sample where the box says other than this app would guess: Max's closed row shows
    /// its week, the foot names only $20's 5-hour, and $20's sign-in has expired (Sign In).
    CardsSaid,
    /// Claude's three plans behind one ring (#5916): Max on mini-local with its week used up, Max
    /// on serhat-mbp with weekly usage, and Max 20x on devbox not read yet.
    CardsPlans,
    CardsUnread,
    /// The Cards sample where one of Antigravity's plans, Research, has far more to show than the
    /// rest: four limits, and a reset to use.
    CardsTall,
    /// The CardsTall sample with Lab 30, far down Antigravity's list, pinned to its ring.
    CardsRingLow,
    /// Claude's Max account with its 5-hour window started over, its week 57% left, and a model's
    /// weekly limit (Fable · Weekly) at 100% left.
    CardsFable,
    /// A card for each agent, every kind of limit (#6321): Claude Code's 5-hour, week and Fable's
    /// week; Codex's month, its 5-hour read longer ago than its whole window (`unread`); OpenCode
    /// Go's 5-hour, week and month; Grok Build's month; Antigravity's Gemini 5-hour read 40 minutes ago
    /// beside its current week.
    CardsEveryKind,
    /// One of a card's states (`usage_rows::CASES`).
    Case(&'static str),
}

/// A machine whose Kuvo the stand-in brings up to date (`computers.update`).
#[derive(Clone, Debug)]
pub struct Updating {
    pub key: String,
    pub state: &'static str,
    pub long: bool,
    pub working: usize,
}

/// What the stand-in says of bringing `name`'s Kuvo up to date, and Update Now where it offers it,
/// in the words a box that does it says.
fn update_said(updating: &Updating, name: &str) -> (Value, Option<Value>) {
    let at_work = match updating.working {
        0 => None,
        1 => Some("1 session is".to_owned()),
        count => Some(format!("{count} sessions are")),
    };
    // (What's true now, and the next step, as the box says them.)
    let (title, detail) = match (updating.state, updating.long) {
        ("updating", _) => (format!("Updating Kuvo on {name}…"), String::new()),
        ("failed", _) => (format!("Couldn’t reach {name}"), "Make sure it’s on and connected, then Try Again. Kuvo also tries again by itself later.".to_owned()),
        (_, true) => (format!("Kuvo on {name} hasn’t been free for a day"), "It updates once nothing’s at work there, or now with Update Now.".to_owned()),
        _ if updating.working == 0 => (format!("Kuvo on {name} updates in a moment"), String::new()),
        _ => (format!("Kuvo on {name} updates once nothing’s at work there"), "Or now with Update Now: what’s at work there keeps going.".to_owned()),
    };
    let mut update = json!({ "state": updating.state, "title": title, "detail": detail });
    if updating.long {
        update["long"] = json!(true);
    }
    let action = (updating.state != "updating").then(|| {
        let mut action = json!({ "id": "update", "label": if updating.state == "failed" { "Try Again" } else { "Update Now" } });
        if let Some(at_work) = at_work {
            action["confirm"] = json!({ "title": format!("Update Kuvo on {name} now?"), "message": format!("{at_work} at work on {name}. They keep going, but {name} may be out of reach for a moment as Kuvo there restarts."), "label": "Update Now" });
        }
        action
    });
    (update, action)
}

/// Its answer to `method route`, if it's one of the areas' routes. `needing`: how many of its
/// sessions "Needs you" lists.
pub fn answer(areas: &Areas, method: &str, route: &str, now: f64, needing: usize, bots_asking: usize) -> Option<(u16, Value)> {
    let attention = (method, route) == ("POST", "kuvo/agents/api/kuvo/limits/attention");
    if attention && !areas.attention_route {
        return Some((404, json!({ "message": "Not found." })));
    }
    let refresh = (method, route) == ("POST", "kuvo/agents/api/kuvo/limits/refresh") || attention;
    if refresh && areas.usage_refresh_failed {
        return Some((503, json!({ "message": "Usage could not be refreshed." })));
    }
    if method != "GET" && !refresh {
        return None;
    }
    if matches!(route, "kuvo/waiting" | "kuvo/setup/waiting/counts") && areas.waiting_starting {
        return Some((503, json!({ "message": "The Work Queue is still starting." })));
    }
    if route == "kuvo/computers" && areas.computers_down {
        return Some((503, json!({ "message": "Kuvo on this computer isn’t answering." })));
    }
    let answer = match route {
        "kuvo/computers" => {
            let mut list = json!({ "computers": said_more(listed(areas), areas, now) });
            if let Some(update) = &areas.setup_update {
                list["setupUpdate"] = update.clone();
            }
            if let Some(summary) = &areas.fleet {
                list["fleetUpdate"] = summary.clone();
            }
            if !areas.joining.is_empty() {
                list["joining"] = json!(areas.joining);
            }
            list
        }
        "kuvo/agents/api/kuvo/limits" | "kuvo/agents/api/kuvo/limits/refresh" | "kuvo/agents/api/kuvo/limits/attention" => {
            let (rows, rail) = match areas.usage {
                _ if areas.empty => (Vec::new(), json!([])),
                UsageSample::Cards | UsageSample::CardsFew | UsageSample::CardsAsOf | UsageSample::CardsRead | UsageSample::CardsMixed | UsageSample::CardsSaid | UsageSample::CardsPlans | UsageSample::CardsUnread | UsageSample::CardsTall | UsageSample::CardsRingLow | UsageSample::CardsOneOld | UsageSample::CardsFable | UsageSample::CardsEveryKind | UsageSample::Landing | UsageSample::LandingOut => {
                    let (mut rows, mut rail) = carded(now, areas.usage, areas.resets_used);
                    updated(&mut rows, &mut rail);
                    if !areas.before_rows {
                        super::usage_rows::said(&mut rows, &mut rail);
                    }
                    ringed(&mut rows, &mut rail, areas);
                    (rows, rail)
                }
                UsageSample::Case(case) => {
                    let (mut rows, mut rail) = super::usage_rows::case(case, now);
                    ringed(&mut rows, &mut rail, areas);
                    (rows, rail)
                }
                sample => {
                    let mut rows = accounts(now, sample);
                    let mut rail = Vec::new();
                    for row in &mut rows {
                        let id = &row["id"];
                        if row["ended"] != true && row["boxes"].as_array().is_some_and(|boxes| boxes.iter().any(|b| b["here"] == true)) {
                            rail.push(json!({ "key": id, "rows": [id], "ring": id, "selected": id, "title": row["title"] }));
                        }
                        row["card"] = json!({ "title": row["title"], "name": row["title"] });
                    }
                    (rows, json!(rail))
                }
            };
            let updated = rows.iter().filter_map(|row| row["usage"]["updatedAt"].as_f64()).max_by(f64::total_cmp);
            let mut data = json!({ "accounts": [], "services": ["claude", "codex", "copilot", "cursor", "openrouter"],
                "rows": rows, "usageUpdatedAt": updated, "refreshPending": areas.usage_refresh_pending,
                "refreshCompletedAt": areas.usage_refresh_completed.then_some(now) });
            data["rail"] = rail;
            if let Some(first) = &areas.first_ring {
                data["rail"].as_array_mut().unwrap().sort_by_key(|item| item["key"] != *first);
            }
            data["ringPinsVersion"] = json!(format!("pins-{}", areas.ring_pins_version));
            if let Some((time, changes_at)) = &areas.usage_words {
                say_moments(&mut data, time, *changes_at);
                data["wordsChangeAt"] = json!(changes_at);
            }
            json!({ "data": data })
        }
        "kuvo/box/backups/status" => match areas.backup {
            Some(sample) => json!({ "enabled": true, "destinationKind": "computer", "destinationAvailable": true, "attention": sample == BackupSample::Failed, "row": backup_row(sample) }),
            None => return None,
        },
        "kuvo/waiting" => json!({ "sessions": needing, "bots": bots_asking, "queue": areas.queue_needs }),
        "kuvo/box/at-work" => json!({ "applies": !areas.no_menu_bar, "working": 0, "sessions": [], "asking": [], "waiting": { "sessions": needing, "bots": bots_asking, "queue": areas.queue_needs }, "background": 0, "busy": false, "rings": [] }),
        _ => return None,
    };
    Some((200, answer))
}

/// What a session waiting on you asks, as the box words it: its kind, and a few words written to
/// follow a name.
pub fn asks_of(session: &str) -> Value {
    let (kind, summary) = match session {
        "ses_limits" => ("permission", "asks to run a command"),
        "ses_cms" => ("question", "has a question for you"),
        _ => ("other", "waits on you"),
    };
    json!({ "kind": kind, "summary": summary })
}

/// What renaming, removing or reaching one of your computers again comes to, as a box answers it:
/// done, and the list changed (`true`); `None` for a route that isn't one of these.
pub fn manage(areas: &mut Areas, method: &str, route: &str, body: &Value) -> Option<((u16, Value), bool)> {
    let rest = route.strip_prefix("kuvo/computers/")?;
    let (key, connect) = match rest.strip_suffix("/connect") {
        Some(key) => (key, true),
        None => (rest, false),
    };
    if key == "events" || key.contains('/') {
        return None;
    }
    if connect && method == "POST"
        && areas.cloud.as_ref().is_some_and(|cloud| cloud.sandboxes.iter().any(|r| r.key.as_deref() == Some(key) && r.said.get("standby").is_some()))
    {
        if let Some(message) = areas.manage_refused.take() {
            return Some(((503, json!({"message":message})), false));
        }
        return Some(((202, json!({})), false));
    }
    let Some(computer) = listed(areas).into_iter().find(|computer| computer["key"] == json!(key)) else { return Some(((404, json!({ "message": "That isn't one of your computers." })), false)) };
    let offers = |id: &str| computer["actions"].as_array().is_some_and(|actions| actions.iter().any(|action| action["id"] == json!(id)));
    let wanted = match (method, connect) {
        ("POST", true) => "connect",
        ("DELETE", false) => "remove",
        ("PATCH", false) => "rename",
        _ => return Some(((405, json!({ "message": if connect { "Only POST." } else { "Rename (PATCH) or remove (DELETE)." } })), false)),
    };
    let waits = computer["actions"].as_array().and_then(|actions| actions.iter().find(|action| action["id"] == json!(wanted))).and_then(|action| action["why"].as_str().map(str::to_owned));
    if let Some(why) = waits {
        return Some(((409, json!({ "message": why })), false));
    }
    if !offers(wanted) {
        return Some(((409, json!({ "message": format!("{} can’t be {} from here.", computer["name"].as_str().unwrap_or_default(), if wanted == "connect" { "connected to" } else { wanted }) })), false));
    }
    if let Some(refused) = areas.manage_refused.clone().filter(|_| wanted != "connect") {
        return Some(((503, json!({ "message": refused })), false));
    }
    match wanted {
        "connect" => {
            areas.reaching.push(key.to_owned());
            Some(((202, json!({})), true))
        }
        "remove" => {
            areas.removed.push(key.to_owned());
            Some(((200, json!({})), true))
        }
        _ => {
            areas.renamed.retain(|(renamed, _)| renamed != key);
            let name = body["name"].as_str().map(str::trim).filter(|name| !name.is_empty()).unwrap_or(computer["name"].as_str().unwrap_or_default()).to_owned();
            areas.renamed.push((key.to_owned(), name.clone()));
            Some(((200, json!({ "name": name })), true))
        }
    }
}

/// The hosts in its `~/.ssh/config`, as Add a Machine suggests them.
const SSH_HOSTS: [&str; 3] = ["mac-mini", "gpu-box", "build.internal"];

fn step(id: &str, title: &str, state: &str) -> Value {
    json!({ "id": id, "title": title, "state": state })
}

/// A try's steps for adding, the first `done` of them done and the next `now` (none: all waiting after).
fn add_steps(done: usize, now: Option<Value>) -> Vec<Value> {
    let titles = [("checking", "Checking it"), ("files", "Copying Kuvo Code"), ("engine", "Copying the engine"), ("starting", "Starting Kuvo Code there"), ("seeding", "Copying your keys and sign-ins"), ("joining", "Adding it to your computers")];
    titles.iter().enumerate().map(|(ix, (id, title))| if ix < done { step(id, title, "done") } else if ix == done { now.clone().unwrap_or_else(|| step(id, title, "waiting")) } else { step(id, title, "waiting") }).collect()
}

/// What adding a computer over SSH comes to, as a box answers it (`kuvo/computers/add…`,
/// `kuvo/computers/<key>/setup` and `/uninstall`): its answer, and whether the list of computers
/// changed. An unknown host is asked about; Trust goes on to the engine's copy, where it waits
/// for `adding_goes_on`; a host named `nowhere…` can't be reached.
pub fn adding(areas: &mut Areas, method: &str, route: &str, body: &Value, now: f64) -> Option<((u16, Value), bool)> {
    if route == "kuvo/computers/join" && method == "POST" {
        let ready = json!({"state":"ready","name":"Workshop"});
        match body["action"].as_str() {
            Some("reset") => areas.desktop_join = None,
            // (Written any way, as the box takes it.)
            Some("request") if body["code"].as_str().is_some_and(|code| code.replace('-', "").eq_ignore_ascii_case("K7QF2MXDAB2G")) => {
                areas.desktop_join = Some(json!({"state":"waiting","name":"Workshop","number":"583 924"}));
            }
            Some("request") => return Some(((200,json!({"state":"invalid","name":"Workshop"})),false)),
            _ => {}
        }
        return Some(((200,areas.desktop_join.clone().unwrap_or(ready)),false));
    }
    let said = |areas: &Areas| {
        let hosts: Vec<&str> = if areas.add_cannot.is_some() { Vec::new() } else { SSH_HOSTS.iter().copied().filter(|host| !areas.added.iter().any(|added| added == host)).collect() };
        let mut said = json!({ "can": areas.add_cannot.is_none(), "hosts": hosts, "tries": areas.tries });
        if let Some(why) = &areas.add_cannot {
            said["why"] = json!(why);
        }
        said
    };
    let rest = route.strip_prefix("kuvo/computers/")?;
    if let Some(key) = rest.strip_suffix("/update") {
        let Some(updating) = areas.updates.iter_mut().find(|updating| updating.key == key) else {
            return Some(((404, json!({ "message": "That isn’t a computer this one set up over SSH." })), false));
        };
        updating.state = "updating";
        updating.long = false;
        areas.tried += 1;
        let tried = json!({ "id": format!("add_{}", areas.tried), "kind": "update", "destination": key, "name": key, "state": "working", "title": "Updating Kuvo…", "steps": add_steps(1, None) });
        areas.tries.insert(0, tried.clone());
        return Some(((202, json!({ "try": tried })), true));
    }
    if let Some(key) = rest.strip_suffix("/setup").filter(|key| areas.set_up_again.iter().any(|again| again == key)) {
        let destination = key.strip_prefix("key_").unwrap_or(key).to_owned();
        areas.tried += 1;
        let tried = json!({ "id": format!("add_{}", areas.tried), "kind": "setup", "destination": destination, "name": destination, "state": "working", "title": "Setting it up again…", "steps": add_steps(1, None) });
        areas.tries.insert(0, tried.clone());
        return Some(((202, json!({ "try": tried })), true));
    }
    if let Some(key) = rest.strip_suffix("/setup").or_else(|| rest.strip_suffix("/uninstall")) {
        let uninstall = rest.ends_with("/uninstall");
        let Some(name) = key.strip_prefix("key_added_").filter(|name| areas.added.iter().any(|added| added == name)).map(str::to_owned) else {
            return Some(((404, json!({ "message": "That isn’t a computer this one set up over SSH." })), false));
        };
        areas.tried += 1;
        let tried = if uninstall {
            areas.added.retain(|added| *added != name);
            json!({ "id": format!("add_{}", areas.tried), "kind": "uninstall", "destination": name, "name": name, "state": "done", "title": format!("{name} no longer has Kuvo Code running"),
                "steps": [step("checking", "Reaching it", "done"), step("removing", "Stopping and removing Kuvo Code", "done"), step("forgetting", "Taking it off your computers", "done")] })
        } else {
            let mut steps = add_steps(3, Some(json!({ "id": "starting", "title": "Restarting Kuvo Code there", "state": "now" })));
            steps[1]["detail"] = json!("It has them already");
            steps[2]["detail"] = json!("It has it already");
            json!({ "id": format!("add_{}", areas.tried), "kind": "setup", "destination": name, "name": name, "state": "working", "title": format!("Setting up {name}…"), "steps": steps })
        };
        areas.tries.insert(0, tried.clone());
        return Some(((202, json!({ "try": tried })), uninstall));
    }
    let rest = rest.strip_prefix("add")?;
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    let rest = rest.trim_start_matches('/');
    if rest.is_empty() {
        if method == "GET" {
            return Some(((200, said(areas)), false));
        }
        if let Some(why) = &areas.add_cannot {
            return Some(((409, json!({ "message": why })), false));
        }
        let destination = body["destination"].as_str().unwrap_or_default().trim().to_owned();
        if destination.is_empty() || destination.starts_with('-') || destination.contains([':', '/', ' ']) {
            return Some(((400, json!({ "message": "Give a host name, or user@host. For a port or an IPv6 address, add a Host for the machine to ~/.ssh/config and give its name." })), false));
        }
        areas.tried += 1;
        let id = format!("add_{}", areas.tried);
        let tried = if destination.starts_with("nowhere") {
            json!({ "id": id, "kind": "add", "destination": destination, "name": destination, "state": "failed", "title": format!("Couldn’t add {destination}"),
                "steps": add_steps(0, Some(step("checking", "Checking it", "failed"))),
                "failure": { "title": format!("Couldn’t add {destination}"), "message": format!("Couldn’t reach {destination}. ssh: Could not resolve hostname {destination}: nodename nor servname provided, or not known."), "again": true } })
        } else {
            json!({ "id": id, "kind": "add", "destination": destination, "name": destination, "state": "asking", "title": format!("Adding {destination}…"),
                "steps": add_steps(0, Some(json!({ "id": "checking", "title": "Checking it", "state": "now", "detail": format!("Connecting to {destination}") }))),
                "question": { "id": "hostKey", "at": areas.tried, "title": format!("Is this {destination}?"),
                    "message": format!("{} hasn’t connected to {destination} before. Trust it only if this fingerprint is {destination}’s own: its host’s console shows it, or ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub run on {destination}.", super::NAME),
                    "facts": [{ "label": "Address", "value": destination }, { "label": "Fingerprint (ED25519)", "value": "SHA256:Vq0bYJx3mD2Wc7PpN1tKfUo9sLhGe5RaZi8XwCnEyTM", "code": true }],
                    "answers": [{ "id": "cancel", "label": "Cancel", "kind": "plain" }, { "id": "trust", "label": "Trust", "kind": "primary" }] } })
        };
        // (One try a destination: a new one takes the place of what's over.)
        areas.tries.retain(|each| each["destination"] != json!(destination));
        areas.tries.insert(0, tried.clone());
        return Some(((202, json!({ "try": tried })), false));
    }
    if rest == "events" {
        return Some(((200, said(areas)), false));
    }
    if rest == "code" {
        if method != "POST" {
            return None;
        }
        if areas.relay_away {
            return Some(((503, json!({ "message": "The relay can’t be reached." })), false));
        }
        if let Some(why) = areas.setup_code_refusal.clone().or_else(|| areas.add_cannot.clone()) {
            return Some(((409, json!({ "message": why })), false));
        }
        areas.setup_codes += 1;
        let code = if body["short"] == true && !areas.legacy_setup_codes {
            ["K7QF-2MXD-AB2G", "K7QF-2MXD-AB3U", "K7QF-2MXD-AB47"][(areas.setup_codes - 1) % 3].to_owned()
        } else {
            format!("kuvo-add-1.stand-in-code-{}", areas.setup_codes)
        };
        let expires = now + 15.0 * MINUTE;
        areas.setup_code = Some((code.clone(), expires));
        let mut answer = json!({ "code": code, "expires": expires });
        if body["short"] == true && !areas.legacy_setup_codes {
            answer["ticket"] = json!(format!("private-ticket-{}", areas.setup_codes));
        }
        return Some(((201, answer), false));
    }
    if rest == "pairing" && method == "POST" {
        if areas.relay_away {
            return Some(((503, json!({ "message": "The relay can’t be reached. Try again." })), false));
        }
        let applicant = areas.setup_applicant.as_ref().filter(|(_, ticket)| !areas.setup_request_waits && body["ticket"] == json!(ticket)).map(|(name, _)| name);
        let answer = match (body["action"].as_str(), applicant) {
            (Some("poll"), None) => json!({"state":"waiting"}),
            (Some("poll"), Some(name)) => json!({"state":"request","request":"exact-request","name":name,"system":"Linux","source":"203.0.113.8","number":"583 924"}),
            (Some("approve"), Some(name)) if body["request"] == "exact-request" => json!({"state":"approved","name":name,"key":format!("key_added_{name}")}),
            (Some("deny"), Some(_)) if body["request"] == "exact-request" => json!({"state":"denied"}),
            _ => return Some(((409,json!({"message":"This request has ended."})),false)),
        };
        if answer["state"] == "approved" || answer["state"] == "denied" {
            areas.setup_applicant = None;
        }
        return Some(((200,answer),false));
    }
    let (id, answering) = match rest.strip_suffix("/answer") {
        Some(id) => (id, true),
        None => (rest, false),
    };
    let Some(at) = areas.tries.iter().position(|each| each["id"] == json!(id)) else { return Some(((404, json!({ "message": "There’s no such try." })), false)) };
    if !answering {
        areas.tries.remove(at);
        return Some(((200, json!({})), false));
    }
    if areas.tries[at]["state"] != json!("asking") {
        return Some(((409, json!({ "message": "It isn’t asking that now." })), false));
    }
    // (An answer names the ask it's for: one that doesn't, or names another, isn't taken.)
    if body.get("at") != Some(&areas.tries[at_ix(&areas.tries, id)]["question"]["at"]) {
        return Some(((409, json!({ "message": "It isn’t asking that now." })), false));
    }
    if body["answer"] != json!("trust") {
        // (The whole try, as it stops.)
        let mut stopping = areas.tries.remove(at);
        stopping.as_object_mut().expect("a try").remove("question");
        stopping["state"] = json!("stopping");
        stopping["title"] = json!("Stopping…");
        return Some(((200, json!({ "try": stopping })), false));
    }
    let tried = &mut areas.tries[at];
    tried.as_object_mut().expect("a try").remove("question");
    tried["state"] = json!("working");
    let mut steps = add_steps(2, Some(json!({ "id": "engine", "title": "Copying the engine", "state": "now", "detail": "41 of 98 MB", "sent": 41_000_000u64, "total": 98_000_000u64 })));
    steps[0]["detail"] = tried["steps"][0]["detail"].clone();
    tried["steps"] = json!(steps);
    Some(((200, json!({ "try": tried })), false))
}

fn at_ix(tries: &[Value], id: &str) -> usize {
    tries.iter().position(|each| each["id"] == json!(id)).unwrap_or_default()
}

/// The tries under way come to their end: one being added is one of your computers, one being set
/// up again is. True when the list of computers changed.
pub fn adding_goes_on(areas: &mut Areas) -> bool {
    let mut changed = false;
    for tried in areas.tries.iter_mut().filter(|each| each["state"] == json!("working")) {
        let name = tried["name"].as_str().unwrap_or_default().to_owned();
        let again = tried["kind"] == json!("setup");
        for step in tried["steps"].as_array_mut().into_iter().flatten() {
            step["state"] = json!("done");
            if step["id"] == json!("seeding") {
                step["detail"] = json!(if again { "It keeps its own".to_owned() } else { format!("Copied 3 keys and 2 accounts. One sign-in renews itself, so sign in to it on {name}.") });
            }
            if let Some(step) = step.as_object_mut() {
                step.remove("sent");
                step.remove("total");
            }
        }
        tried["state"] = json!("done");
        tried["title"] = json!(if again { format!("{name} is set up again") } else { format!("{name} is one of your computers") });
        tried["computer"] = json!({ "key": format!("key_added_{name}"), "name": name });
        if !again && !areas.added.contains(&name) {
            areas.added.push(name);
            changed = true;
        }
    }
    changed
}

/// The computers as listed now: those removed gone, those being reached again so.
fn reach_titles() -> Value {
    json!({ "connecting": "Connecting…", "held": "Needs an update", "away": "Offline",
        "notPaired": "Hasn’t taken this app yet",
        "unreached": "Can’t be reached from this app" })
}

fn listed(areas: &Areas) -> Vec<Value> {
    let added = areas.added.iter().map(|name| {
        let busy = areas.tries.iter().any(|each| each["destination"] == json!(name) && each["state"] == json!("working"));
        let mut setup = json!({ "id": "setup", "label": "Set Up Again" });
        if busy {
            setup["why"] = json!("It’s being set up now.");
        }
        json!({ "key": format!("key_added_{name}"), "name": name, "kind": "machine", "id": name, "reach": "connected", "version": "0.8.0", "engine": "2.3.0", "system": "macOS 15.1", "working": 0, "atWork": [], "limits": [],
            "features": kuvo_box::gate::REQUIRED,
            "actions": [{ "id": "rename", "label": "Rename" },
                { "id": "remove", "label": "Remove", "confirm": { "title": format!("Remove {name}?"), "message": format!("Your other computers stop reaching {name}. It keeps running, with its sessions, and you can add it again later."), "label": "Remove" }, "removal": { "choices": ["unlink", "wipe"] } },
                setup,
                { "id": "uninstall", "label": "Uninstall", "confirm": { "title": format!("Uninstall Kuvo Code from {name}?"), "message": format!("{} connects to {name} over SSH and stops Kuvo Code there: its engine and agents, and what starts them after a restart. The sign-ins and keys it keeps are deleted. Its sessions stay in ~/.kuvo-code on {name}.", super::NAME), "label": "Uninstall" } }] })
    });
    let computers = match &areas.landing {
        Some(landing) => landing.clone(),
        None => computers((areas.empty && !areas.lists_yours) || areas.computers_alone, areas.more_computers),
    };
    computers
        .into_iter()
        .chain(added)
        .filter(|computer| !areas.removed.iter().any(|key| computer["key"] == json!(key)))
        .map(|mut computer| {
            computer["reachTitles"] = reach_titles();
            if computer["here"] == json!(true)
                && let Some(kuvo) = &areas.here_kuvo
            {
                computer["kuvo"] = json!(kuvo);
            }
            // (Removing waits while the old app is open on the Mac, saying so.)
            if areas.old_app {
                let name = computer["name"].as_str().unwrap_or_default().to_owned();
                for action in computer["actions"].as_array_mut().into_iter().flatten() {
                    if action["id"] == json!("remove") {
                        *action = json!({ "id": "remove", "label": "Remove", "why": format!("Quit the old Kuvo Code app on {} first: it keeps its own list of machines, and would add {name} back.", super::NAME) });
                    }
                }
            }
            // (One that's away is unlinked now, never wiped later, as the box says.)
            if computer["reach"] == json!("away") {
                let name = computer["name"].as_str().unwrap_or_default().to_owned();
                for action in computer["actions"].as_array_mut().into_iter().flatten() {
                    if action["id"] == json!("remove") && action.get("removal").is_some() {
                        action["removal"] = json!({ "choices": ["unlink"], "away": {
                            "title": format!("Remove {name}?"),
                            "line": "Your other computers stop trusting it at once. Its files stay as they are.",
                            "note": "Not while it can’t be reached. Once it’s back, remove Kuvo on it to delete them.",
                            "button": "Remove",
                        } });
                    }
                }
            }
            if areas.removes_kuvo && computer["reach"] != json!("away") && let Some(features) = computer["features"].as_array_mut().filter(|features| features.contains(&json!("computers.manage"))) {
                features.extend([json!("remove-kuvo"), json!("remove-kuvo.page")]);
            }
            if let Some((_, update)) = areas.fleet_rows.iter().find(|(key, _)| computer["key"] == json!(key)) {
                computer["fleetUpdate"] = update.clone();
                if let Some(features) = computer["features"].as_array_mut() {
                    features.push(json!("update.fleet"));
                }
            }
            if areas.roles.is_some() {
                // (Only a Kuvo as new as this app's answers them: an older one doesn't.)
                if let Some(features) = computer["features"].as_array_mut().filter(|features| features.contains(&json!("computers.manage"))) {
                    features.extend(MANAGES.iter().map(|feature| json!(feature)));
                }
                // (The only computer of its setup: removing it wipes it.)
                let name = computer["name"].as_str().unwrap_or_default().to_owned();
                if computer["here"] == json!(true) && (areas.computers_alone || areas.empty) && let Some(actions) = computer["actions"].as_array_mut() {
                    actions.push(json!({ "id": "remove", "label": "Remove", "confirm": { "title": format!("Remove Kuvo from {name}?"), "message": "This is the only computer. Kuvo, its sessions and bots are deleted for good.", "label": "Remove" }, "removal": { "choices": ["wipe"], "last": true } }));
                } else if computer["here"] == json!(true) && areas.roles.as_ref().is_some_and(|roles| roles.primary == "key_stand_in") && let Some(actions) = computer["actions"].as_array_mut() {
                    // (The main computer of more: its role goes to an always-on one first, as the box says.)
                    let message = format!("devbox becomes the main computer first. Then your other computers stop reaching {name}. It keeps running, with its sessions, and you can add it again later.");
                    actions.push(json!({ "id": "remove", "label": "Unlink", "confirm": { "title": format!("Remove {name}?"), "message": message, "label": "Remove" }, "removal": { "choices": ["unlink", "wipe"], "handOver": message } }));
                }
            }
            if areas.away.iter().any(|key| computer["key"] == json!(key)) {
                computer["reach"] = json!("away");
                computer["title"] = json!("Offline");
                computer["working"] = json!(0);
                computer["atWork"] = json!([]);
            }
            if let Some((_, name)) = areas.renamed.iter().find(|(key, name)| computer["key"] == json!(key) && !name.is_empty()) {
                computer["name"] = json!(name);
            }
            if computer["key"] == "key_old" {
                computer["compatibility"] = json!({ "state": "behind", "missing": ["usage.insights"] });
                // (Unless a sample says how its update stands.)
                if let Some(target) = areas.fleet.as_ref().and_then(|summary| summary["target"].as_str()).filter(|_| !areas.fleet_rows.iter().any(|(key, _)| key == "key_old")) {
                    computer["fleetUpdate"] = json!({
                        "current": null, "target": target, "state": "behind", "canRetry": false,
                        "line": { "words": "Getting beta.38 ready…", "phase": "getting-ready", "tone": "working", "brief": "Getting ready…" },
                    });
                }
            }
            let key = computer["key"].clone();
            for (_, fields) in areas.row_says.iter().filter(|(of, _)| key == json!(of)) {
                for (name, value) in fields.as_object().into_iter().flatten() {
                    computer[name.as_str()] = value.clone();
                }
            }
            if areas.as_macs.iter().any(|key| computer["key"] == json!(key)) {
                computer["kind"] = json!("mac");
            }
            if let Some((_, id)) = areas.ids.iter().find(|(key, _)| computer["key"] == json!(key)) {
                computer["id"] = json!(id);
            }
            if let Some((_, system)) = areas.systems.iter().find(|(key, _)| computer["key"] == json!(key)) {
                match system {
                    Some(system) => computer["system"] = json!(system),
                    None => {
                        if let Some(map) = computer.as_object_mut() {
                            map.remove("system");
                        }
                    }
                }
            }
            if let Some((_, why)) = areas.cant_bring_up.iter().find(|(key, _)| computer["key"] == json!(key)) {
                let name = computer["name"].as_str().unwrap_or_default().to_owned();
                computer["update"] = json!({ "state": "waiting", "title": format!("Kuvo on {name} needs an update"), "detail": why });
            }
            if areas.to_set_up.iter().any(|key| computer["key"] == json!(key)) {
                let name = computer["name"].as_str().unwrap_or_default().to_owned();
                computer["update"] = json!({ "state": "waiting", "title": format!("Kuvo on {name} needs an update"), "detail": format!("{} hasn’t set it up over SSH, so it can’t update it yet. Set it up over SSH once: what runs there stays.", super::NAME) });
                let action = json!({ "id": "add", "label": "Set Up Over SSH…", "address": computer["id"] });
                computer["update"]["action"] = action;
            }
            if areas.set_up_again.iter().any(|key| computer["key"] == json!(key))
                && let Some(actions) = computer["actions"].as_array_mut()
            {
                actions.push(json!({ "id": "setup", "label": "Set Up Again" }));
            }
            if computer["here"] == json!(true)
                && let Some(updating) = &areas.here_update
            {
                let name = computer["name"].as_str().unwrap_or_default().to_owned();
                let (title, detail) = if updating.state == "updating" {
                    (format!("Updating Kuvo on {name}…"), String::new())
                } else {
                    areas.here_update_words.clone().unwrap_or_else(|| (format!("Kuvo on {name} updates once your sessions there finish."), String::new()))
                };
                computer["update"] = json!({ "state": updating.state, "title": title, "detail": detail });
                if updating.state != "updating" {
                    let mut action = json!({ "id": "update-here", "label": "Update Now" });
                    if updating.working > 0 {
                        action["confirm"] = json!({ "title": format!("Update Kuvo on {name} now?"), "message": format!("{} at work on {name} stop as Kuvo restarts there.", if updating.working == 1 { "1 session is".to_owned() } else { format!("{} sessions are", updating.working) }), "label": "Update Now" });
                    }
                    computer["update"]["action"] = action;
                }
            }
            if let Some(updating) = areas.updates.iter().find(|updating| computer["key"] == json!(updating.key)) {
                let name = computer["name"].as_str().unwrap_or_default().to_owned();
                let (update, action) = update_said(updating, &name);
                computer["update"] = update;
                if let Some(action) = action {
                    computer["update"]["action"] = action;
                }
            }
            if areas.reaching.iter().any(|key| computer["key"] == json!(key)) {
                computer["reach"] = json!("connecting");
                computer["title"] = json!("Connecting");
                computer["detail"] = json!("Studio hasn’t heard from it yet.");
                computer["notice"] = json!({"title": format!("Connecting to {}…", computer["name"].as_str().unwrap()), "detail": "Studio hasn’t heard from it yet."});
                computer["settingsNotice"] = json!({"title": format!("Connecting to {}…", computer["name"].as_str().unwrap()), "detail": "Its settings show here once Studio hears from it."});
                if let Some(actions) = computer["actions"].as_array_mut() {
                    actions.retain(|action| action["id"] != json!("connect"));
                }
            }
            computer
        })
        .collect()
}

/// What a box from #5368 says beside each computer: its system as a word, when an away one was last
/// heard from, what's at work as rows that open (and what waits for one that's away), and the
/// rented sandboxes among them.
fn said_more(mut computers: Vec<Value>, areas: &Areas, now: f64) -> Vec<Value> {
    let minute = 60_000.;
    for computer in &mut computers {
        let system = computer["system"].as_str().unwrap_or_default();
        computer["systemType"] = json!(if computer["kind"] == json!("mac") || system.starts_with("macOS") { "mac" } else if system.starts_with("Windows") { "windows" } else if system.is_empty() { "unknown" } else { "linux" });
        if computer.get("limitServices").is_none() {
            computer["limitServices"] = json!([]);
        }
        // (Its reach in words, as the box says it of each.)
        if computer.get("title").is_none() {
            computer["title"] = json!(match computer["reach"].as_str() { Some("connecting") => "Connecting", Some("away") => "Offline", _ => "Connected" });
        }
        let away = computer["reach"] == json!("away");
        if away {
            computer["lastSeen"] = json!(now - 180. * minute);
        }
        let agents = ["Claude Code", "Codex"];
        let rows: Vec<Value> = computer["atWork"].as_array().cloned().unwrap_or_default().into_iter().enumerate().map(|(ix, mut work)| {
            if work.get("agent").is_none() {
                work["agent"] = json!(agents[ix % agents.len()]);
            }
            if work.get("since").is_none() {
                work["since"] = json!(now - (4. + 8. * ix as f64) * minute);
            }
            work
        }).collect();
        computer["atWork"] = json!(rows);
        // A Mac that's away keeps the work that waits for it.
        if away && computer["key"] == json!("key_studio") {
            computer["atWork"] = json!([{ "id": "ses_scout", "title": "Watches CI", "bot": "Scout", "agent": "Claude Code", "since": now - 120. * minute, "waiting": true }]);
        }
    }
    let Some(cloud) = &areas.cloud else { return computers };
    for ((key, rental), sandbox) in cloud.computers().into_iter().zip(cloud.sandboxes.iter().filter(|sandbox| !cloud.cancelled.contains(&format!("sub_{}", sandbox.name)))) {
        let said = sandbox.row().as_object().cloned().unwrap_or_default();
        match key.as_ref().and_then(|key| computers.iter_mut().find(|computer| computer["key"] == json!(key))) {
            Some(computer) => {
                computer["sandbox"] = rental;
                if let Some(row) = computer.as_object_mut() { row.extend(said); }
            }
            None => {
                let name = rental["name"].as_str().unwrap_or("Sandbox").to_owned();
                let joined = key.is_some();
                let mut row = json!({ "key": key.unwrap_or_else(|| format!("sandbox:{}", rental["id"].as_str().unwrap_or_default())), "name": name, "kind": "machine", "systemType": "linux",
                    "reach": if joined { "connected" } else { "connecting" }, "title": if joined { "Connected" } else { "Connecting" }, "working": if joined { 2 } else { 0 }, "limits": [], "limitServices": [], "actions": [],
                    "system": "Ubuntu 24.04.1 LTS", "features": kuvo_box::gate::REQUIRED, "reachTitles": reach_titles() });
                if joined {
                    row["atWork"] = json!([{ "id": "ses_sb_1", "title": "Nightly dependency updates", "agent": "Claude Code", "since": now - 35. * minute }, { "id": "ses_sb_2", "title": "Check the API against the new schema", "agent": "Codex", "since": now - 60. * minute }]);
                } else {
                    row["atWork"] = json!([]);
                }
                row["sandbox"] = rental;
                if let Some(row) = row.as_object_mut() { row.extend(said); }
                computers.push(row);
            }
        }
    }
    computers
}

/// This Mac's Kuvo, and the release waiting for it where Update Now takes one.
pub const HERE_KUVO: &str = "0.8.0-beta.33";
pub const HERE_WAITING: &str = "0.8.0-beta.34";

/// Your computers, the stand-in itself first: a machine at work, a Mac that's away, a Mac on an
/// older Kuvo Code; `more` machines after them. Each with
/// what can be done with it from here, as a Mac's box that writes its machines' records offers it.
fn computers(alone: bool, more: usize) -> Vec<Value> {
    let remove = |name: &str| json!({ "id": "remove", "label": "Remove", "confirm": { "title": format!("Remove {name}?"), "message": format!("Your other computers stop reaching {name}. It keeps running, with its sessions, and you can add it again later."), "label": "Remove" }, "removal": { "choices": ["unlink", "wipe"] } });
    let mut computers = vec![json!({
        "key": "key_stand_in", "name": super::NAME, "kind": "mac", "here": true, "reach": "connected",
        "version": "0.8.0-beta.12", "kuvo": HERE_KUVO, "engine": "2.3.0", "system": "macOS 15.1", "working": 1, "atWork": [{ "id": "ses_limits", "title": "Plan limits" }], "limits": ["claude", "codex", "copilot", "cursor", "openrouter"],
        "features": kuvo_box::gate::REQUIRED, "actions": [],
    })];
    if !alone {
        computers.extend([
            json!({ "key": "key_devbox", "name": "devbox", "kind": "machine", "id": "devbox", "reach": "connected", "version": "0.8.0", "engine": "2.3.0", "system": "Ubuntu 24.04.1 LTS", "working": 2,
                "atWork": [{ "id": "ses_dev_1", "title": "Migrate the billing tables" }, { "id": "ses_dev_2", "title": "Nightly test run" }], "limits": ["claude"], "features": kuvo_box::gate::REQUIRED,
                "actions": [{ "id": "rename", "label": "Rename" }, remove("devbox")] }),
            json!({ "key": "key_studio", "name": "studio-mini", "kind": "mac", "reach": "away", "version": "0.8.0-beta.10", "kuvo": "0.8.0-beta.32", "engine": "2.3.0", "system": "macOS 15.1", "working": 0, "atWork": [], "limits": [], "features": ([kuvo_box::gate::REQUIRED, &["usage.shared-notices"]].concat()),
                "actions": [{ "id": "connect", "label": "Connect" }] }),
            // A Mac on an older Kuvo Code: what it answers lacks what this app needs, and it never said what's at work.
            json!({ "key": "key_old", "name": "old-mini", "kind": "mac", "reach": "connected", "version": "0.9.180", "engine": "1.14.0", "system": "macOS 14.6", "limits": ["claude"], "features": ["clients.kind", "messages.commands", "messages.send", "queue.stop.arriving", "sessions.list", "sessions.start.empty"], "actions": [] }),
        ]);
    }
    let reaches = ["connected", "connected", "away", "connecting"];
    computers.extend((0..more).map(|ix| {
        let reach = reaches[ix % reaches.len()];
        let name = format!("worker-{:02}", ix + 1);
        let mut computer = json!({ "key": format!("key_more_{ix}"), "name": name, "kind": "machine", "id": name, "reach": reach, "limits": [], "actions": [] });
        computer["working"] = json!(if reach == "connected" { ix % 3 } else { 0 });
        computer["features"] = json!(kuvo_box::gate::REQUIRED);
        let mut actions = vec![json!({ "id": "rename", "label": "Rename" })];
        if reach == "away" {
            actions.push(json!({ "id": "connect", "label": "Connect" }));
        }
        actions.push(remove(&name));
        computer["actions"] = json!(actions);
        computer["version"] = json!("0.8.0");
        computer["engine"] = json!("2.3.0");
        computer["system"] = json!(if ix % 2 == 0 { "Ubuntu 24.04.1 LTS" } else { "Debian 12" });
        computer
    }));
    for computer in &mut computers {
        computer["reachTitles"] = reach_titles();
        let reach = computer["reach"].as_str().unwrap_or("connected");
        let title = match reach {
            "away" => "Offline".to_owned(),
            "connecting" => "Connecting".to_owned(),
            _ => "Connected".to_owned(),
        };
        computer["title"] = json!(title);
        if let Some(count) = computer["working"].as_u64() {
            computer["workingTitle"] = json!(format!("{count} {} at work", if count == 1 { "session" } else { "sessions" }));
        }
        if computer["reach"] == "away" {
            let detail = "Studio hasn’t heard from it for a while: it may be asleep, off, or offline. It shows here again by itself once it’s back, with what it runs.";
            computer["detail"] = json!(detail);
            computer["notice"] = json!({"title": format!("{} is offline", computer["name"].as_str().unwrap()), "detail": detail});
            let name = computer["name"].as_str().unwrap().to_owned();
            computer["settingsNotice"] = json!({"title": format!("{name} is offline"), "detail": format!("Its settings are kept on {name}, so they can’t be read or changed until Studio hears from it again. They show here by themselves once it’s back.")});
        }
    }
    computers
}

fn accounts(now: f64, sample: UsageSample) -> Vec<Value> {
    // Each window named as the box names it (`title`).
    let window = |id: &str, title: &str, used: f64, resets: f64, minutes: Option<u32>, model: Option<&str>, name: Option<&str>| {
        let mut window = json!({ "id": id, "title": title, "used": used, "resetsAt": now + resets, "read": now - 2.0 * MINUTE, "source": "usage" });
        if let Some(minutes) = minutes {
            window["minutes"] = json!(minutes);
        }
        if let Some(model) = model {
            window["model"] = json!(model);
        }
        if let Some(name) = name {
            window["name"] = json!(name);
        }
        window["level"] = json!(level(used));
        window
    };
    // The box picks a row's rings: among the whole plan's windows, the shortest under a day is
    // `short` and the longest of a day or more `long`; a plan's only window that states no length
    // is `long`; one bar shows the fuller (`bar`, the short one where they're as full). Each row is
    // named as the box names it (`title`).
    let row = |service: &str, title: &str, agent: Option<&str>, label: &str, plan: &str, mut windows: Vec<Value>| {
        let whole: Vec<usize> = (0..windows.len()).filter(|ix| windows[*ix].get("model").is_none()).collect();
        let minutes = |ix: &usize| windows[*ix]["minutes"].as_u64();
        let short = whole.iter().copied().filter(|ix| minutes(ix).is_some_and(|minutes| minutes < 1440)).min_by_key(|ix| minutes(ix));
        let long = whole.iter().copied().filter(|ix| minutes(ix).is_some_and(|minutes| minutes >= 1440)).max_by_key(|ix| minutes(ix)).or_else(|| (short.is_none() && whole.len() == 1).then(|| whole[0]));
        let mut rings = json!({});
        for (span, ix) in [("short", short), ("long", long)] {
            if let Some(ix) = ix {
                windows[ix]["span"] = json!(span);
                let window = &windows[ix];
                rings[span] = json!({ "window": window["id"], "used": window["used"], "resetsAt": window["resetsAt"], "level": window["level"] });
            }
        }
        let used = |span: &str| rings[span]["used"].as_f64();
        let bar = match (used("short"), used("long")) {
            (Some(short), Some(long)) if long > short => Some("long"),
            (Some(_), _) => Some("short"),
            (None, Some(_)) => Some("long"),
            _ => None,
        };
        // (Signed in on this computer, as its box says: `boxes`, `here`.)
        let mut row = json!({ "id": title, "service": service, "title": title, "label": label, "plan": plan, "windows": windows, "rings": rings, "checked": now - MINUTE, "boxes": [{ "key": "here-key", "name": "This Mac", "here": true }] });
        if let Some(bar) = bar {
            row["bar"] = json!(bar);
        }
        if let Some(agent) = agent {
            row["agent"] = json!(agent);
        }
        row
    };
    let mut rows = vec![
        row("claude", "Claude · Work", Some("claude"), "Work", "Max 20x", vec![window("five_hour", "Session", 0.46, 3.7 * HOUR, Some(300), None, None), window("seven_day", "Weekly", 0.38, 4.0 * DAY, Some(10080), None, None), window("seven_day_sonnet", "Sonnet", 0.12, 4.0 * DAY, Some(10080), Some("Sonnet"), None)]),
        // A plan that ended (Grok Build said no active subscription): no windows, no rings, `ended`.
        {
            let mut ended = row("cursor", "Grok Build", Some("cursor"), "", "Pro", Vec::new());
            ended["ended"] = json!(true);
            ended["problem"] = json!({ "kind": "ended", "message": "Its Grok Build plan isn't active now." });
            ended
        },
        // Signed in only on another computer (its `boxes` don't say `here`): listed in Usage, no ring here.
        {
            let mut elsewhere = row("zai", "Z.ai · mini-local", None, "", "Coding Pro", vec![window("five_hour", "Session", 0.3, 2.0 * HOUR, Some(300), None, None)]);
            elsewhere["boxes"] = json!([{ "key": "mini-key", "name": "mini-local" }]);
            elsewhere
        },
        row("claude", "Claude · Personal", Some("claude"), "Personal", "Pro", vec![window("five_hour", "Session", 0.18, 4.1 * HOUR, Some(300), None, None), window("seven_day", "Weekly", 0.22, 2.0 * DAY, Some(10080), None, None)]),
        row("codex", "Codex", Some("codex"), "", "Pro", vec![window("primary", "Session", 0.74, 52.0 * MINUTE, Some(300), None, None), window("secondary", "Weekly", 0.41, 5.0 * DAY, Some(10080), None, None)]),
        row("copilot", "Copilot", None, "", "Pro+", vec![window("premium", "Premium requests", 0.35, 17.0 * DAY, None, None, Some("Premium requests"))]),
        row("grok", "SuperGrok", None, "", "SuperGrok", vec![window("week", "Weekly", 0.12, 3.0 * DAY, Some(10080), None, None)]),
        row("openrouter", "OpenRouter · Team key", None, "Team key", "Credits", vec![window("credits", "Credits", 0.58, 20.0 * DAY, None, None, Some("Credits"))]),
    ];
    match sample {
        // (Served with their cards, `carded`.)
        UsageSample::Default | UsageSample::Cards | UsageSample::CardsFew | UsageSample::CardsAsOf | UsageSample::CardsRead | UsageSample::CardsMixed | UsageSample::CardsSaid | UsageSample::CardsPlans | UsageSample::CardsUnread | UsageSample::CardsTall | UsageSample::CardsRingLow | UsageSample::CardsOneOld | UsageSample::CardsFable | UsageSample::CardsEveryKind | UsageSample::Landing | UsageSample::LandingOut | UsageSample::Case(_) => {}
        UsageSample::Many => {
            rows.insert(4, row("antigravity", "Antigravity", Some("antigravity"), "", "Pro", vec![
                window("gemini-5h", "Gemini · 5-hour", 0.35, 4.0 * HOUR, Some(300), None, Some("Gemini · 5-hour")),
                window("gemini-weekly", "Gemini · Weekly", 0.72, 6.0 * DAY, Some(10080), None, Some("Gemini · Weekly")),
                window("third-party-5h", "Claude and GPT · 5-hour", 0.18, 3.0 * HOUR, Some(300), None, Some("Claude and GPT · 5-hour")),
                window("third-party-weekly", "Claude and GPT · Weekly", 0.65, 6.0 * DAY, Some(10080), None, Some("Claude and GPT · Weekly")),
            ]));
            rows.insert(6, row("opencode", "OpenCode Go", None, "", "Go", vec![
                window("five_hour", "Session", 0.14, 3.0 * HOUR, Some(300), None, None),
                window("weekly", "Weekly", 0.54, 5.0 * DAY, Some(10080), None, None),
                window("monthly", "Monthly", 0.91, 12.0 * DAY, Some(43200), None, None),
            ]));
        }
        UsageSample::One => rows.truncate(1),
        UsageSample::UnmeasuredClaude => {
            rows = vec![row("claude", "Claude · Work", Some("claude"), "Work", "Max 20x", Vec::new())];
        }
        UsageSample::Failed => {
            rows = vec![row("codex", "Codex", Some("codex"), "", "Pro", Vec::new())];
            rows[0]["problem"] = json!({ "kind": "failed" });
        }
        UsageSample::Stale => {
            rows = vec![rows.remove(2)];
            rows[0]["boxes"][0]["away"] = json!(true);
            rows[0]["windows"][0]["read"] = json!(now - 47.0 * MINUTE);
        }
    }
    for row in &mut rows {
        row["usage"] = usage_display(row, now);
    }
    rows
}

/// The stand-in supplies display facts the same way the live route does.
/// Each ring's own state, as a box that says it does (`rings.*.state`, `readAt`, `freshUntil`):
/// current until 30 minutes after its window was read, old from then.
fn say_ring_states(row: &mut Value, now: f64) {
    let windows = row["windows"].as_array().cloned().unwrap_or_default();
    for ring in row["rings"].as_object_mut().into_iter().flat_map(|rings| rings.values_mut()) {
        let Some(read) = windows.iter().find(|window| window["id"] == ring["window"]).and_then(|window| window["read"].as_f64()) else { continue };
        let until = read + 30.0 * MINUTE;
        ring["readAt"] = json!(read);
        ring["state"] = json!(if until > now { "fresh" } else { "stale" });
        if until > now {
            ring["freshUntil"] = json!(until);
        }
    }
}

fn usage_display(row: &Value, now: f64) -> Value {
    let windows = row["windows"].as_array().unwrap();
    let title = row["title"].as_str().unwrap_or_default();
    let computer = &row["boxes"][0];
    let name = computer["name"].as_str().unwrap_or_default();
    let suffix = format!(" · {name}");
    let title = title.strip_suffix(&suffix).unwrap_or(title);
    let status = match row["problem"]["kind"].as_str() {
        Some("ended") => json!({ "words": "Plan ended.", "warning": false }),
        Some("failed") => json!({ "words": "Couldn’t read limits. Check the connection, then try again.", "warning": true }),
        _ => Value::Null,
    };
    let meters: Vec<Value> = windows.iter().map(|window| {
        let share = window["used"].as_f64().unwrap_or_default();
        let title = match window["title"].as_str() {
            Some("Session") => "5-hour",
            Some("Sonnet") => "Sonnet · Weekly",
            Some(title) => title,
            None => "Limit",
        };
        let reset = window["resetsAt"].as_f64();
        let read = window["read"].as_f64().unwrap_or(now);
        json!({
            "title": title, "share": share, "value": format!("{:.0}%", share * 100.0),
            "level": window["level"], "resetsAt": reset, "readAt": read,
            "resetLabels": reset.filter(|at| at - now < DAY).map(|at| json!([
                { "at": now, "words": format!("resets in {} h", ((at - now) / HOUR).ceil()) }
            ])).unwrap_or_else(|| json!([])), "freshForMs": if row["boxes"][0]["away"] == json!(true) { 0 } else { 28 * MINUTE as u64 },
        })
    }).collect();
    let updated = meters.iter().filter_map(|meter| meter["readAt"].as_f64()).max_by(f64::total_cmp);
    json!({ "title": title, "computers": [computer], "status": status, "meters": meters, "updatedAt": updated })
}

fn level(used: f64) -> &'static str {
    if used >= 0.9 {
        "over"
    } else if used >= 0.7 {
        "near"
    } else {
        "calm"
    }
}

/// A machine still joining, as the box lists it (`joining`): `state` `starting`, `waiting` or
/// `trying`, with its words.
pub fn joining(name: &str, state: &str, reason: &str) -> Value {
    let (title, detail) = match state {
        "starting" => ("Finishing the update…".to_owned(), "Finishing the update…".to_owned()),
        "trying" => ("Trying again…".to_owned(), "Trying again now…".to_owned()),
        _ if reason == "failed" => ("Waiting to finish…".to_owned(), format!("{name} couldn’t finish its update, trying again in 4 minutes")),
        _ => ("Waiting to finish…".to_owned(), format!("{name} is busy, trying again in 4 minutes")),
    };
    json!({ "key": "", "name": name, "id": name, "kind": "machine", "reach": "connecting",
        "system": "Ubuntu 24.04.1 LTS", "title": title, "reachTitles": reach_titles(), "detail": detail, "limits": [], "limitServices": [], "actions": [],
        "joining": { "state": state, "reason": reason, "since": 1_800_000_000_000_i64, "tries": 2, "next": 1_800_000_240_000_i64 } })
}

/// The retry route accepts a fixable failure for the current target.
pub fn fleet(areas: &mut Areas, method: &str, route: &str, body: &Value) -> Option<(u16, Value)> {
    // Try Again on a machine still joining: its next try at once, as the box then lists it.
    if method == "POST" && route == "kuvo/computers/joining/retry" {
        let waiting = areas.joining.iter_mut().find(|row| row["id"] == body["id"] && row["joining"]["state"] == "waiting");
        let Some(row) = waiting else {
            return Some((404, json!({ "message": "No machine is waiting to finish updating by that name." })));
        };
        let name = row["name"].as_str().unwrap_or_default().to_owned();
        *row = joining(&name, "trying", "busy");
        return Some((202, json!({})));
    }
    if method != "POST" || route != "kuvo/update/retry" {
        return None;
    }
    // (The computer named, else this one; passed on to it, as the box that lists them does.)
    let asked = body["key"].as_str().unwrap_or("key_stand_in").to_owned();
    let summary = areas.fleet.as_ref()?;
    if body["target"] != summary["target"] {
        return Some((409, json!({ "message": "The setup’s target version changed." })));
    }
    if let Some(refused) = areas.retry_refused.clone() {
        return Some((409, json!({ "message": refused })));
    }
    let row = areas.fleet_rows.iter_mut().find(|(key, _)| *key == asked).map(|(_, row)| row);
    match row {
        Some(row) if row["canRetry"] == json!(true) => {
            let target = row["target"].as_str().unwrap_or_default().to_owned();
            let short = target.split_once('-').map_or(target.as_str(), |(_, pre)| pre).to_owned();
            *row = json!({ "current": row["current"], "target": target, "state": "getting-ready", "canRetry": false, "line": { "words": format!("Getting {short} ready…"), "phase": "getting-ready", "tone": "working", "brief": "Getting ready…" } });
            Some((202, row.clone()))
        }
        _ => Some((409, json!({ "message": "This computer has no update to retry." }))),
    }
}

/// Says every moment on the cards whole, as `time`.
fn say_moments(drawn: &mut Value, time: &str, changes_at: f64) {
    if let Some(text) = drawn["text"].as_str().filter(|_| drawn["at"].is_number() && drawn["as"].is_string()) {
        let words = format!("{text}{time}");
        drawn["words"] = json!(words);
        drawn["wordsChangeAt"] = json!(changes_at);
        return;
    }
    match drawn {
        Value::Array(each) => each.iter_mut().for_each(|each| say_moments(each, time, changes_at)),
        Value::Object(fields) => fields.values_mut().for_each(|each| say_moments(each, time, changes_at)),
        _ => {}
    }
}

/// What the box says of accounts with their cards and rings (#952, PROTOCOL.md "Cards
/// and the rail"), worded as the box words them, for the samples that show them.
/// When each card's newest numbers were read, as the box says it beside its ↻ (`updated`), old
/// or not (an old line says so itself), and a shared ring's, the newest of its accounts.
pub(super) fn updated(rows: &mut [Value], rail: &mut Value) {
    for row in rows.iter_mut() {
        let newest = row["windows"].as_array().into_iter().flatten().filter(|window| window["expired"] != true).filter_map(|window| window["read"].as_f64()).max_by(f64::total_cmp);
        if let Some(read) = newest.filter(|_| row["card"].is_object()) {
            row["card"]["updated"] = json!([{ "text": "Updated ", "at": read, "as": "ago", "tone": "faint" }]);
        }
    }
    for item in rail.as_array_mut().into_iter().flatten() {
        let members: Vec<&Value> = item["rows"].as_array().into_iter().flatten().filter_map(|id| rows.iter().find(|row| row["id"] == *id)).collect();
        if members.len() < 2 || members.iter().any(|member| member["card"].get("updated").is_none()) {
            continue;
        }
        let newest = members.iter().filter_map(|member| member["card"]["updated"][0]["at"].as_f64()).max_by(f64::total_cmp);
        item["updated"] = json!([{ "text": "Updated ", "at": newest, "as": "ago", "tone": "faint" }]);
    }
}

/// Each ring as the box picks it (`limits_view::rail`): the account pinned to it, else one with
/// room (the tightest), else a used-up one that comes back first; its `meter` from that account's
/// card; which can be pinned (`pinOptions`, `card.ringPin`, in the box's words).
fn ringed(rows: &mut [Value], rail: &mut Value, areas: &Areas) {
    if areas.before_meters {
        return;
    }
    let pins = &areas.ring_pins;
    let allowed = |row: &Value| row["agent"].is_string() && row["ended"] != true && row["card"]["action"]["id"] != "sign-in";
    for row in rows.iter_mut() {
        let pinned = row["agent"].as_str().and_then(|agent| pins.get(agent)).is_some_and(|id| *id == row["id"]);
        row["card"]["ringPin"] = if !allowed(row) {
            json!({ "allowed": false })
        } else if pinned {
            json!({ "allowed": true, "label": "Choose automatically", "status": "Shown on ring" })
        } else {
            json!({ "allowed": true, "label": "Show on ring" })
        };
    }
    // Used up first, then the soonest back (`insight_rank`).
    let back = |row: &Value| {
        let words = row["card"]["insights"][0]["words"].as_array().cloned().unwrap_or_default();
        let used_up = words.iter().any(|word| word["tone"] == "danger");
        (!used_up, words.iter().rev().find_map(|word| word["at"].as_f64()).unwrap_or(f64::MAX))
    };
    let left = |row: &Value| ["short", "long"].iter().filter_map(|span| row["rings"][*span]["used"].as_f64()).map(|used| 1. - used).reduce(f64::min).or_else(|| row["card"]["left"].as_f64()).unwrap_or(1.);
    for item in rail.as_array_mut().into_iter().flatten() {
        let members: Vec<&Value> = item["rows"].as_array().into_iter().flatten().filter_map(|id| rows.iter().find(|row| row["id"] == *id)).collect();
        let key = item["key"].as_str().unwrap_or_default().to_owned();
        let pin = members.iter().copied().find(|row| allowed(row) && pins.get(&key).is_some_and(|id| *id == row["id"]));
        let count = members.iter().filter(|row| row["windows"].as_array().is_some_and(|windows| !windows.is_empty()) || pin == Some(**row)).count();
        if item.get("strip").is_some() {
            if count > 1 {
                item["count"] = json!(count);
            } else {
                item.as_object_mut().unwrap().remove("count");
                item.as_object_mut().unwrap().remove("summary");
            }
        }
        let room = members.iter().copied().filter(|row| matches!(row["card"]["tone"].as_str(), Some("calm" | "warning"))).min_by(|a, b| left(a).total_cmp(&left(b)));
        let soonest = members.iter().copied().filter(|row| row["card"]["tone"] == "danger").min_by(|a, b| back(a).partial_cmp(&back(b)).unwrap_or(std::cmp::Ordering::Equal));
        let ring = pin.or(room).or(soonest).or_else(|| members.first().copied());
        if let Some(ring) = ring {
            let card = &ring["card"];
            // (The box has a figure for an account used up, or one whose readings are all current;
            // else its tone is unknown. It's current until the soonest of its rings' `freshUntil`,
            // a used-up one's own window's alone.)
            let danger = card["tone"] == "danger";
            let current = card["stale"] != true && !card["lines"].as_array().into_iter().flatten().any(|line| line["stale"] == true);
            let mut meter = json!({ "tone": if danger || current { card["tone"].clone() } else { json!("unknown") } });
            if let Some(left) = card.get("left").filter(|_| danger || current) {
                meter["left"] = left.clone();
                if let Some(window) = card.get("line") {
                    meter["window"] = window.clone();
                }
                let rings = ring["rings"].as_object().into_iter().flat_map(|rings| rings.values());
                let fresh = rings.filter(|each| each["state"] == "fresh" && (!danger || each["window"] == card["line"])).filter_map(|each| each["freshUntil"].as_f64()).reduce(f64::min);
                if let Some(until) = areas.meters_fresh_until.or(fresh) {
                    meter["freshUntil"] = json!(until);
                }
            }
            item["ring"] = ring["id"].clone();
            item["meter"] = meter;
        }
        item["pinned"] = json!(pin.map(|row| row["id"].clone()));
        // (One account has nothing to pick: its card offers no choice.)
        let options = if members.len() > 1 { members.iter().filter(|row| allowed(row)).map(|row| row["id"].clone()).collect() } else { Vec::new() };
        item["pinOptions"] = json!(options);
    }
}

fn carded(now: f64, sample: UsageSample, resets_used: u32) -> (Vec<Value>, Value) {
    let sep = json!({ "text": " · ", "tone": "faint" });
    let window = |id: &str, title: &str, used: f64, resets: f64, minutes: u32| {
        let left = 1.0 - used;
        let resets_at = now + resets;
        let pct = format!("{:.0}% left", left * 100.0);
        let (tone, words) = if used >= 1.0 {
            ("danger", json!([{ "text": "Back at ", "at": resets_at, "as": "time", "tone": "danger", "strong": true }]))
        } else {
            (if used >= 0.9 { "warning" } else { "calm" }, json!([{ "text": pct, "tone": "muted" }, sep, { "text": "resets ", "at": resets_at, "as": "time", "tone": "muted" }]))
        };
        let short = minutes < 1440;
        let card_title = if minutes == 300 { "5-hour" } else { "Weekly" };
        let level = level(used);
        // (When it resets, short, as the box writes it for every window: how long until then.)
        let written = "in";
        (
            json!({ "id": id, "title": title, "used": used, "resetsAt": resets_at, "minutes": minutes, "read": now - 2.0 * MINUTE, "source": "usage", "level": level, "span": if short { "short" } else { "long" } }),
            json!({ "window": id, "title": card_title, "left": left, "tone": tone, "words": words, "resets": { "text": "", "at": resets_at, "as": written, "tone": "muted" } }),
        )
    };
    // What needs you of an account, as the box says it at its card's foot: each window used up.
    let insights_of = |card: &Value| -> Vec<Value> {
        let mut said: Vec<(bool, f64, Value)> = card["lines"].as_array().into_iter().flatten().filter(|line| line["stale"] != true).filter_map(|line| {
            let title = line["title"].as_str().unwrap_or_default();
            let at = |tone: &str| line["words"].as_array().into_iter().flatten().find(|word| word["tone"] == tone).and_then(|word| word["at"].as_f64());
            match line["tone"].as_str() {
                Some("danger") => at("danger").map(|at| (true, at, json!({ "window": line["window"], "words": [{ "text": format!("{title} used up · "), "tone": "muted" }, { "text": "back at ", "at": at, "as": "time", "tone": "danger" }] }))),
                _ => None,
            }
        }).collect();
        said.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.total_cmp(&b.1)));
        said.into_iter().take(2).map(|(_, _, insight)| insight).collect()
    };
    let row = |id: &str, service: &str, title: &str, label: &str, plan: &str, windows: Vec<(Value, Value)>, card: Value| {
        let mut rings = json!({});
        for (window, _) in &windows {
            rings[window["span"].as_str().unwrap()] = json!({ "window": window["id"], "used": window["used"], "resetsAt": window["resetsAt"], "level": window["level"] });
        }
        let mut card = card;
        card["lines"] = json!(windows.iter().map(|(_, line)| line.clone()).collect::<Vec<_>>());
        let danger = windows.iter().any(|(_, line)| line["tone"] == "danger");
        let warning = windows.iter().any(|(_, line)| line["tone"] == "warning");
        if danger {
            card["dot"] = json!("danger");
        } else if warning {
            card["dot"] = json!("warning");
        }
        card["tone"] = json!(if danger { "danger" } else if warning { "warning" } else if windows.is_empty() { "unknown" } else { "calm" });
        if let Some(left) = windows.iter().map(|(_, line)| line["left"].as_f64().unwrap()).min_by(f64::total_cmp) {
            card["left"] = json!(left);
        }
        // What needs you, the window its closed row shows, and its row's tooltip, as the box says.
        let insights = insights_of(&card);
        let shown = insights.first().map(|insight| insight["window"].clone()).or_else(|| windows.iter().map(|(_, line)| line).min_by(|a, b| a["left"].as_f64().unwrap().total_cmp(&b["left"].as_f64().unwrap())).map(|line| line["window"].clone()));
        let shown_title = shown.as_ref().and_then(|shown| windows.iter().find(|(_, line)| line["window"] == *shown)).map(|(_, line)| line["title"].clone()).or_else(|| card.get("note").cloned());
        let mut tip = vec![json!({ "text": "This Mac" })];
        if let Some(title) = shown_title {
            tip.extend([sep.clone(), json!({ "text": title })]);
        }
        card["tip"] = json!(tip);
        if !insights.is_empty() {
            card["insights"] = json!(insights);
        }
        if let Some(shown) = shown {
            card["line"] = shown;
        }
        let windows: Vec<Value> = windows.into_iter().map(|(window, _)| window).collect();
        let mut row = json!({ "id": id, "service": service, "agent": service, "title": title, "label": label, "plan": plan, "windows": windows, "rings": rings, "checked": now - MINUTE, "boxes": [{ "key": "here-key", "name": "This Mac", "here": true }], "card": card });
        row["usage"] = usage_display(&row, now);
        row
    };
    let single = |row: &Value| json!({ "key": row["service"], "rows": [row["id"]], "ring": row["id"], "selected": row["id"], "title": row["card"]["title"], "dot": row["card"]["dot"] });
    // (Claude's two accounts, named as the box names them: its plan as read now, and whose.)
    let claude_max = || row("claude#max", "claude", "Claude Code · Ultra · sam@example.com", "Max", "Ultra", vec![
        window("five_hour", "Session", 0.62, 2.5 * HOUR, 300),
        window("seven_day", "Weekly", 0.44, 4.0 * DAY, 10080),
    ], json!({ "title": "Claude Code · Ultra · sam@example.com", "name": "Ultra · sam@example.com" }));
    let claude_twenty = || row("claude#twenty", "claude", "Claude Code · Max · sam@studio.example", "$20", "Max", vec![
        window("five_hour", "Session", 1.0, 3.9 * HOUR, 300),
        window("seven_day", "Weekly", 0.74, 1.5 * DAY, 10080),
    ], json!({ "title": "Claude Code · Max · sam@studio.example", "name": "Max · sam@studio.example" }));
    let codex = |resets: bool| {
        let mut card = json!({ "title": "Codex", "name": "Pro" });
        let left = 2u32.saturating_sub(resets_used);
        if resets && left > 0 {
            let next = now + 8.0 * DAY;
            let count = if left == 1 { "1 reset left".to_owned() } else { format!("{left} resets left") };
            card["resets"] = json!({
                "words": [{ "text": count, "tone": "muted" }, sep, { "text": "next expires ", "at": next, "as": "date", "tone": "muted" }],
                "action": "Use a reset",
                "confirm": { "title": [{ "text": "Use the reset that expires ", "at": next, "as": "date" }, { "text": "?" }], "message": "Codex\u{2019}s usage limits start over now.", "button": "Use Reset", "cancel": "Cancel" },
            });
        }
        row("codex#pro", "codex", "Codex", "", "Pro", vec![
            window("primary", "Session", 0.22, 3.2 * HOUR, 300),
            window("secondary", "Weekly", 0.69, 1.7 * DAY, 10080),
        ], card)
    };
    // An agent's many: each account (its name, the 5-hour and week used, in use, or unknown).
    let lab = |name: &str, five_used: f64, week_used: f64, in_use: bool, unknown: bool| {
        let id = format!("antigravity#{}", name.to_lowercase().replace(' ', "-"));
        let windows = if unknown { Vec::new() } else { vec![window("gemini-5h", "Gemini · 5-hour", five_used, 3.0 * HOUR, 300), window("gemini-weekly", "Gemini · Weekly", week_used, 5.0 * DAY, 10080)] };
        let mut card = json!({ "title": format!("Antigravity · {name}"), "name": name, "inUse": in_use });
        if unknown {
            card["note"] = json!("Google isn\u{2019}t counting this account\u{2019}s use yet, so what\u{2019}s left is unknown.");
        }
        row(&id, "antigravity", &format!("Antigravity · {name}"), name, "Pro", windows, card)
    };
    // An agent's two or more accounts, one ring (as the box lays them out): the closest to its limit leads.
    let group = |labs: Vec<Value>| {
        let key = labs[0]["service"].clone();
        // (An agent's many are headed by its plan's maker, as the box heads them: "Claude".)
        let title = match labs[0]["card"]["title"].as_str().unwrap_or_default().split(" · ").next().unwrap_or_default() {
            "Claude Code" => "Claude".to_owned(),
            first => first.to_owned(),
        };
        let mut strip: Vec<&Value> = labs.iter().collect();
        strip.sort_by(|a, b| {
            let left = |row: &Value| row["card"]["left"].as_f64();
            match (left(a), left(b)) {
                (Some(a), Some(b)) => a.total_cmp(&b),
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, None) => std::cmp::Ordering::Equal,
            }
        });
        let fine = labs.iter().filter(|row| row["card"]["tone"] == "calm").count();
        let selected = labs.iter().find(|row| row["card"]["inUse"] == true).unwrap_or(strip[0]);
        let dot = if labs.iter().any(|row| row["card"]["dot"] == "danger") { json!("danger") } else if labs.iter().any(|row| row["card"]["dot"] == "warning") { json!("warning") } else { Value::Null };
        let marks: Vec<Value> = strip.iter().map(|row| {
            let mut heading = vec![json!({ "text": row["card"]["name"], "strong": true })];
            if row["id"] == selected["id"] && row["card"]["inUse"] == true {
                heading.extend([sep.clone(), json!({ "text": "in use", "tone": "muted" })]);
            }
            json!({ "row": row["id"], "name": row["card"]["name"], "left": row["card"]["left"], "tone": row["card"]["tone"], "heading": heading, "line": row["card"]["line"] })
        }).collect();
        let ring = strip.iter().find(|row| row["card"]["left"].is_number()).unwrap_or(&strip[0]);
        // What needs you across them, each named by its account: at most two, the most pressing first.
        let mut insights: Vec<Value> = strip.iter().flat_map(|row| {
            row["card"]["insights"].as_array().cloned().unwrap_or_default().into_iter().map(|mut insight| {
                insight["words"].as_array_mut().unwrap().insert(0, json!({ "text": format!("{} · ", row["card"]["name"].as_str().unwrap_or_default()), "tone": "muted" }));
                insight["row"] = row["id"].clone();
                insight
            })
        }).collect();
        let rank = |insight: &Value| {
            let words = insight["words"].as_array().unwrap();
            (!words.iter().any(|word| word["tone"] == "danger"), words.iter().rev().find_map(|word| word["at"].as_f64()).unwrap_or(f64::MAX))
        };
        insights.sort_by(|a, b| rank(a).0.cmp(&rank(b).0).then(rank(a).1.total_cmp(&rank(b).1)));
        insights.truncate(2);
        json!({ "key": key, "rows": strip.iter().map(|row| row["id"].clone()).collect::<Vec<_>>(), "ring": ring["id"], "selected": selected["id"],
            "title": title, "dot": dot, "count": labs.len(), "summary": format!("{fine} of {} fine", labs.len()), "strip": marks, "insights": insights })
    };
    match sample {
        UsageSample::CardsFew => {
            let mut claude = row("claude#own", "claude", "Claude", "", "Max 20x", Vec::new(), json!({ "title": "Claude", "name": "Max 20x", "note": "Fills in once a session runs on this account" }));
            claude.as_object_mut().unwrap().remove("checked");
            let mut labs = vec![
                lab("Lab 07", 1.0, 0.8, false, false),
                lab("Lab 12", 0.82, 0.46, true, false),
                lab("Personal", 0.34, 0.2, false, false),
                lab("Studio", 0.12, 0.3, false, false),
            ];
            // Studio, last read three hours ago: all its readings old, as the box says.
            let studio = labs.last_mut().unwrap();
            let read = now - 3.0 * HOUR;
            for window in studio["windows"].as_array_mut().unwrap() {
                window["read"] = json!(read);
            }
            studio["card"]["asOf"] = json!([{ "text": "as of ", "at": read, "as": "time", "tone": "faint" }]);
            studio["card"]["stale"] = json!(true);
            studio["card"]["tip"].as_array_mut().unwrap().extend([sep.clone(), json!({ "text": "as of ", "at": read, "as": "time", "tone": "faint" })]);
            for line in studio["card"]["lines"].as_array_mut().unwrap() {
                line["stale"] = json!(true);
            }
            studio["usage"] = usage_display(studio, now);
            let codex = codex(false);
            // (Claude, with nothing read yet, has its ring already, empty.)
            let rail = json!([group(labs.clone()), single(&codex), single(&claude)]);
            let mut rows = vec![claude];
            rows.extend(labs);
            rows.push(codex);
            (rows, rail)
        }
        UsageSample::CardsPlans | UsageSample::CardsUnread => {
            let on = |mut row: Value, computer: &str| {
                row["boxes"] = json!([{ "key": format!("{computer}-key"), "name": computer, "here": true }]);
                row
            };
            let local = on(row("claude#mini-local", "claude", "Claude · Max", "mini-local", "Max 20x", vec![
                window("five_hour", "5-hour", 0.36, 2.2 * HOUR, 300),
                window("seven_day", "Weekly", 1.0, 1.4 * DAY, 10080),
            ], json!({ "title": "Claude · Max", "name": "Max" })), "mini-local");
            let serhat = on(row("claude#serhat-mbp", "claude", "Claude · Max", "serhat-mbp", "Max 20x", vec![
                window("five_hour", "5-hour", 0.12, 3.6 * HOUR, 300),
                window("seven_day", "Weekly", 0.88, 2.4 * DAY, 10080),
            ], json!({ "title": "Claude · Max", "name": "Max" })), "serhat-mbp");
            let mut devbox = on(row("claude#devbox", "claude", "Claude · Max 20x", "devbox", "Max 20x", Vec::new(), json!({ "title": "Claude · Max 20x", "name": "Max 20x", "note": "Fills in once a session runs on this account" })), "devbox");
            devbox.as_object_mut().unwrap().remove("checked");
            if matches!(sample, UsageSample::CardsUnread) {
                let rail = json!([group(vec![serhat.clone(), devbox.clone()]), single(&codex(false))]);
                return (vec![serhat, devbox, codex(false)], rail);
            }
            let rail = json!([group(vec![local.clone(), serhat.clone(), devbox.clone()]), single(&codex(false))]);
            (vec![local, serhat, devbox, codex(false)], rail)
        }
        UsageSample::CardsAsOf => {
            let read = now - 3.0 * HOUR;
            let mut only = row("antigravity#own", "antigravity", "Antigravity", "", "Pro", vec![
                window("gemini-5h", "Gemini · 5-hour", 0.35, 1.5 * HOUR, 300),
                window("gemini-weekly", "Gemini · Weekly", 0.52, 4.0 * DAY, 10080),
            ], json!({ "title": "Antigravity", "name": "Pro" }));
            for window in only["windows"].as_array_mut().unwrap() {
                window["read"] = json!(read);
            }
            only["usage"] = usage_display(&only, now);
            only["card"]["asOf"] = json!([{ "text": "as of ", "at": read, "as": "time", "tone": "faint" }]);
            // (All its readings old: the box says so of the card and of each line, and why: #5770.)
            only["card"]["stale"] = json!(true);
            only["card"]["note"] = json!("Antigravity's usage is read only while it runs.");
            for line in only["card"]["lines"].as_array_mut().unwrap() {
                line["stale"] = json!(true);
            }
            // Codex, current but for its week, last read three hours ago: only that line is old.
            let mut codex = codex(false);
            codex["windows"][1]["read"] = json!(read);
            codex["usage"] = usage_display(&codex, now);
            let week = &mut codex["card"]["lines"][1];
            week["stale"] = json!(true);
            week["words"].as_array_mut().unwrap().extend([sep.clone(), json!({ "text": "as of ", "at": read, "as": "time", "tone": "muted" })]);
            // (And each ring's own state, as a box from #5803 says it: Codex's 5-hour current, its week old.)
            say_ring_states(&mut only, now);
            say_ring_states(&mut codex, now);
            let rail = json!([single(&only), single(&codex)]);
            (vec![only, codex], rail)
        }
        UsageSample::CardsRead | UsageSample::CardsMixed => {
            let mut lines = vec![
                window("3p-5h", "Claude and GPT · 5-hour", 0.17, 3.3 * HOUR, 300),
                window("3p-weekly", "Claude and GPT · Weekly", 0.08, 6.8 * DAY, 10080),
                window("gemini-5h", "Gemini · 5-hour", 0.03, 3.9 * HOUR, 300),
                window("gemini-weekly", "Gemini · Weekly", 0.90, 3.2 * DAY, 10080),
            ];
            for (window, line) in &mut lines {
                line["title"] = window["title"].clone();
                // (Its parts, under a heading of its group, as the box says them: #5785.)
                let title = window["title"].as_str().unwrap_or_default().to_owned();
                if let Some((lead, span)) = title.rsplit_once(" · ") {
                    line["lead"] = json!(lead);
                    line["span"] = json!(span);
                    line["grouped"] = json!(true);
                }
                // (90% used: the box words it in warning, as it does from there.)
                if window["used"].as_f64() >= Some(0.9) {
                    line["tone"] = json!("warning");
                }
            }
            lines.swap(0, 2);
            lines.swap(1, 3);
            let mixed = sample == UsageSample::CardsMixed;
            let ages = if mixed { [40., 52., 40., 0.] } else { [1., 1., 1., 0.] };
            for ((window, line), minutes) in lines.iter_mut().zip(ages) {
                let read = now - minutes * MINUTE;
                window["read"] = json!(read);
                line["age"] = json!({"at":read,"as":"age","text":" old"});
                if minutes >= 30. {
                    line["stale"] = json!(true);
                } else {
                    line["freshUntil"] = json!(read + 30. * MINUTE);
                }
            }
            let mut only = row("antigravity#own", "antigravity", "Antigravity", "", "Pro", lines, json!({ "title": "Antigravity", "name": "Pro" }));
            only["card"]["freshness"] = json!([
                {"at":if mixed { now } else { now + 29. * MINUTE },"header":"1 of 4 limits current"},
                {"at":now + 30. * MINUTE,"header":"No current readings"}
            ]);
            say_ring_states(&mut only, now);
            let rail = json!([single(&only)]);
            (vec![only], rail)
        }
        UsageSample::Landing | UsageSample::LandingOut => {
            // Claude's two plans (Max, and Pro for the evenings), Codex, Antigravity and Grok Build.
            let five = if sample == UsageSample::LandingOut {
                window("five_hour", "Session", 1.0, 2.3 * HOUR, 300)
            } else {
                window("five_hour", "Session", 0.93, 2.3 * HOUR, 300)
            };
            let max = row("claude#max", "claude", "Claude · Max", "Max", "Max 20x", vec![
                five,
                window("seven_day", "Weekly", 0.64, 4.0 * DAY, 10080),
            ], json!({ "title": "Claude · Max", "name": "Max" }));
            let pro = row("claude#pro", "claude", "Claude · Pro", "Pro", "Pro", vec![
                window("five_hour", "Session", 0.12, 3.9 * HOUR, 300),
                window("seven_day", "Weekly", 0.2, 5.0 * DAY, 10080),
            ], json!({ "title": "Claude · Pro", "name": "Pro" }));
            let codex = codex(false);
            let gemini = row("antigravity#pro", "antigravity", "Antigravity", "", "Pro", vec![
                window("gemini-5h", "Gemini · 5-hour", 0.12, 4.2 * HOUR, 300),
                window("gemini-weekly", "Gemini · Weekly", 0.35, 3.0 * DAY, 10080),
            ], json!({ "title": "Antigravity", "name": "Pro" }));
            let grok = row("cursor#pro", "cursor", "Grok Build", "", "Pro", vec![
                window("cycle", "Monthly", 0.09, 6.0 * DAY, 43200),
            ], json!({ "title": "Grok Build", "name": "Pro" }));
            let rail = json!([group(vec![max.clone(), pro.clone()]), single(&codex), single(&gemini), single(&grok)]);
            (vec![max, pro, codex, gemini, grok], rail)
        }
        UsageSample::CardsEveryKind => {
            // (A month's window, as the box titles it, and one read `ago` minutes back: old past
            // half an hour, as the box says, with its age.)
            let monthly = |id: &str, used: f64, resets: f64| {
                let (mut window, mut line) = window(id, "Monthly", used, resets, 43200);
                window["span"] = json!("month");
                line["title"] = json!("Monthly");
                (window, line)
            };
            let read = |(mut window, mut line): (Value, Value), ago: f64| {
                let at = now - ago * MINUTE;
                window["read"] = json!(at);
                line["age"] = json!({ "at": at, "as": "age", "text": " old" });
                if ago >= 30. {
                    line["stale"] = json!(true);
                } else {
                    line["freshUntil"] = json!(at + 30. * MINUTE);
                }
                (window, line)
            };
            let (mut fable, mut fable_line) = window("seven_day_fable", "Weekly", 0.12, 4.0 * DAY, 10080);
            fable["title"] = json!("Fable · Weekly");
            fable["model"] = json!("Fable");
            fable_line["title"] = json!("Fable · Weekly");
            fable_line["lead"] = json!("Fable");
            fable_line["span"] = json!("Weekly");
            let claude = row("claude#max", "claude", "Claude Code · Max · sam@example.com", "", "Max", vec![
                read(window("five_hour", "Session", 0.18, HOUR + 22.0 * MINUTE, 300), 2.),
                read(window("seven_day", "Weekly", 0.43, 6.0 * DAY + 16.0 * HOUR, 10080), 2.),
                read((fable, fable_line), 2.),
            ], json!({ "title": "Claude Code · Max · sam@example.com", "name": "Max · sam@example.com" }));
            let mut codex = row("codex#plus", "codex", "Codex", "", "Plus", vec![read(monthly("monthly", 0.0, 29.0 * DAY + 23.0 * HOUR), 2.)], json!({ "title": "Codex", "name": "Plus" }));
            // (Its 5-hour, read six hours ago: started over since, no figure. Released apps still
            // read the header the box keeps sending them.)
            codex["card"]["unread"] = json!([{ "window": "primary", "title": "5-hour", "left": 1, "tone": "unknown", "stale": true,
                "words": [{ "text": "Started over, not read since", "tone": "muted" }] }]);
            let go = row("opencode#go", "opencode", "OpenCode Go", "", "Go", vec![
                read(window("rolling", "Session", 0.0, 5.0 * HOUR, 300), 2.),
                read(window("weekly", "Weekly", 1.0, 3.0 * DAY, 10080), 2.),
                read(monthly("monthly", 0.53, 15.0 * DAY + 5.0 * HOUR), 2.),
            ], json!({ "title": "OpenCode Go", "name": "Go" }));
            let cursor = row("cursor#pro", "cursor", "Grok Build", "", "Pro", vec![read(monthly("cycle", 0.2, 20.0 * DAY), 2.)], json!({ "title": "Grok Build", "name": "Pro" }));
            let gemini = row("antigravity#pro", "antigravity", "Antigravity", "", "Pro", vec![
                read(window("gemini-5h", "Gemini · 5-hour", 0.35, 3.0 * HOUR, 300), 40.),
                read(window("gemini-weekly", "Gemini · Weekly", 0.52, 4.0 * DAY, 10080), 2.),
            ], json!({ "title": "Antigravity", "name": "Pro" }));
            let mut rows = vec![claude, codex, go, cursor, gemini];
            for row in &mut rows {
                let windows = row["windows"].as_array().cloned().unwrap_or_default();
                for line in row["card"]["lines"].as_array_mut().unwrap() {
                    // (A model's limit, titled by its model as the box titles it: "Gemini · 5-hour".)
                    let named = windows.iter().find(|window| window["id"] == line["window"]).and_then(|window| window["title"].as_str()).filter(|title| title.contains(" · "));
                    if let Some(named) = named {
                        line["title"] = json!(named);
                    }
                    let title = line["title"].as_str().unwrap_or_default().to_owned();
                    if let Some((lead, span)) = title.rsplit_once(" · ") {
                        line["lead"] = json!(lead);
                        line["span"] = json!(span);
                    }
                }
                // (As the box words it for released apps: how many are current, until when.)
                let lines = row["card"]["lines"].as_array().unwrap();
                let total = lines.len() + row["card"]["unread"].as_array().map_or(0, Vec::len);
                let current = lines.iter().filter(|line| line["stale"] != true).count();
                row["card"]["freshness"] = json!([
                    { "at": now, "header": format!("{current} of {total} limits current") },
                    { "at": now + 28.0 * MINUTE, "header": "No current readings" },
                ]);
                row["usage"] = usage_display(row, now);
                say_ring_states(row, now);
            }
            let rail = json!(rows.iter().map(|row| single(row)).collect::<Vec<_>>());
            (rows, rail)
        }
        UsageSample::CardsFable => {
            let reset = 2.0 * DAY;
            let (mut five, mut five_line) = window("five_hour", "Session", 0.42, MINUTE, 300);
            five["read"] = json!(now - 10.0 * MINUTE);
            five["used"] = json!(0);
            five["expired"] = json!(true);
            five.as_object_mut().unwrap().remove("resetsAt");
            five_line["stale"] = json!(true);
            five_line["left"] = json!(1);
            five_line["tone"] = json!("unknown");
            five_line["words"] = json!([{ "text": "Started over, not read since", "tone": "muted" }]);
            five_line.as_object_mut().unwrap().remove("resets");
            let (week, week_line) = window("seven_day", "Weekly", 0.43, reset, 10080);
            let (mut fable, mut fable_line) = window("seven_day_fable", "Weekly", 0.0, reset, 10080);
            fable["title"] = json!("Fable · Weekly");
            fable["model"] = json!("Fable");
            fable_line["title"] = json!("Fable · Weekly");
            fable_line["lead"] = json!("Fable");
            fable_line["span"] = json!("Weekly");
            let mut account = row("claude#max", "claude", "Claude Code · Max · sam@example.com", "Max", "Max", vec![
                (five, five_line),
                (week, week_line),
                (fable, fable_line),
            ], json!({
                "title": "Claude Code · Max · sam@example.com",
                "name": "Max · sam@example.com",
                "freshness": [
                    { "at": now, "header": "2 of 3 limits current" },
                    { "at": now + 28.0 * MINUTE, "header": "No current readings" }
                ],
            }));
            for line in account["card"]["lines"].as_array_mut().unwrap() {
                if line["stale"] != json!(true) {
                    line["freshUntil"] = json!(now + 28.0 * MINUTE);
                }
            }
            let rail = json!([single(&account)]);
            (vec![account], rail)
        }
        _ => {
            let (max, twenty, codex) = (claude_max(), claude_twenty(), codex(true));
            let mut labs = vec![
                lab("Lab 07", 1.0, 0.8, false, false),
                lab("Lab 12", 0.82, 0.46, true, false),
                lab("Research", 0.69, 0.5, false, false),
            ];
            let lefts = [0.36, 0.42, 0.47, 0.53, 0.58, 0.61, 0.66, 0.7, 0.74, 0.79, 0.83, 0.88, 0.92, 1.0];
            for (ix, left) in lefts.iter().enumerate() {
                labs.push(lab(&format!("Lab {:02}", ix + 20), 1.0 - left, 0.3, false, false));
            }
            for name in ["Lab 08", "Lab 13", "Lab 17"] {
                labs.push(lab(name, 0.0, 0.0, false, true));
            }
            if matches!(sample, UsageSample::CardsTall | UsageSample::CardsRingLow) {
                labs[2] = row("antigravity#research", "antigravity", "Antigravity · Research", "Research", "Pro", vec![
                    window("3p-5h", "Claude and GPT · 5-hour", 0.17, 3.3 * HOUR, 300),
                    window("3p-weekly", "Claude and GPT · Weekly", 0.08, 6.8 * DAY, 10080),
                    window("gemini-5h", "Gemini · 5-hour", 0.69, 3.0 * HOUR, 300),
                    window("gemini-weekly", "Gemini · Weekly", 0.5, 5.0 * DAY, 10080),
                ], json!({ "title": "Antigravity · Research", "name": "Research", "inUse": false, "resets": codex["card"]["resets"] }));
            }
            let (mut max, mut twenty) = (max, twenty);
            if sample == UsageSample::CardsSaid {
                twenty["card"]["action"] = json!({ "id": "sign-in", "label": "Sign In" });
                // (As the box says it, card and strip alike: Max's row shows its week.)
                max["card"]["line"] = json!("seven_day");
                max["card"]["tip"] = json!([{ "text": "This Mac" }, sep, { "text": "Weekly" }]);
            }
            let mut claude = group(vec![max.clone(), twenty.clone()]);
            if sample == UsageSample::CardsSaid {
                let twenties = claude["insights"].as_array().unwrap().iter().filter(|insight| insight["row"] == twenty["id"]).cloned().collect::<Vec<_>>();
                claude["insights"] = json!(twenties);
            }
            if sample == UsageSample::CardsOneOld {
                // (Antigravity, last read three hours ago: all its readings old, as the box says.)
                let read = now - 3.0 * HOUR;
                for lab in &mut labs {
                    for window in lab["windows"].as_array_mut().unwrap() {
                        window["read"] = json!(read);
                    }
                    lab["card"]["asOf"] = json!([{ "text": "as of ", "at": read, "as": "time", "tone": "faint" }]);
                    lab["card"]["stale"] = json!(true);
                    for line in lab["card"]["lines"].as_array_mut().unwrap() {
                        line["stale"] = json!(true);
                    }
                    lab["usage"] = usage_display(lab, now);
                }
            }
            let rail = json!([claude, single(&codex), group(labs.clone())]);
            let mut rows = vec![max, twenty, codex];
            rows.extend(labs);
            if sample == UsageSample::CardsOneOld {
                for row in &mut rows {
                    say_ring_states(row, now);
                }
            }
            (rows, rail)
        }
    }
}

/// The quiet line of a page showing a computer's data while it isn't answering
/// (`kuvo/computers/stale`), in the box's words: offline where it's listed away, else from what the
/// page saw; times on this computer's clock.
pub fn stale(areas: &Areas, more: Vec<Value>, now: f64, query: &dyn Fn(&str) -> Option<String>) -> (u16, Value) {
    let mut computers = said_more(listed(areas), areas, now);
    computers.extend(more);
    let when = |at: f64| {
        let day = |ms: f64| { let seconds = (ms / 1000.) as i64; (seconds + crate::pasted::utc_offset(seconds)).div_euclid(86_400) };
        let clock = crate::time::clock(at);
        match day(now) - day(at) {
            ..=0 => clock,
            1 => format!("yesterday at {clock}"),
            _ => crate::time::when(at, now).split(',').next().unwrap_or_default().to_owned(),
        }
    };
    let line = |computer: &Value, seen: &str, since: Option<f64>, tried: bool| {
        let (key, name) = (computer["key"].clone(), computer["name"].as_str().unwrap_or_default());
        let away = computer["reach"] == json!("away");
        let from = since.map(|since| format!("showing data from {}", when(since)));
        let mut line = json!({ "computer": key, "name": name });
        match (away, seen) {
            (_, "never") => {
                line["state"] = json!("unreached");
                line["words"] = json!(format!("Can’t reach {name} yet"));
                line["title"] = json!(format!("Can’t reach {name} yet"));
                line["detail"] = json!("Make sure it’s online, then try again.");
                line["writes"] = json!(!away);
            }
            (true, _) => {
                let words: Vec<String> = [Some(format!("{name} is offline")), from, Some("changes aren’t available while it’s offline".into())].into_iter().flatten().collect();
                line["state"] = json!("offline");
                line["words"] = json!(words.join(" · "));
                let short: Vec<String> = [Some("Offline".to_owned()), since.map(|since| format!("data from {}", when(since)))].into_iter().flatten().collect();
                line["short"] = json!(short.join(" · "));
                line["writes"] = json!(false);
            }
            (false, "slow") => {
                line["state"] = json!("updating");
                line["words"] = json!(format!("Updating from {name}…"));
                line["writes"] = json!(true);
            }
            _ => {
                let words: Vec<String> = [Some(format!("Couldn’t refresh from {name}")), from].into_iter().flatten().collect();
                line["state"] = json!("failed");
                line["words"] = json!(words.join(" · "));
                line["writes"] = json!(true);
            }
        }
        // (How its own page says it.)
        if away {
            let heard = computer["lastSeen"].as_f64().or(since);
            let since_when = heard.map(|at| format!(" since {}", when(at))).unwrap_or_default();
            let was = match (since, heard) {
                _ if seen == "never" => String::new(),
                (Some(shown), Some(heard)) if heard - shown > 600_000. => {
                    let said = when(shown);
                    format!(" This is how it was {}.", if said.starts_with("yesterday") { said } else if said.starts_with(|first: char| first.is_ascii_digit()) { format!("at {said}") } else { format!("on {said}") })
                }
                (None, None) => " This is how it was last.".into(),
                _ => " This is how it was then.".into(),
            };
            let words = match areas.messages_waiting {
                0 => "Kuvo keeps trying.".to_owned(),
                1 => "Kuvo keeps trying, and 1 message waits for it.".to_owned(),
                waiting => format!("Kuvo keeps trying, and {waiting} messages wait for it."),
            };
            line["away"] = if areas.asleep {
                json!({ "line": format!("Asleep{since_when}.{was}") })
            } else {
                json!({ "line": format!("Not answering{since_when}.{was}"), "check": { "title": format!("Check that {name} is on and online"), "words": words, "retry": "Try Now" } })
            };
        }
        if line["state"] != json!("updating") {
            line["retry"] = json!("Try Again");
            line["retrying"] = json!("Refreshing…");
            if tried {
                line["tried"] = json!("Tried just now");
            }
        }
        line
    };
    // (As the box has it: a sandbox on standby is available, and one whose plan ended says so itself.)
    let says_itself = |computer: &Value| computer["sandbox"].get("standby").is_some() || computer["sandbox"]["state"] == json!("ended");
    let others = computers.iter().filter(|computer| computer["here"] != json!(true));
    let lines: Vec<Value> = match query("computer") {
        Some(key) => {
            let Some(computer) = others.clone().find(|computer| computer["key"] == json!(key)) else {
                return (404, json!({ "message": "That isn’t one of your other computers." }));
            };
            let Some(seen) = query("seen").filter(|seen| matches!(seen.as_str(), "failed" | "slow" | "never")) else {
                return (400, json!({ "message": "Say what was seen: failed, slow or never." }));
            };
            if computer["sandbox"].get("standby").is_some() {
                let never = seen == "never";
                let name = computer["name"].as_str().unwrap();
                let waking = format!("Waking {name}…");
                let mut line = json!({"computer":key, "name":name, "writes":!never, "retrying":waking,
                    "state": if never { "wake" } else { "standby" }, "words": if never { waking.as_str() } else { "Asleep" }});
                if query("tried").as_deref() == Some("1") {
                    line["words"] = json!(format!("Couldn’t wake {name}"));
                    line["retry"] = json!("Retry");
                }
                return (200, json!({"lines":[line]}));
            }
            if says_itself(computer) {
                return (200, json!({ "lines": [] }));
            }
            vec![line(computer, &seen, query("since").and_then(|since| since.parse().ok()), query("tried").as_deref() == Some("1"))]
        }
        None => others.filter(|computer| computer["reach"] == json!("away") && !says_itself(computer)).map(|computer| line(computer, "failed", computer["lastSeen"].as_f64(), false)).collect(),
    };
    (200, json!({ "lines": lines }))
}

/// What a box says of removing Kuvo from its computer (`kuvo/removal`, #5111), as a sample:
/// `name` the computer, `main` the one taking its role where it's the main computer, `dirty`
/// with two worktrees of uncommitted work, `mac` with Kuvo Code.app still in Applications.
pub fn removal_sheet(name: &str, main: Option<&str>, dirty: bool, mac: bool) -> Value {
    let home = "~/.kuvo-code";
    let (its, their, again, here) = if mac { ("my", "your", "Install Kuvo again", "here") } else { ("its", "its", "Add it again", "there") };
    let mut sheet = json!({
        "computer": name,
        "title": if mac { "Remove Kuvo from this Mac?".to_owned() } else { format!("Remove {name}?") },
        "line": format!("Kuvo stops {here} and no longer starts by itself. Your project folders and your own coding agents are never touched."),
        "choices": [
            { "id": "keep", "title": format!("Keep {its} sessions and bots"), "line": format!("They stay in {home}, with {their} settings and Vault. {again} and they’re back; accounts you added {here} need signing in again.") },
            { "id": "all", "title": "Delete everything", "line": "Sessions, bots, settings, the Vault, sign-ins and the worktrees Kuvo made are gone for good.", "size": "1.4 GB" },
        ],
        "uncommitted": [],
        "button": "Remove",
        "done": if mac { json!({
            "keep": { "title": format!("Kuvo was removed from {name}"), "line": format!("Your sessions and bots stay in {home}.") },
            "all": { "title": format!("Kuvo was removed from {name}"), "line": "Everything Kuvo kept on this Mac is gone." },
        }) } else { json!({
            "keep": { "title": format!("{name} left your setup"), "line": format!("Kuvo stopped on {name} for good. Its sessions and bots stay in {home} there.") },
            "all": { "title": format!("{name} left your setup"), "line": format!("Kuvo stopped on {name}, and everything it kept there is being deleted.") },
        }) },
    });
    if let Some(main) = main {
        sheet["mainMoves"] = json!(format!("The main role moves to {main} first."));
    }
    if dirty {
        sheet["uncommitted"] = json!([
            { "project": "kuvo-ai", "worktree": "gentle-otter-2", "files": 4, "path": format!("{}/.kuvo-code/data/opencode/worktree/a51f30/gentle-otter-2", super::HOME), "line": "kuvo-ai · gentle-otter-2 · 4 files" },
            { "project": "recipes", "worktree": "quiet-river", "files": 1, "path": format!("{}/.kuvo-code/data/opencode/worktree/9c02e1/quiet-river", super::HOME), "line": "recipes · quiet-river · 1 file" },
        ]);
        sheet["discard"] = json!("Permanently delete uncommitted changes in 2 worktrees");
    }
    if mac {
        sheet["trash"] = json!({ "keep": format!("Your sessions and bots stay in {home}, and the app is in the Trash."), "all": "Everything Kuvo kept on this Mac is gone, and the app is in the Trash." });
    }
    sheet
}
