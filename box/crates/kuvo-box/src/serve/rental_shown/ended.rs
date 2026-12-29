//! What a client draws of a rented computer whose plan ended: its line, its page (what's kept and
//! until when, its one strong button, its export), the words over its conversations, and what
//! Kuvo Account says of it.
use kuvo_protocol::paid::{self, Ended};
use kuvo_protocol::routes::types::{
    GetKuvoComputersStatus200ComputersItemSandbox as Rental,
    GetKuvoComputersStatus200ComputersItemSandboxBanner as Banner,
    GetKuvoComputersStatus200ComputersItemSandboxBannerPage as Page,
    GetKuvoComputersStatus200ComputersItemSandboxBannerPageBotsItem as Bot,
    GetKuvoComputersStatus200ComputersItemSandboxBannerPageButton as Button,
    GetKuvoComputersStatus200ComputersItemSandboxBannerPageButtonDoes as Does,
    GetKuvoComputersStatus200ComputersItemSandboxBannerPageExport as PageExport,
    GetKuvoComputersStatus200ComputersItemSandboxExportState as ExportState,
    GetKuvoComputersStatus200ComputersItemSandboxLine as Line,
    GetKuvoComputersStatus200ComputersItemSandboxLineTone as Tone,
};

use super::Said;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// In its last day an ended plan's line turns urgent. (The export window is three days: quiet
/// before its last.)
const URGENT_DAYS: i64 = 1;
const LONG_DAY: &str = "%-d %B %Y";

/// How an ended sandbox comes back.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Back {
    Resubscribe,
    /// Its old subscription is unpaid or paused: paying that brings it back instead.
    Payment,
    /// The service says it can't now.
    No,
    /// Not known yet whether it can: never said as if it couldn't.
    Unknown,
}

fn back(rental: &Rental, status: Option<&str>, said: &Said) -> Back {
    match status {
        Some("unpaid" | "past_due" | "paused") => Back::Payment,
        // Whether it can come back is the service's to say (a grant brings one back while no new
        // one is on sale); one from before says nothing, and then it's its plan on sale.
        Some("canceled") => match rental.resumable.or_else(|| (said.resubscribe)(&super::plan_id(rental))) {
            Some(true) => Back::Resubscribe,
            Some(false) => Back::No,
            None => Back::Unknown,
        },
        _ => Back::No,
    }
}

/// Its one strong button; `ready`: whether it can be pressed yet.
fn button(rental: &Rental, back: Back, ready: bool, said: &Said) -> Option<Button> {
    match back {
        Back::No => None,
        Back::Payment => Some(Button { label: "Update Payment".into(), does: Does::Billing, ready: true }),
        Back::Resubscribe | Back::Unknown => {
            let billing = serde_json::to_value(rental.billing).ok().and_then(|billing| billing.as_str().map(str::to_owned)).unwrap_or_default();
            // (One that was given: free only where the service says its grant still stands.)
            let price = match (rental.resumes_on_grant, rental.granted) {
                (Some(true), _) => Some("Free".to_owned()),
                (None, Some(true)) => None,
                _ => (said.cost)(&super::plan_id(rental), &billing),
            };
            let label = price.map_or_else(|| "Resubscribe".into(), |price| format!("Resubscribe · {price}"));
            Some(Button { label, does: Does::Resubscribe, ready: ready && back == Back::Resubscribe })
        }
    }
}

/// Says into `rental`, whose plan ended, what a client draws of it.
pub(super) fn say(rental: &mut Rental, name: &str, status: Option<&str>, said: &Said) {
    let back = back(rental, status, said);
    let export_label: Option<String> = said.exports_here.is_ok().then(|| "Export Data".into());
    let note = said.exports_here.as_ref().err().cloned();
    if rental.saving_files == Some(true) {
        let line = Line { words: "Plan ended · Saving its files…".into(), short: Some("Saving its files…".into()), tone: Tone::Quiet };
        let saving = format!("Kuvo is saving everything on {name}");
        let next = match back {
            Back::Payment => "Its last payment failed. Pay it and it comes back as it was.",
            Back::No => "Once that’s done, you can export its files.",
            Back::Resubscribe | Back::Unknown => "Once that’s done, you can resubscribe and it comes back as it was, or export its files.",
        };
        rental.banner = Some(Banner {
            title: saving.clone(),
            words: Some(next.into()),
            deletes_at: String::new(),
            file_name: String::new(),
            export_label: None,
            export_note: Some("Its plan ended. You can export its files once they’re saved.".into()),
            resubscribe_label: None,
            billing_label: None,
            heading: None,
            page: Some(Page {
                line: line_of(&line),
                title: asleep(name),
                words: format!("{saving}. {next}"),
                bots: Some(Vec::new()),
                bot_count: None,
                button: button(rental, back, false, said),
                export: export_label.map(|label| PageExport { label, ready: false }),
                note,
            }),
        });
        rental.line = Some(beside("Saving its files…", line.tone));
        return;
    }
    let Some(until) = rental.export_until.as_ref().and_then(|until| match until {
        kuvo_protocol::json::Nullable::Value(until) => until.parse::<jiff::Timestamp>().ok(),
        kuvo_protocol::json::Nullable::Null(_) => None,
    }) else { return };
    let left = until.as_millisecond() - said.now.as_millisecond();
    if left <= 0 {
        say_held_as_main(rental, name, until, said);
        return;
    }
    let days = (left + DAY_MS - 1) / DAY_MS;
    let left = if days == 1 { "1 day left".to_owned() } else { format!("{days} days left") };
    let tone = if days > URGENT_DAYS { Tone::Quiet } else { Tone::Urgent };
    // (`short`: where there's little room beside its name.)
    let line = Line { words: format!("Plan ended · {left}"), short: Some(left), tone };
    let today = said.now.to_zoned(said.zone.clone());
    let file = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect::<String>();
    let kept = format!("Everything on {name} is kept until {}", until_when(&until.to_zoned(said.zone.clone()), &today, days));
    let (page, over) = match back {
        Back::Resubscribe => ("Resubscribe before then and it comes back as it was. After that, it’s deleted.", "Resubscribe and it comes back as it was."),
        Back::Payment => ("Its last payment failed. Pay it before then and it comes back as it was. After that, it’s deleted.", "Its last payment failed. Pay it and it comes back as it was."),
        Back::No => ("It can’t be brought back right now. Export your files before then. After that, it’s deleted.", "It can’t be brought back right now. Export your files before then."),
        Back::Unknown => ("After that, it’s deleted.", "After that, it’s deleted."),
    };
    // (`exportLabel`, `resubscribeLabel`, `billingLabel` and `heading`: for a client from before `page`.)
    rental.banner = Some(Banner {
        title: kept.clone(),
        words: Some(over.into()),
        deletes_at: until.to_string(),
        file_name: format!("{}-export-{}.{}", file.trim_matches('-'), today.strftime("%Y-%m-%d"), super::super::rental_export::FORMAT),
        export_label: export_label.clone(),
        export_note: note.clone(),
        resubscribe_label: (back == Back::Resubscribe).then(|| "Resubscribe".into()),
        billing_label: (back == Back::Payment).then(|| "Update Payment".into()),
        // (In red there: only its last days.)
        heading: (days <= URGENT_DAYS).then(|| line.words.clone()),
        page: Some(Page {
            line: line_of(&line),
            title: asleep(name),
            words: format!("{kept}. {page}"),
            bots: Some(Vec::new()),
            bot_count: None,
            button: button(rental, back, true, said),
            export: export_label.map(|label| PageExport { label, ready: true }),
            note,
        }),
    });
    rental.line = Some(line);
    if let Some(export) = (said.export)(&rental.id) {
        // (Its row says how the export goes; its page goes on saying the days left.)
        if matches!(export.state, ExportState::Exporting | ExportState::Verifying) {
            rental.line = Some(Line { words: export.short.clone(), short: None, tone });
            if let Some(banner) = rental.banner.as_mut() {
                banner.heading = None;
            }
        }
        rental.export = Some(export);
    }
}

/// The page's title where no bot of it is known (`name_bots` names those that are).
fn asleep(name: &str) -> String {
    kuvo_protocol::asleep::title(&[name], 1)
}

/// Puts the bots that live on an ended rental's computer on its page, and names them in its title.
/// `living`: the first few of those on a computer (by its key), and how many there are. The page
/// stays as it is where none are known here: it isn't said that there are none.
pub(crate) fn name_bots(rental: &mut Rental, living: impl Fn(&str, usize) -> (Vec<serde_json::Value>, usize)) {
    let Some(kuvo_protocol::json::Nullable::Value(key)) = &rental.computer_key else { return };
    let Some(page) = rental.banner.as_mut().and_then(|banner| banner.page.as_mut()).filter(|page| page.bots.is_some()) else { return };
    let (bots, count) = living(key, kuvo_protocol::asleep::FACES);
    let bots: Vec<Bot> = bots.iter().filter_map(|bot| Some(Bot {
        id: bot["id"].as_str()?.to_owned(),
        name: bot["name"].as_str()?.to_owned(),
        look: serde_json::from_value(bot["look"].clone()).ok(),
    })).collect();
    if bots.is_empty() {
        return;
    }
    page.title = kuvo_protocol::asleep::title(&bots.iter().map(|bot| bot.name.as_str()).collect::<Vec<_>>(), count);
    page.bot_count = Some((count as u64).into());
    page.bots = Some(bots);
}

/// Its line in a list, beside its name: only what matters, where its page's says its plan ended too.
fn beside(words: &str, tone: Tone) -> Line {
    Line { words: words.into(), short: None, tone }
}

fn line_of(line: &Line) -> kuvo_protocol::routes::types::GetKuvoComputersStatus200ComputersItemSandboxBannerPageLine {
    kuvo_protocol::routes::types::GetKuvoComputersStatus200ComputersItemSandboxBannerPageLine { words: line.words.clone(), tone: line.tone }
}

/// "17 November 2026"; in its last day "tomorrow at 10:20" or "today at 10:20".
fn until_when(until: &jiff::Zoned, now: &jiff::Zoned, days: i64) -> String {
    if days > 1 {
        return until.strftime(LONG_DAY).to_string();
    }
    let day = if until.date() == now.date() { "today" } else { "tomorrow" };
    format!("{day} at {}", until.strftime("%H:%M"))
}

/// An ended rental still listed past its export window: the service keeps it (at most 7 more days)
/// only while it's still its owner's main computer, so it says that and how to hand main back, never
/// the past day it was to be deleted. Its data can no longer be exported. `erasesAt` (optional: a
/// service that says it) is when it's deleted anyway.
fn say_held_as_main(rental: &mut Rental, name: &str, until: jiff::Timestamp, said: &Said) {
    let erases = rental.erases_at.as_ref().and_then(|at| match at {
        kuvo_protocol::json::Nullable::Value(at) => at.parse::<jiff::Timestamp>().ok(),
        kuvo_protocol::json::Nullable::Null(_) => None,
    }).filter(|at| *at > said.now);
    let line = Line { words: "Plan ended · Still your main computer".into(), short: Some("Still your main computer".into()), tone: Tone::Urgent };
    let latest = erases.map_or_else(String::new, |at| format!(", or on {} at the latest", at.to_zoned(said.zone.clone()).strftime(LONG_DAY)));
    let title = format!("{name} is still your main computer");
    let over = format!("Its plan ended. Open Kuvo on another of your computers and that one takes over. {name} is deleted then{latest}.");
    rental.banner = Some(Banner {
        title: title.clone(),
        words: Some(over.clone()),
        deletes_at: erases.unwrap_or(until).to_string(),
        file_name: String::new(),
        export_label: None,
        export_note: Some(over),
        resubscribe_label: None,
        billing_label: None,
        heading: Some("Still your main computer".into()),
        page: Some(Page {
            line: line_of(&line),
            title,
            words: format!("Its plan ended, and its files can’t be exported any more. Open Kuvo on another of your computers and that one takes over. {name} is deleted then{latest}."),
            bots: None,
            bot_count: None,
            button: None,
            export: None,
            note: None,
        }),
    });
    rental.line = Some(beside("Still main computer", line.tone));
}

/// What Kuvo Account says of a subscription's `sandbox` whose plan ended; none while it goes on.
pub(super) fn paid(sandbox: &serde_json::Value, now: jiff::Timestamp, day: impl Fn(&str) -> Option<String>) -> Option<serde_json::Value> {
    if sandbox["state"] != "ended" {
        return None;
    }
    if sandbox["savingFiles"] == true {
        return Some(paid::ended(&Ended::Saving));
    }
    let until = sandbox["exportUntil"].as_str().and_then(|until| Some((until.parse::<jiff::Timestamp>().ok()?, day(until)?)));
    Some(match until {
        Some((until, day)) if until > now => paid::ended(&Ended::Kept(&day)),
        Some(_) => paid::ended(&Ended::StillMain),
        None => paid::sandbox(&paid::Paid { price: None, status: "", day: None }, "ended"),
    })
}
