//! What a client draws of a rented computer, said here: a granted plan's billing line, an ended
//! plan's line and banner with the days left to export it, its export, and the name a new one
//! takes ("Sandbox", then "Sandbox 2"…). Clients draw these words as they are.
use kuvo_protocol::routes::types::{
    GetKuvoComputersStatus200ComputersItemSandbox as Rental,
    GetKuvoComputersStatus200ComputersItemSandboxBanner as Banner,
    GetKuvoComputersStatus200ComputersItemSandboxExport as Export,
    GetKuvoComputersStatus200ComputersItemSandboxExportState as ExportState,
    GetKuvoComputersStatus200ComputersItemSandboxGrant as Grant,
    GetKuvoComputersStatus200ComputersItemSandboxLine as Line,
    GetKuvoComputersStatus200ComputersItemSandboxLineTone as Tone,
    GetKuvoComputersStatus200ComputersItemSandboxState as State,
};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// In its last days an ended plan's line turns urgent: it says when it deletes.
const URGENT_DAYS: i64 = 3;
pub(super) const NAME: &str = "Sandbox";
pub(super) const GRANTED: &str = "Managed outside billing, no renewal or charge.";

/// What's known here to say of rented computers.
pub(super) struct Said<'a> {
    pub now: jiff::Timestamp,
    pub zone: jiff::tz::TimeZone,
    /// The name its computer is listed by, once it's joined (by its key).
    pub listed: &'a dyn Fn(&str) -> Option<String>,
    /// The name it was given here before it joined (by its id).
    pub given: &'a dyn Fn(&str) -> Option<String>,
    /// Whether its export can be made here (this computer holds the account); else the name of the
    /// one that can.
    pub exports_here: Result<(), Option<String>>,
    /// Whether its plan can be taken again now: on sale to the account (sales open and the plan
    /// available, as a grant makes it).
    pub resubscribe: &'a dyn Fn(&str) -> bool,
    pub plan_name: &'a dyn Fn(&str) -> String,
    pub export: &'a dyn Fn(&str) -> Option<Export>,
}

pub(super) fn plan_id(rental: &Rental) -> String {
    serde_json::to_value(rental.plan).ok().and_then(|plan| plan.as_str().map(str::to_owned)).unwrap_or_default()
}

/// The first of "Sandbox", "Sandbox 2", "Sandbox 3"… no computer or rental is called yet.
pub(super) fn new_name<'a>(taken: impl IntoIterator<Item = &'a str>) -> String {
    let taken: std::collections::BTreeSet<String> = taken.into_iter().map(|name| name.trim().to_lowercase()).collect();
    std::iter::once(NAME.to_owned())
        .chain((2..).map(|n| format!("{NAME} {n}")))
        .find(|name| !taken.contains(&name.to_lowercase()))
        .expect("a free name")
}

/// A granted plan's one line, in place of its price, renewal, Change and Cancel.
pub(super) fn grant(plan_name: &str) -> Grant {
    Grant { title: format!("{plan_name} · Complimentary grant"), words: GRANTED.into() }
}

/// Fills in what a client draws of `rental`.
pub(super) fn say(rental: &mut Rental, said: &Said) {
    let key = match &rental.computer_key { Some(kuvo_protocol::json::Nullable::Value(key)) => Some(key.clone()), _ => None };
    if rental.name.is_none() {
        rental.name = (said.given)(&rental.id);
    }
    let name = key.as_deref().and_then(said.listed).or_else(|| rental.name.clone()).unwrap_or_else(|| NAME.into());
    if rental.granted == Some(true) {
        rental.grant = Some(grant(&(said.plan_name)(&plan_id(rental))));
    }
    rental.line = None;
    rental.banner = None;
    rental.export = None;
    if rental.state == State::Ended {
        let Some(until) = rental.export_until.as_ref().and_then(|until| match until {
            kuvo_protocol::json::Nullable::Value(until) => until.parse::<jiff::Timestamp>().ok(),
            kuvo_protocol::json::Nullable::Null(_) => None,
        }) else { return };
        let left = until.as_millisecond() - said.now.as_millisecond();
        if left <= 0 { return; }
        let days = (left + DAY_MS - 1) / DAY_MS;
        let plural = |n: i64, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
        // (`short`: where there's little room beside its name.)
        rental.line = Some(if days > URGENT_DAYS {
            Line { words: format!("Ended · {} to export", plural(days, "day", "days")), short: Some(format!("{} to export", plural(days, "day", "days"))), tone: Tone::Quiet }
        } else {
            Line { words: format!("Deletes in {}", plural(days, "day", "days")), short: None, tone: Tone::Urgent }
        });
        let zoned = until.to_zoned(said.zone.clone());
        let today = said.now.to_zoned(said.zone.clone());
        let file = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect::<String>();
        // (Its day as the app's Account and Plans say days: "18 December 2026".)
        rental.banner = Some(Banner {
            title: format!("Plan ended — {name} deletes on {} ({} left)", zoned.strftime("%-d %B %Y"), plural(days, "day", "days")),
            deletes_at: until.to_string(),
            file_name: format!("{}-export-{}.{}", file.trim_matches('-'), today.strftime("%Y-%m-%d"), super::rental_export::FORMAT),
            export_label: said.exports_here.is_ok().then(|| "Export Data".into()),
            export_note: said.exports_here.as_ref().err().map(|owner| match owner {
                Some(owner) => format!("Export it from {owner}, which holds your Kuvo Account."),
                None => "Export it from the computer that holds your Kuvo Account.".into(),
            }),
            resubscribe_label: (said.resubscribe)(&plan_id(rental)).then(|| "Resubscribe".into()),
            // (Under its name on its page: only its last days, in red, as its row says them.)
            heading: (days <= URGENT_DAYS).then(|| rental.line.as_ref().map(|line| line.words.clone())).flatten(),
        });
        if let Some(export) = (said.export)(&rental.id) {
            if matches!(export.state, ExportState::Exporting | ExportState::Verifying) {
                // (In its last days, still urgent: it deletes all the same.)
                let tone = rental.line.as_ref().map_or(Tone::Quiet, |line| line.tone);
                rental.line = Some(Line { words: export.short.clone(), short: None, tone });
                // (The banner says how it stands: nothing under its name meanwhile.)
                if let Some(banner) = rental.banner.as_mut() {
                    banner.heading = None;
                }
            }
            rental.export = Some(export);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rental(state: &str, until: Option<&str>) -> Rental {
        serde_json::from_value(serde_json::json!({
            "id":"sbx_1","plan":"pro","billing":"monthly","state":state,"computerKey":"key-1",
            "pendingPlan":null,"pendingBilling":null,"overCapacity":false,"subscriptionId":"sub_1",
            "renews":null,"status":"canceled","exportUntil":until,"granted":true
        })).expect("a rental")
    }

    fn said<'a>(now: &str, export_here: bool, resubscribe: bool, listed: &'a dyn Fn(&str) -> Option<String>, can: &'a dyn Fn(&str) -> bool) -> Said<'a> {
        Said {
            now: now.parse().expect("now"),
            zone: jiff::tz::TimeZone::UTC,
            listed,
            given: &|_| None,
            exports_here: if export_here { Ok(()) } else { Err(Some("Studio".into())) },
            resubscribe: if resubscribe { can } else { &|_| false },
            plan_name: &|plan| if plan == "pro" { "Pro".into() } else { plan.into() },
            export: &|_| None,
        }
    }

    #[test]
    fn an_ended_plan_says_its_days_to_export_then_when_it_deletes() {
        let listed = |_: &str| Some("Sandbox".to_owned());
        let can = |_: &str| true;
        let mut ended = rental("ended", Some("2026-12-20T09:00:00Z"));
        say(&mut ended, &said("2026-12-08T10:00:00Z", true, true, &listed, &can));
        assert_eq!(ended.line.as_ref().map(|line| (line.words.as_str(), line.tone)), Some(("Ended · 12 days to export", Tone::Quiet)));
        assert_eq!(ended.line.as_ref().and_then(|line| line.short.as_deref()), Some("12 days to export"));
        let banner = ended.banner.as_ref().expect("a banner");
        assert_eq!(banner.title, "Plan ended — Sandbox deletes on 20 December 2026 (12 days left)");
        assert_eq!(banner.heading, None, "its banner says it: nothing under its name");
        assert_eq!(banner.file_name, "Sandbox-export-2026-12-08.tar");
        assert_eq!((banner.export_label.as_deref(), banner.resubscribe_label.as_deref()), (Some("Export Data"), Some("Resubscribe")));
        say(&mut ended, &said("2026-12-18T10:00:00Z", false, false, &listed, &can));
        assert_eq!(ended.line.as_ref().map(|line| (line.words.as_str(), line.tone)), Some(("Deletes in 2 days", Tone::Urgent)));
        let banner = ended.banner.as_ref().expect("a banner");
        assert_eq!(banner.heading.as_deref(), Some("Deletes in 2 days"), "its last days under its name");
        assert_eq!((banner.export_label.as_deref(), banner.resubscribe_label.as_deref()), (None, None), "export only where the account is");
        assert_eq!(banner.export_note.as_deref(), Some("Export it from Studio, which holds your Kuvo Account."));
        say(&mut ended, &said("2026-12-20T09:00:01Z", true, true, &listed, &can));
        assert!(ended.banner.is_none() && ended.line.is_none(), "gone once its window ends");
    }

    #[test]
    fn an_export_in_its_last_days_stays_urgent() {
        let listed = |_: &str| Some("Sandbox".to_owned());
        let can = |_: &str| true;
        let exporting = |_: &str| serde_json::from_value::<Export>(serde_json::json!({"state":"exporting","words":"Exporting… 1.4 / 4.2 GB","short":"Exporting… 33%","doneBytes":1_400_000_000u64,"totalBytes":4_200_000_000u64})).ok();
        let mut ended = rental("ended", Some("2026-12-20T09:00:00Z"));
        let mut now = said("2026-12-18T10:00:00Z", true, true, &listed, &can);
        now.export = &exporting;
        say(&mut ended, &now);
        assert_eq!(ended.line.as_ref().map(|line| (line.words.as_str(), line.tone)), Some(("Exporting… 33%", Tone::Urgent)));
        assert_eq!(ended.banner.as_ref().map(|banner| banner.title.as_str()), Some("Plan ended — Sandbox deletes on 20 December 2026 (2 days left)"));
        assert_eq!(ended.banner.as_ref().and_then(|banner| banner.heading.as_deref()), None, "its export is said in its banner");
    }

    #[test]
    fn a_granted_plan_says_so_instead_of_billing() {
        let mut granted = rental("ready", None);
        say(&mut granted, &said("2026-12-08T10:00:00Z", true, true, &|_| None, &|_| true));
        let grant = granted.grant.expect("a grant");
        assert_eq!((grant.title.as_str(), grant.words.as_str()), ("Pro · Complimentary grant", GRANTED));
        assert!(granted.banner.is_none());
    }

    #[test]
    fn new_sandboxes_are_numbered_after_the_first() {
        assert_eq!(new_name([]), "Sandbox");
        assert_eq!(new_name(["Studio", "Sandbox"]), "Sandbox 2");
        assert_eq!(new_name(["sandbox", "Sandbox 2"]), "Sandbox 3");
    }
}
