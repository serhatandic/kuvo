//! A sandbox whose plan ended, as its box says it in each state it can be in (`rental_shown/ended.rs`
//! there): for tests and shots.

use kuvo_box::BoxClient;
use kuvo_box::messages::{Away, AwayComputer};
use kuvo_protocol::asleep;
use serde_json::{Value, json};

use super::cloud::{Cloud, Licence, Sandbox};

/// The states, by name.
pub const STATES: &[&str] = &[
    "bots", "two-days", "last-day", "no-bots", "one-bot", "many-bots", "yearly", "given", "saving", "exporting", "verifying", "saved", "failed",
    "payment", "stuck", "unknown", "main", "elsewhere", "before",
];

/// More of them: how many bots there are, their names and looks, long names, two sandboxes at once.
pub const MANY_STATES: &[&str] = &["two-bots", "three-bots", "five-bots", "six-bots", "hundred", "long-names", "other-names", "same-names", "no-look", "long-sandbox"];

const NAMES: [&str; 5] = ["Juno", "Wren", "Scout", "Otto", "Ada"];
const LONG: &str = "Workspace_for_the_quarterly_release_notes_and_everything_around_them";

/// The first few bots there by their names, and how many there are in all.
fn living(state: &str) -> (Vec<&'static str>, usize) {
    let first = |count: usize| (NAMES[..count.min(5)].to_vec(), count);
    match state {
        "no-bots" | "long-sandbox" => first(0),
        "one-bot" => first(1),
        "two-bots" => first(2),
        "three-bots" => first(3),
        "five-bots" => first(5),
        "six-bots" => first(6),
        "many-bots" => first(20),
        "hundred" => first(100),
        "long-names" => (vec!["Quarterly_Release_Notes_And_Changelog_Keeper", "The one that reads every support mail twice", "Juno", "Accounts and invoices for the whole company", "Otto"], 100),
        "other-names" => (vec!["שומר הלילה", "👩‍👩‍👧 Family 🌿", "حارس الإصدارات", "夜の見張り番"], 4),
        "same-names" => (vec!["Juno", "Juno", "Wren"], 3),
        _ => first(4),
    }
}

fn bots(state: &str) -> Value {
    const LOOKS: [[&str; 2]; 5] = [["amber", "squircle"], ["mint", "bloom"], ["coral", "gem"], ["violet", "pebble"], ["sky", "dome"]];
    living(state).0.iter().zip(LOOKS).enumerate().map(|(at, (name, [color, shape]))| {
        let mut bot = json!({ "id": format!("bot_{at}"), "name": name, "look": { "color": color, "shape": shape, "face": "calm" } });
        if at == 2 { bot["look"]["material"] = json!("glass"); }
        // (Its look couldn't be read here.)
        if at == 1 && state == "no-look" { bot.as_object_mut().map(|bot| bot.remove("look")); }
        bot
    }).collect()
}

/// What its box says of it, and its row among your computers.
pub fn says(state: &str) -> (Value, Value) {
    let name = if state == "long-sandbox" { LONG } else { "Sandbox" };
    let (left, until) = match state {
        "last-day" => ("1 day left", "tomorrow at 10:20"),
        "two-days" => ("2 days left", "17 November 2026"),
        _ => ("3 days left", "17 November 2026"),
    };
    let tone = if matches!(state, "last-day" | "main") { "urgent" } else { "quiet" };
    let line = match state { "saving" => "Plan ended · Saving its files…".to_owned(), "main" => "Plan ended · Still your main computer".into(), _ => format!("Plan ended · {left}") };
    let kept = format!("Everything on {name} is kept until {until}");
    let (said, over) = match state {
        "payment" => ("Its last payment failed. Pay it before then and it comes back as it was. After that, it’s deleted.", "Its last payment failed. Pay it and it comes back as it was."),
        "stuck" => ("It can’t be brought back right now. Export your files before then. After that, it’s deleted.", "It can’t be brought back right now. Export your files before then."),
        "unknown" => ("After that, it’s deleted.", "After that, it’s deleted."),
        _ => ("Resubscribe before then and it comes back as it was. After that, it’s deleted.", "Resubscribe and it comes back as it was."),
    };
    let (names, count) = living(state);
    let title = if count == 0 { asleep::title(&[name], 1) } else { asleep::title(&names, count) };
    let label = match state { "yearly" => "Resubscribe · $490 a year", "given" => "Resubscribe · Free", _ => "Resubscribe · $49 a month" };
    let mut page = json!({ "line": { "words": line, "tone": tone }, "title": title, "words": format!("{kept}. {said}"), "bots": bots(state),
        "button": { "label": label, "does": "resubscribe", "ready": !matches!(state, "saving" | "unknown") }, "export": { "label": "Export Data", "ready": state != "saving" } });
    if count > 0 { page["botCount"] = json!(count); }
    let mut banner = json!({ "title": kept, "words": over, "deletesAt": "2026-11-17T09:20:00.000Z", "fileName": "Sandbox-export-2026-11-14.tar", "exportLabel": "Export Data", "resubscribeLabel": "Resubscribe" });
    let mut without = |fields: &[&str]| fields.iter().for_each(|field| { banner.as_object_mut().map(|banner| banner.remove(*field)); });
    match state {
        "payment" => {
            page["button"] = json!({ "label": "Update Payment", "does": "billing", "ready": true });
            without(&["resubscribeLabel"]);
            banner["billingLabel"] = json!("Update Payment");
        }
        "stuck" => {
            page.as_object_mut().map(|page| page.remove("button"));
            without(&["resubscribeLabel"]);
        }
        "unknown" => without(&["resubscribeLabel"]),
        "elsewhere" => {
            page.as_object_mut().map(|page| page.remove("export"));
            page["note"] = json!("Export it from Studio, which holds your Kuvo Account.");
            without(&["exportLabel"]);
            banner["exportNote"] = page["note"].clone();
        }
        "saving" => {
            let next = "Once that’s done, you can resubscribe and it comes back as it was, or export its files.";
            page["words"] = json!(format!("Kuvo is saving everything on Sandbox. {next}"));
            banner = json!({ "title": "Kuvo is saving everything on Sandbox", "words": next, "deletesAt": "", "fileName": "" });
        }
        "main" => {
            page = json!({ "line": page["line"], "title": "Sandbox is still your main computer",
                "words": "Its plan ended, and its files can’t be exported any more. Open Kuvo on another of your computers and that one takes over. Sandbox is deleted then, or on 24 November 2026 at the latest." });
            banner = json!({ "title": "Sandbox is still your main computer", "words": "Its plan ended. Open Kuvo on another of your computers and that one takes over. Sandbox is deleted then, or on 24 November 2026 at the latest.",
                "deletesAt": "2026-11-24T09:20:00.000Z", "fileName": "", "heading": "Still your main computer" });
        }
        _ => {}
    }
    if state == "last-day" { banner["heading"] = json!(line); }
    if state == "before" {
        // (A box from before the page: its older words.)
        banner = json!({ "title": "Plan ended — Sandbox deletes on 17 November 2026 (3 days left)", "deletesAt": "2026-11-17T09:20:00.000Z", "fileName": "Sandbox-export-2026-11-14.tar", "exportLabel": "Export Data", "resubscribeLabel": "Resubscribe" });
    } else {
        banner["page"] = page;
    }
    let line = match state { "before" => "Ended · 3 days to export".to_owned(), "saving" => "Saving its files…".into(), "main" => "Still main computer".into(), _ => line };
    let mut said = json!({ "planOnly": true, "savingFiles": state == "saving", "exportUntil": "2026-11-17T09:20:00.000Z", "line": { "words": line, "tone": tone }, "banner": banner });
    if state == "given" { said["granted"] = json!(true); }
    let (whole, done) = (9_800_000_000u64, 4_200_000_000u64);
    let export = match state {
        "exporting" => json!({ "state": state, "words": "Exporting… 4.2 of 9.8 GB", "short": "Exporting… 42%", "doneBytes": done, "totalBytes": whole, "cancelLabel": "Cancel Export" }),
        "verifying" => json!({ "state": state, "words": "Verifying…", "short": "Verifying…", "doneBytes": whole, "totalBytes": whole, "cancelLabel": "Cancel Export" }),
        "saved" => json!({ "state": state, "words": "✓ Saved (9.8 GB, verified)", "short": "Exported", "doneBytes": whole, "totalBytes": whole, "path": "/Users/sam/Downloads/Sandbox-export-2026-11-14.tar", "revealLabel": "Reveal in Finder" }),
        "failed" => json!({ "state": state, "words": "The export stopped before it was done.", "short": "Export failed", "doneBytes": done, "totalBytes": whole, "retryLabel": "Try Again" }),
        _ => Value::Null,
    };
    if !export.is_null() {
        if matches!(state, "exporting" | "verifying") { said["line"]["words"] = export["short"].clone(); }
        said["export"] = export;
    }
    let row = json!({ "reach": "away", "title": said["line"]["words"], "atWork": [], "working": 0, "actions": [] });
    (said, row)
}

/// The account with that one sandbox, its plan ended.
pub fn cloud(state: &str) -> Cloud {
    let (said, row) = says(state);
    let billing = if state == "yearly" { "yearly" } else { "monthly" };
    let name = if state == "long-sandbox" { LONG } else { "Sandbox" };
    let mut sandboxes = vec![Sandbox { name: name.into(), ..Sandbox::new("Sandbox", "pro", billing, "ended", "2027-01-02T00:00:00.000Z").saying(said, row) }];
    if state == "two-sandboxes" {
        let (said, row) = says("one-bot");
        sandboxes.push(Sandbox::new("Sandbox 2", "pro", "monthly", "ended", "2027-01-02T00:00:00.000Z").saying(said, row));
    }
    Cloud::signed_in(sandboxes, Licence::None)
}

/// `session`'s conversation as it's read once it's on that sandbox.
pub fn conversation(client: &BoxClient, session: &str) -> kuvo_box::Conversation {
    let mut conversation = crate::conversation::read_now(client, session).expect("the conversation");
    conversation.running = false;
    conversation.away = Some(Away { computer: AwayComputer { id: "key_sb_Sandbox".into(), name: "Sandbox".into() }, last_seen: None, updating: false, back_at: None, standby: false, missing: false });
    conversation
}
