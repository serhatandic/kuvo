//! What a conversation's Activity card can have to say, a case each: a busy bot, a session with one
//! command running, nothing at all, something waiting, failed or away, many of everything, few of
//! them. The shots draw each one (`activity-case-<name>`), and its lists (`activity-list-<name>`).

use serde_json::{Value, json};

use super::StandIn;

/// The bot the busy cases are, and its conversation; the others are a session's.
pub const BOT: (&str, &str) = ("bot_mira", "ses_mira");
pub const SESSION: &str = "ses_signup";

/// Every case, by name.
pub const CASES: [&str; 19] = [
    "busy", "one-command", "new", "at-rest", "waiting", "failed", "three", "forty", "long-titles", "two-pictures", "thirty-pictures", "away",
    "near-limit", "wakes-late", "narrow", "thousands", "when-back", "morning", "morning-many",
];

/// Whether `case` is a bot's conversation.
pub fn is_bot(case: &str) -> bool {
    !matches!(case, "one-command" | "new" | "two-pictures" | "thirty-pictures" | "near-limit")
}

const MINUTE: f64 = 60_000.;
const HOUR: f64 = 60. * MINUTE;

const AT_WORK: [(&str, f64, &str); 5] = [
    ("Cart: keep it when a card is declined", 12., "claude-code"), ("Search: match singular and plural", 31., "codex-cli"),
    ("Invoices: one total in every currency", 48., "claude-code"), ("Installer: ask before it closes the app", 60., "claude-code"),
    ("Shop: load the pictures as you scroll", 65., "codex-cli"),
];

const FINISHED: [(&str, f64); 8] = [
    ("Receipts: show the tax once", 2.), ("Shop: a calmer empty cart", 3.), ("Reports: the week starts on Monday", 5.), ("Sign-in: remember the last address", 9.),
    ("Search: ignore accents", 24.), ("Orders: print two on a page", 25.), ("Mail: one message for each order", 48.), ("Prices: round the same way everywhere", 49.),
];

/// Its wake-ups: what, how often, in how many minutes; then its checks.
const WAKES: [(&str, Option<&str>, f64); 2] = [("Hourly heartbeat", Some("1h"), 7.), ("Check the nightly build and the reviews still open", None, 21.)];
const CHECKS: [(&str, &str, f64); 11] = [
    ("Watch the tests after merge 412", "10m", 1.), ("Watch free disk space on mini", "10m", 7.), ("Watch memory on mini", "5m", 2.),
    ("Watch the queue for new reports", "5m", 4.), ("Watch the certificate of the shop", "1d", 540.), ("Watch the beta channel", "30m", 18.),
    ("Watch the crash rate", "30m", 26.), ("Watch the mirror in Oslo", "1h", 41.), ("Watch the price feed", "10m", 8.),
    ("Watch failed payments", "10m", 3.), ("Watch the status page", "15m", 11.),
];

const FILES: [(&str, &str, f64); 8] = [
    ("release-notes.md", "document", 9.), ("cart-review.md", "document", 60.), ("declined-cards.csv", "download", 65.), ("currency-table.json", "code", 180.),
    ("search-plurals.md", "document", 300.), ("installer-steps.md", "document", 1440.), ("weekly-report.pdf", "document", 2880.), ("totals.ts", "code", 2900.),
];

fn session(ix: usize, title: &str, state: &str, since: f64, provider: &str) -> Value {
    json!({ "session": format!("ses_case_{ix}"), "title": title, "state": state, "since": since, "provider": provider })
}

fn at_work(count: usize, now: f64) -> Vec<Value> {
    AT_WORK.iter().cycle().take(count).enumerate().map(|(ix, (title, since, provider))| session(ix, title, "working", now - since * MINUTE, provider)).collect()
}

fn command(title: &str, line: &str, minutes: f64, now: f64) -> Value {
    json!({ "id": "sh_case", "title": title, "command": line, "started": now - minutes * MINUTE })
}

/// A made-up screen of the shop, a different one for each.
fn picture(ix: usize) -> Vec<u8> {
    const LOOKS: [([u8; 3], [u8; 3]); 6] = [
        ([20, 20, 23], [65, 112, 226]), ([246, 244, 239], [217, 228, 220]), ([16, 16, 20], [73, 168, 118]), ([255, 255, 255], [241, 201, 168]), ([27, 35, 64], [232, 181, 98]),
        ([238, 241, 246], [58, 100, 216]),
    ];
    let (page, accent) = LOOKS[ix % LOOKS.len()];
    let image = image::RgbImage::from_fn(288, 180, |x, y| {
        let card = (24..264).contains(&x) && (64..156).contains(&y) && (x / 84 + ix as u32) % 3 != 1;
        let heading = (24..120).contains(&x) && (28..40).contains(&y);
        image::Rgb(if card || heading { accent } else { page })
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).expect("a picture");
    out.into_inner()
}

fn outputs(stand_in: &StandIn, session: &str, files: usize, pictures: usize, newest: f64, now: f64) {
    // (Its box counts them all, and its pictures apart.)
    stand_in.enable_output_kind_filter();
    let at = |minutes: f64| (now - minutes * MINUTE) / 1000.;
    // (The latest first, as its box lists them.)
    for ix in 0..files {
        let (name, kind, minutes) = FILES[ix % FILES.len()];
        let name = if ix < FILES.len() { name.to_owned() } else { format!("{}-{name}", ix / FILES.len()) };
        stand_in.add_output(session, json!({
            "id": format!("art_file_{ix:019}"), "path": format!("/Users/sam/Projects/shop/notes/{name}"), "name": name, "kind": kind, "type": "text/plain",
            "latest": { "n": 1 }, "updated": at(minutes + 2880. * (ix / FILES.len()) as f64),
        }), b"notes");
    }
    for ix in 0..pictures {
        let name = format!("shop-{}.png", ix + 1);
        stand_in.add_output(session, json!({
            "id": format!("art_pic_{ix:020}"), "path": format!("/Users/sam/Projects/shop/shots/{name}"), "name": name, "kind": "image", "type": "image/png",
            "latest": { "n": 1 }, "updated": at(newest + 6. * ix as f64),
        }), &picture(ix));
    }
}

/// How full its context is, in thousands of tokens of a million, summarized at 250k.
fn context(stand_in: &StandIn, session: &str, used: u64) {
    stand_in.set_context(session, json!({ "used": used * 1000, "window": 1_000_000, "summarizeAt": 250_000 }));
    stand_in.set_summarize(session, json!({
        "kind": "text", "label": "Summarize at", "suffix": "k", "placeholder": "400k", "value": "250", "can": true, "canFollow": true,
        "followTitle": "Follow Settings", "line": "Summarizes at 250k", "effective": 250_000, "maxTokens": 1_000_000,
    }));
}

/// `case` as its box would say it at `now`.
pub fn set(stand_in: &StandIn, case: &str, now: f64) {
    if !is_bot(case) {
        return conversation(stand_in, case, now);
    }
    let (bot, session_id) = BOT;
    let mut rows = at_work(match case { "at-rest" => 0, "three" => 3, "forty" => 40, "away" => 2, "failed" => 1, "waiting" => 2, _ => 4 }, now);
    let mut commands = vec![command("Follow the merge log", "tail -f ~/shop/merges/after-412/summary.log", 24., now)];
    let (mut finished, mut side) = (60, Some("Naming the release"));
    let mut activity = json!({});
    match case {
        "at-rest" => commands.clear(),
        "waiting" => rows.push(session(8, "Invoices: one total in every currency", "asking", now - 4. * MINUTE, "claude-code")),
        "three" => finished = 4,
        "thousands" => finished = 2_134,
        "morning-many" => finished = 260,
        "long-titles" => {
            rows = vec![
                session(0, "Checkout on small screens: keep the total and the pay button in view while the keyboard is open", "working", now - 12. * MINUTE, "claude-code"),
                session(1, "Two currencies in one order: work out what the refund should say", "working", now - 2. * HOUR, "grok"),
            ];
            commands = vec![command("Wait for the full test run on windows-pc to end", "gh run watch", 60., now)];
            side = Some("What to call the release after the next one");
        }
        "away" => {
            let mut away = session(9, "Installer: ask before it closes the app", "working", now - 3. * HOUR, "claude-code");
            away["computer"] = json!("key_windows");
            away["lastSeen"] = json!(now - 2. * HOUR);
            activity["lastSeenSessions"] = json!([away]);
            activity["awayWords"] = json!("windows-pc last seen 2h ago");
        }
        _ => {}
    }
    if !matches!(case, "busy" | "at-rest" | "long-titles" | "narrow") {
        side = None;
    }
    let mut work: Vec<Value> = (0..finished).map(|ix| {
        let (title, hours) = FINISHED[ix % FINISHED.len()];
        json!({
            "session": format!("ses_case_done{ix}"), "title": title, "state": "finished", "folder": "/Users/sam/Projects/shop", "startedBy": bot, "depth": 1, "acknowledged": true,
            "provider": if ix % 3 == 0 { "codex-cli" } else { "claude-code" }, "started": now - (hours + 1. + 50. * (ix / FINISHED.len()) as f64) * HOUR, "tokens": 0, "ended": now - (hours + 50. * (ix / FINISHED.len()) as f64) * HOUR,
        })
    }).collect();
    if case == "failed" {
        work.insert(0, json!({
            "session": "ses_case_failed", "title": "Search: match singular and plural", "state": "failed", "folder": "/Users/sam/Projects/shop", "startedBy": bot, "depth": 1, "acknowledged": false,
            "provider": "codex-cli", "started": now - 45. * MINUTE, "tokens": 0, "ended": now - 20. * MINUTE,
        }));
    }
    // Back in the morning: some of it needs you, some failed, some ended since you last looked.
    if case.starts_with("morning") {
        rows = vec![session(0, "Invoices: one total in every currency", "asking", now - 4. * MINUTE, "claude-code")];
        rows.extend((1..4).map(|ix| { let (title, since, provider) = AT_WORK[ix]; session(ix, title, "working", now - since * MINUTE, provider) }));
        let since = if case == "morning" { 5 } else { 200 };
        for (ix, row) in work.iter_mut().enumerate().take(since.min(finished)) {
            row["group"] = json!("new");
            let ended = now - (ix as f64 * if since == 5 { 70. } else { 2.5 } + 6.) * MINUTE;
            (row["ended"], row["started"]) = (json!(ended), json!(ended - HOUR));
            if ix == 3 { row["state"] = json!("stopped"); }
        }
        for (ix, (title, minutes)) in [("Tests: the slow ones on Windows", 48.), ("Mirror: copy the pictures to Oslo", 312.)].into_iter().enumerate() {
            work.push(json!({ "session": format!("ses_case_failed{ix}"), "title": title, "state": "failed", "folder": "/Users/sam/Projects/shop", "startedBy": bot, "depth": 1, "acknowledged": false,
                "provider": "codex-cli", "started": now - (minutes + 30.) * MINUTE, "tokens": 0, "ended": now - minutes * MINUTE }));
        }
    }
    activity["asking"] = json!(rows.iter().filter(|row| row["state"] == "asking").count());
    activity["working"] = json!(rows.iter().filter(|row| row["state"] == "working").count());
    activity["sessions"] = json!(rows);
    stand_in.set_bot_work(bot, work);
    let subagents: Vec<Value> = [("Read the payment code", 3., "claude-code"), ("Try the plural rules on real names", 6., "codex-cli")].iter().enumerate()
        .filter(|_| case != "at-rest")
        .map(|(ix, (title, minutes, provider))| json!({ "session": format!("ses_case_sub{ix}"), "title": title, "since": now - minutes * MINUTE, "provider": provider })).collect();
    let done = if case == "thousands" { 1_287 } else { 102 - subagents.len() };
    stand_in.set_background(session_id, json!({ "commands": commands, "subagents": subagents, "activity": activity }), &[]);
    stand_in.set_subagents_done(session_id, (0..done).map(|ix| json!({
        "session": format!("ses_case_subdone{ix}"), "title": "Read the shop's tests", "started": now - (ix as f64 + 3.) * HOUR, "ended": now - (ix as f64 + 2.) * HOUR,
        "state": "finished", "provider": if ix % 2 == 0 { "claude-code" } else { "codex-cli" },
    })).collect());
    if case == "when-back" {
        // One at a time of day, one that waits until you're back at a computer, and no checks.
        let wake = |id: &str, due: f64, every: Option<&str>, summary: &str| json!({ "id": id, "due": due, "every": every, "summary": summary, "cancelKey": id });
        stand_in.set_bot_wakes(bot, vec![
            wake("daily", (now + 45. * MINUTE) / 1000., Some("1d"), "Check the staging error rate"),
            wake("back", kuvo_protocol::display_words::WHEN_BACK as f64, None, "Ask which sign-up page to keep"),
        ], Vec::new());
    } else {
        stand_in.set_bot_wakes(bot,
            WAKES.iter().enumerate().map(|(ix, (summary, every, minutes))| {
                let mut wake = json!({ "id": format!("case{ix}"), "due": (now + minutes * MINUTE) / 1000., "summary": summary, "cancelKey": format!("case{ix}") });
                if let Some(every) = every { wake["every"] = json!(every); }
                wake
            }).collect(),
            CHECKS.iter().enumerate().map(|(ix, (summary, every, minutes))| json!({ "letters": format!("c{ix}"), "next": (now + minutes * MINUTE) / 1000., "every": every, "summary": summary })).collect());
    }
    outputs(stand_in, session_id, 41, if matches!(case, "busy" | "at-rest" | "narrow") { 14 } else { 0 }, 5., now);
    if let Some(title) = side {
        stand_in.add_side_chat(session_id, "ses_case_side", title, false, Vec::new(), now - 3. * HOUR);
    }
    context(stand_in, session_id, 113);
}

/// The cases that are a session's own conversation.
fn conversation(stand_in: &StandIn, case: &str, now: f64) {
    let commands = match case {
        "one-command" => vec![command("Start the dev server", "npm run dev -- --port 4100", 4., now)],
        "near-limit" => vec![command("Start the dev server", "npm run dev", 120., now)],
        _ => vec![],
    };
    stand_in.set_background(SESSION, json!({ "commands": commands, "subagents": [] }), &[]);
    let (files, pictures, newest, used) = match case {
        "one-command" => (2, 0, 0., 38),
        "two-pictures" => (3, 2, 1., 71),
        "thirty-pictures" => (12, 30, 5., 204),
        "near-limit" => (9, 0, 0., 238),
        _ => (0, 0, 0., 0),
    };
    outputs(stand_in, SESSION, files, pictures, newest, now);
    context(stand_in, SESSION, used);
    stand_in.set_queue(SESSION, vec![]);
}
