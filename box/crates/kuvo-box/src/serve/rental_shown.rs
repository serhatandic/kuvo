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
    GetKuvoComputersStatus200ComputersItemSandboxCancel as Cancel,
    GetKuvoComputersStatus200ComputersItemSandboxNotice as Notice,
    GetKuvoComputersStatus200ComputersItemSandboxPlanLine as PlanLine,
    GetKuvoComputersStatus200ComputersItemSandboxState as State,
};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// In its last day an ended plan's line turns urgent: it says when it deletes. (The export window
/// is three days: quiet before its last.)
const URGENT_DAYS: i64 = 1;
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
    /// Whether its plan can be taken again now, where the service doesn't say whether the rental
    /// itself can come back: on sale to the account (sales open and the plan available).
    pub resubscribe: &'a dyn Fn(&str) -> bool,
    pub plan_name: &'a dyn Fn(&str) -> Option<String>,
    /// A plan's price for a billing as people read it ("$49/mo"), where the plans are known.
    pub price: &'a dyn Fn(&str, &str) -> Option<String>,
    /// Whether a plan includes the work licence.
    pub includes_licence: &'a dyn Fn(&str) -> Option<bool>,
    pub export: &'a dyn Fn(&str) -> Option<Export>,
}

/// The most sandboxes of one size bought at once.
pub(super) const MOST_AT_ONCE: u64 = 10;

/// Cents as people read a price: "$19", "$19.50"; another currency by its code.
pub(super) fn money(cents: u64, currency: &str) -> String {
    // (Thousands grouped, as prices are written: "$1,470".)
    let digits = (cents / 100).to_string();
    let whole = digits.chars().enumerate().fold(String::new(), |mut out, (at, digit)| {
        if at > 0 && (digits.len() - at) % 3 == 0 { out.push(','); }
        out.push(digit);
        out
    });
    let amount = if cents % 100 == 0 { whole } else { format!("{whole}.{:02}", cents % 100) };
    match currency {
        "" | "USD" => format!("${amount}"),
        other => format!("{amount} {other}"),
    }
}

/// Only the service knows the display name. An ID is never a size label.
pub(super) fn plan_name(availability: Option<&serde_json::Value>, plan: &str) -> Option<String> {
    let offer = availability?["plans"].as_array()?.iter().find(|offer| offer["id"] == plan)?;
    offer["name"].as_str().filter(|name| !name.is_empty()).map(str::to_owned)
}

fn sandbox_title(name: Option<&str>) -> String {
    name.map_or_else(|| NAME.to_owned(), |name| format!("{name} sandbox"))
}

/// A plan's price for a billing as people read it, from the plans as the service offers them.
pub(super) fn price(availability: &serde_json::Value, plan: &str, billing: &str) -> Option<String> {
    let offer = availability["plans"].as_array()?.iter().find(|offer| offer["id"] == plan)?;
    let cents = offer[if billing == "yearly" { "yearlyCents" } else { "monthlyCents" }].as_u64()?;
    let period = if billing == "yearly" { "/yr" } else { "/mo" };
    Some(format!("{}{period}", money(cents, offer["currency"].as_str().unwrap_or_default())))
}

/// Says into a subscription what it costs and when it renews, or what's wrong with paying it, for
/// the licence and for each sandbox (`kuvo_protocol::paid`). A grant has nothing to pay.
pub(super) fn say_paid(subscription: &mut serde_json::Value, availability: Option<&serde_json::Value>) {
    use kuvo_protocol::paid::{self, Paid};
    if subscription["granted"] == true {
        return;
    }
    let text = |field: &str| subscription[field].as_str().unwrap_or_default().to_owned();
    let (status, billing, is_licence) = (text("status"), text("billing"), subscription["kind"] == "licence");
    let long_day = |iso: &str| iso.parse::<jiff::Timestamp>().ok().map(|at| at.to_zoned(jiff::tz::TimeZone::system()).strftime("%-d %B %Y").to_string());
    let day = long_day(&text("periodEnd"));
    let costs = |offer: &serde_json::Value| {
        let (field, per) = if billing == "yearly" { ("yearlyCents", "a year") } else { ("monthlyCents", "a month") };
        Some(format!("{} {per}", money(offer[field].as_u64()?, offer["currency"].as_str().unwrap_or_default())))
    };
    if is_licence {
        let price = availability.and_then(|known| costs(&known["licence"]));
        subscription["paid"] = paid::licence(&Paid { price: price.as_deref(), status: &status, day: day.as_deref() });
        return;
    }
    let say = |sandbox: &mut serde_json::Value| {
        // (Cancelled by itself: it isn't renewed, whatever the others' subscription says.)
        let ends = sandbox["endsAt"].as_str().and_then(long_day);
        let (status, day) = if ends.is_some() { ("scheduled_cancel", ends.as_deref()) } else { (status.as_str(), day.as_deref()) };
        let price = availability.and_then(|known| costs(known["plans"].as_array()?.iter().find(|plan| plan["id"] == sandbox["plan"])?));
        sandbox["paid"] = paid::sandbox(&Paid { price: price.as_deref(), status, day }, sandbox["state"].as_str().unwrap_or_default());
    };
    if let Some(sandbox) = subscription.get_mut("sandbox").filter(|sandbox| sandbox.is_object()) {
        say(sandbox);
    }
    subscription.get_mut("sandboxes").and_then(serde_json::Value::as_array_mut).into_iter().flatten().for_each(say);
}

/// A size as far as the service says it: "4 CPUs · 8 GB memory · 80 GB disk".
pub(super) fn size(cpus: Option<u64>, memory: Option<u64>, disk: Option<u64>) -> Option<String> {
    let parts: Vec<String> = [cpus.map(|n| format!("{n} CPUs")), memory.map(|n| format!("{n} GB memory")), disk.map(|n| format!("{n} GB disk"))].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// What Plans draws, said into the service's availability: each plan's price for either billing
/// with the line under it, the label of its buy button and the total for each count, its size
/// and specs; the lowest price ("from"), the year's saving, the licence's prices; and how many
/// more the account can rent now (`rented`: how many it has, where that's known).
pub(super) fn say_plans(availability: &mut serde_json::Value, rented: Option<u64>) {
    use serde_json::json;
    let Some(plans) = availability["plans"].as_array() else { return };
    let cheapest = plans.iter().filter(|plan| plan["monthlyCents"].as_u64().is_some_and(|cents| cents > 0)).min_by_key(|plan| plan["monthlyCents"].as_u64());
    let from = cheapest.and_then(|plan| Some(format!("{} a month", money(plan["monthlyCents"].as_u64()?, plan["currency"].as_str().unwrap_or_default()))));
    let saving = cheapest.and_then(|plan| {
        let months = (plan["yearlyCents"].as_f64()? / plan["monthlyCents"].as_f64()?).round() as i64;
        (months < 12 && months > 0).then(|| format!("{} months free", 12 - months))
    });
    let shown: Vec<serde_json::Value> = plans.iter().map(|plan| {
        let currency = plan["currency"].as_str().unwrap_or_default();
        let monthly = plan["monthlyCents"].as_u64().unwrap_or_default();
        let yearly = plan["yearlyCents"].as_u64().unwrap_or_default();
        let billed = |cents: u64, per: &str, short: &str, under: String| json!({
            "price": money(cents, currency),
            "per": per,
            "under": under,
            "totals": (1..=MOST_AT_ONCE).map(|count| format!("{} {}", money(cents * count, currency), if short == "/yr" { "a year" } else { "a month" })).collect::<Vec<_>>(),
            "shortTotals": (1..=MOST_AT_ONCE).map(|count| format!("{}{short}", money(cents * count, currency))).collect::<Vec<_>>(),
            "buy": (1..=MOST_AT_ONCE).map(|count| if count == 1 { "Add".to_owned() } else { format!("Add {count} · {}{short}", money(cents * count, currency)) }).collect::<Vec<_>>(),
        });
        let (cpus, memory, disk) = (plan["cpus"].as_u64(), plan["memoryGb"].as_u64(), plan["diskGb"].as_u64());
        let specs: Vec<serde_json::Value> = [("CPUs", cpus.map(|n| n.to_string())), ("Memory", memory.map(|n| format!("{n} GB"))), ("Disk", disk.map(|n| format!("{n} GB")))]
            .into_iter().filter_map(|(label, value)| value.map(|value| json!({"label": label, "value": value}))).collect();
        let mut shown = json!({
            "monthly": billed(monthly, "/ month per sandbox", "/mo", "Billed monthly, cancel anytime".into()),
            "yearly": billed(yearly, "/ year per sandbox", "/yr", format!("{} a month per sandbox, billed yearly", money(yearly / 12, currency))),
            "specs": specs,
        });
        if let Some(size) = size(cpus, memory, disk) { shown["size"] = json!(size); }
        shown
    }).collect();
    for (plan, shown) in availability["plans"].as_array_mut().into_iter().flatten().zip(shown) {
        plan["shown"] = shown;
    }
    let licence = &availability["licence"];
    let currency = licence["currency"].as_str().unwrap_or_default();
    let licence_shown = json!({
        "name": licence["name"].as_str().filter(|name| !name.is_empty()).unwrap_or("Work licence"),
        "monthly": format!("{} a month", money(licence["monthlyCents"].as_u64().unwrap_or_default(), currency)),
        "yearly": format!("{} a year", money(licence["yearlyCents"].as_u64().unwrap_or_default(), currency)),
        "monthlyShort": format!("{}/mo", money(licence["monthlyCents"].as_u64().unwrap_or_default(), currency)),
        "yearlyShort": format!("{}/yr", money(licence["yearlyCents"].as_u64().unwrap_or_default(), currency)),
    });
    availability["licenceShown"] = licence_shown;
    if let Some(from) = from { availability["from"] = json!(from); }
    if let Some(saving) = saving { availability["saving"] = json!(saving); }
    let room = rented.map(|rented| availability["sandboxLimit"].as_u64().unwrap_or(MOST_AT_ONCE).saturating_sub(rented).min(MOST_AT_ONCE));
    if let Some(room) = room {
        availability["room"] = json!(room);
    }
    // The most of each one rent takes now (its stepper's top): the account's room, and what the
    // service says of it (a grant's own room).
    for plan in availability["plans"].as_array_mut().into_iter().flatten() {
        let most = [room, plan["most"].as_u64()].into_iter().flatten().min();
        match most {
            Some(most) => plan["most"] = json!(most),
            None => { plan.as_object_mut().map(|plan| plan.remove("most")); }
        }
    }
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

/// A granted plan's one line, in place of its price, renewal and Change.
pub(super) fn grant(plan_name: Option<&str>) -> Grant {
    Grant { title: format!("{} · Complimentary grant", sandbox_title(plan_name)), words: GRANTED.into() }
}

fn status(rental: &Rental) -> Option<String> {
    serde_json::to_value(&rental.status).ok().and_then(|status| status.as_str().map(str::to_owned))
}

pub(super) fn runs(rental: &Rental) -> bool {
    rental.state != State::Ended
}

/// Whether it's renewed: not ended, and not cancelled.
pub(super) fn goes_on(rental: &Rental) -> bool {
    runs(rental) && !matches!(status(rental).as_deref(), Some("scheduled_cancel" | "canceled"))
}

/// The other sandboxes a rental's subscription bills that haven't ended, and those of them renewed.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Others { pub running: usize, pub going_on: usize }

/// Fills in what a client draws of `rental`.
pub(super) fn say(rental: &mut Rental, others: Others, said: &Said) {
    let key = match &rental.computer_key { Some(kuvo_protocol::json::Nullable::Value(key)) => Some(key.clone()), _ => None };
    if rental.name.is_none() {
        rental.name = (said.given)(&rental.id);
    }
    let name = key.as_deref().and_then(said.listed).or_else(|| rental.name.clone()).unwrap_or_else(|| NAME.into());
    if rental.granted == Some(true) {
        rental.grant = Some(grant((said.plan_name)(&plan_id(rental)).as_deref()));
    }
    rental.line = None;
    rental.banner = None;
    rental.export = None;
    say_plan(rental, &name, others, said);
    let status = status(rental);
    rental.plan_only = (rental.state == State::Ended).then_some(true);
    if rental.state == State::Ended {
        if rental.saving_files == Some(true) {
            rental.line = Some(Line { words: "Ended · Saving files…".into(), short: Some("Saving files…".into()), tone: Tone::Quiet });
            rental.banner = Some(Banner {
                title: format!("Plan ended for {name}"),
                export_note: Some("Kuvo is saving your files for export.".into()),
                deletes_at: String::new(),
                file_name: String::new(),
                export_label: None,
                resubscribe_label: None,
                billing_label: None,
                heading: None,
            });
            return;
        }
        let Some(until) = rental.export_until.as_ref().and_then(|until| match until {
            kuvo_protocol::json::Nullable::Value(until) => until.parse::<jiff::Timestamp>().ok(),
            kuvo_protocol::json::Nullable::Null(_) => None,
        }) else { return };
        let left = until.as_millisecond() - said.now.as_millisecond();
        let plural = |n: i64, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
        if left <= 0 {
            say_held_as_main(rental, &name, until, said);
            return;
        }
        let days = (left + DAY_MS - 1) / DAY_MS;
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
            // (Brought back only once its old subscription is cancelled; while that's unpaid or
            // paused, paying it brings it back instead.)
            // Whether it can come back is the service's to say (a grant brings one back while no
            // new one is on sale); one from before says nothing, and then it's its plan on sale.
            resubscribe_label: (status.as_deref() == Some("canceled") && rental.resumable.unwrap_or_else(|| (said.resubscribe)(&plan_id(rental)))).then(|| "Resubscribe".into()),
            billing_label: matches!(status.as_deref(), Some("unpaid" | "past_due" | "paused")).then(|| "Update Payment".into()),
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

/// An ended rental still listed past its export window: the service keeps it (at most 7 more days)
/// only while it's still its owner's main computer, so it says that and how to hand main back, never
/// the past day it was to be deleted. Its data can no longer be exported. `erasesAt` (optional: a
/// service that says it) is when it's deleted anyway.
fn say_held_as_main(rental: &mut Rental, name: &str, until: jiff::Timestamp, said: &Said) {
    let raw = serde_json::to_value(&*rental).unwrap_or_default();
    let erases = raw["erasesAt"].as_str().and_then(|at| at.parse::<jiff::Timestamp>().ok()).filter(|at| *at > said.now);
    rental.line = Some(Line { words: "Ended · still your main computer".into(), short: Some("Still your main computer".into()), tone: Tone::Urgent });
    let then = erases.map_or_else(String::new, |at| format!(" If it's still your main computer on {}, it's deleted then.", at.to_zoned(said.zone.clone()).strftime("%-d %B %Y")));
    rental.banner = Some(Banner {
        title: format!("Plan ended — {name} is still your main computer"),
        deletes_at: erases.unwrap_or(until).to_string(),
        file_name: String::new(),
        export_label: None,
        export_note: Some(format!("Open Kuvo on another of your computers so it takes over as your main computer.{then}")),
        resubscribe_label: None,
        billing_label: None,
        heading: Some("Still your main computer".into()),
    });
}

/// A rented computer's plan as its page says it: its price, a change at renewal, when it renews
/// and whether the licence comes with it; what needs doing about it; cancelling it (`name`: the
/// computer's name); its size. A granted plan says its grant instead and an ended one its banner,
/// so neither gets these.
fn say_plan(rental: &mut Rental, name: &str, others: Others, said: &Said) {
    let raw = serde_json::to_value(&*rental).unwrap_or_default();
    let text = |field: &str| raw[field].as_str().filter(|value| !value.is_empty()).map(str::to_owned);
    rental.size = size(raw["cpus"].as_u64(), raw["memoryGb"].as_u64(), raw["diskGb"].as_u64());
    rental.plan_line = None;
    rental.notice = None;
    rental.cancel = None;
    if rental.state == State::Ended {
        return;
    }
    let granted = rental.granted == Some(true);
    let day = |iso: &str| iso.parse::<jiff::Timestamp>().ok().map(|at| at.to_zoned(said.zone.clone()).strftime("%-d %B %Y").to_string());
    let plan = plan_id(rental);
    let plan_name = sandbox_title((said.plan_name)(&plan).as_deref());
    let billing = text("billing").unwrap_or_default();
    let title = match (said.price)(&plan, &billing) {
        Some(price) => format!("{plan_name} · {price}"),
        None => plan_name,
    };
    let stops = text("status").as_deref() == Some("scheduled_cancel");
    // (A paid one that couldn't be made has its plan ended with its refund: it renews no more.
    // A grant's subscription reads canceled too, and is still cancelled from its page.)
    let ended = text("state").as_deref() == Some("failed") && !granted && text("status").as_deref() == Some("canceled");
    let renews = text("renews").filter(|_| !ended).and_then(|iso| day(&iso));
    if stops && let Some(grant) = rental.grant.as_mut() {
        grant.words = renews.as_ref().map_or_else(|| "It isn’t renewed.".into(), |day| format!("Works until {day}, and isn’t renewed."));
    }
    // A granted plan says its grant in place of a price and renewal.
    if !granted {
        let pending = if ended { (None, None) } else { (text("pendingPlan"), text("pendingBilling")) };
        let words = kuvo_protocol::paid::plan_line(
            (&plan, &billing), (pending.0.as_deref(), pending.1.as_deref()),
            renews.as_deref(), stops, said.plan_name, said.includes_licence,
        );
        rental.plan_line = Some(PlanLine { title, words });
    }
    rental.notice = match text("state").as_deref() {
        Some("renewal_failed") => Some(Notice { title: "Its renewal didn’t go through".into(), words: "Update your payment method before it’s paused.".into(), billing_label: Some("Open Billing".into()) }),
        Some("paused") => Some(Notice { title: "It’s paused".into(), words: "Its renewal wasn’t paid. Pay it to start it again.".into(), billing_label: Some("Open Billing".into()) }),
        Some("failed") => Some(Notice { title: "It couldn’t be made".into(), billing_label: None,
            words: if rental.refunded == Some(true) { "Kuvo has been told about it, and your payment was refunded." } else { "Kuvo has been told about it." }.into() }),
        _ => None,
    }
    // (A grant has nothing to pay.)
    .filter(|notice| !granted || notice.billing_label.is_none());
    if text("subscriptionId").is_some() && !ended && !stops {
        // (Bought in one checkout: those keep running and are still billed.)
        let rest = match others.going_on {
            0 => String::new(),
            1 => " The other sandbox billed with it goes on.".into(),
            others => format!(" The {others} other sandboxes billed with it go on."),
        };
        rental.cancel = Some(Cancel {
            label: "Cancel Sandbox".into(),
            title: format!("Cancel {name}?"),
            message: match &renews {
                Some(day) => format!("It keeps working until {day}, then it and everything on it are deleted.{rest}"),
                None => format!("It keeps working until the end of what you paid for, then it and everything on it are deleted.{rest}"),
            },
            // (The service refuses to guess which one is meant, also while one cancelled already still runs.)
            only: (others.running > 0).then_some(true),
            heading: "Cancel this sandbox".into(),
            line: match &renews {
                Some(day) => format!("It keeps working until {day}, then it’s deleted."),
                None => "It keeps working until the end of what you paid for, then it’s deleted.".into(),
            },
        });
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
            plan_name: &|plan| match plan { "starter" => Some("Small".into()), "pro" => Some("Medium".into()), "max" => Some("Large".into()), _ => None },
            price: &|plan, billing| (plan == "pro").then(|| if billing == "yearly" { "$490/yr".into() } else { "$49/mo".into() }),
            includes_licence: &|plan| Some(matches!(plan, "pro" | "max")),
            export: &|_| None,
        }
    }

    #[test]
    fn a_scheduled_change_says_when_and_which_terms_change() {
        let now = said("2026-12-28T10:00:00Z", true, true, &|_| None, &|_| true);
        let date = Some("2027-01-27T00:00:00Z");
        for (plan, next, billing, renews, words) in [
            ("pro", "starter", "monthly", date, "Changes to Small on 27 January 2027 · includes your work licence until then"),
            ("pro", "starter", "yearly", date, "Changes to Small, billed yearly, on 27 January 2027 · includes your work licence until then"),
            ("pro", "starter", "monthly", None, "Changes to Small at renewal · includes your work licence until then"),
            ("max", "pro", "monthly", date, "Changes to Medium on 27 January 2027 · includes your work licence"),
            ("starter", "starter", "yearly", date, "Changes to Small, billed yearly, on 27 January 2027"),
            ("starter", "starter", "monthly", date, "Renews 27 January 2027"),
        ] {
            let mut rented: Rental = serde_json::from_value(serde_json::json!({
                "id":"sbx_1","plan":plan,"billing":"monthly","state":"ready","computerKey":"key-1",
                "pendingPlan":next,"pendingBilling":billing,"overCapacity":false,"subscriptionId":"sub_1",
                "renews":renews,"status":"active"
            })).expect("a rental");
            say(&mut rented, Others::default(), &now);
            assert_eq!(rented.plan_line.expect("its plan").words, words);
        }
    }

    #[test]
    fn a_rented_plan_says_its_price_renewal_and_how_to_cancel_it() {
        let listed = |_: &str| Some("Builder".to_owned());
        let mut ready: Rental = serde_json::from_value(serde_json::json!({
            "id":"sbx_1","plan":"pro","billing":"monthly","state":"ready","computerKey":"key-1",
            "pendingPlan":"max","pendingBilling":null,"overCapacity":false,"subscriptionId":"sub_1",
            "renews":"2026-12-28T00:00:00Z","status":"active","cpus":4,"memoryGb":8,"diskGb":80
        })).expect("a rental");
        say(&mut ready, Others::default(), &said("2026-12-08T10:00:00Z", true, true, &listed, &|_| true));
        let line = ready.plan_line.as_ref().expect("its plan");
        assert_eq!(line.title, "Medium sandbox · $49/mo");
        assert_eq!(line.words, "Changes to Large on 28 December 2026 · includes your work licence");
        assert_eq!(ready.size.as_deref(), Some("4 CPUs · 8 GB memory · 80 GB disk"));
        let cancel = ready.cancel.as_ref().expect("cancelled from its page");
        assert_eq!(cancel.title, "Cancel Builder?");
        assert!(cancel.message.contains("28 December 2026"));
        assert!(ready.notice.is_none(), "nothing to do while it's ready");

        let mut paused: Rental = serde_json::from_value(serde_json::json!({
            "id":"sbx_2","plan":"pro","billing":"monthly","state":"paused","computerKey":null,
            "pendingPlan":null,"pendingBilling":null,"overCapacity":false,"subscriptionId":"sub_2","renews":null,"status":"past_due"
        })).expect("a rental");
        say(&mut paused, Others::default(), &said("2026-12-08T10:00:00Z", true, true, &listed, &|_| true));
        assert_eq!(paused.notice.as_ref().and_then(|notice| notice.billing_label.as_deref()), Some("Open Billing"));

        let mut granted = rental("ready", None);
        say(&mut granted, Others::default(), &said("2026-12-08T10:00:00Z", true, true, &listed, &|_| true));
        assert!(granted.plan_line.is_none(), "a grant says its own line");
        assert_eq!(granted.cancel.as_ref().map(|cancel| cancel.label.as_str()), Some("Cancel Sandbox"), "a grant is cancelled as a paid plan is");

        // One that couldn't be made says so, and that Kuvo knows, granted or paid.
        let mut failed = rental("failed", None);
        say(&mut failed, Others::default(), &said("2026-12-08T10:00:00Z", true, true, &listed, &|_| true));
        let notice = failed.notice.as_ref().expect("a failed rental says so");
        assert_eq!((notice.title.as_str(), notice.words.as_str(), notice.billing_label.as_deref()), ("It couldn’t be made", "Kuvo has been told about it.", None));

        // Paid and refunded (only once the refund is confirmed): it says so, and its plan has ended.
        let mut refunded: Rental = serde_json::from_value(serde_json::json!({
            "id":"sbx_3","plan":"pro","billing":"monthly","state":"failed","refunded":true,"computerKey":null,
            "pendingPlan":null,"pendingBilling":null,"overCapacity":false,"subscriptionId":"sub_3",
            "renews":"2026-12-28T00:00:00Z","status":"canceled"
        })).expect("a rental");
        say(&mut refunded, Others::default(), &said("2026-12-08T10:00:00Z", true, true, &listed, &|_| true));
        assert_eq!(refunded.notice.as_ref().map(|notice| notice.words.as_str()), Some("Kuvo has been told about it, and your payment was refunded."));
        assert!(refunded.cancel.is_none(), "nothing left to cancel");
        assert!(!refunded.plan_line.as_ref().expect("its plan").words.contains("Renews"), "it renews no more");
    }

    /// Cancelled, a sandbox says until when it works, never that it renews or changes, and offers no
    /// second Cancel. One of several says the others go on, and is cancelled by its own route.
    #[test]
    fn a_cancelled_plan_says_when_it_stops_and_one_of_several_leaves_the_others() {
        let listed = |_: &str| Some("Builder".to_owned());
        let rented = |status: &str| serde_json::from_value::<Rental>(serde_json::json!({
            "id":"sbx_1","plan":"pro","billing":"monthly","state":"ready","computerKey":"key-1",
            "pendingPlan":"max","pendingBilling":null,"overCapacity":false,"subscriptionId":"sub_1",
            "renews":"2026-12-28T00:00:00Z","status":status
        })).expect("a rental");
        let now = said("2026-12-08T10:00:00Z", true, true, &listed, &|_| true);
        for (running, going_on, rest) in [(0, 0, None), (1, 0, None), (1, 1, Some("The other sandbox billed with it goes on.")), (3, 2, Some("The 2 other sandboxes billed with it go on."))] {
            let mut one = rented("active");
            say(&mut one, Others { running, going_on }, &now);
            let cancel = one.cancel.expect("cancelled from its page");
            assert_eq!(cancel.message, ["It keeps working until 28 December 2026, then it and everything on it are deleted."].into_iter().chain(rest).collect::<Vec<_>>().join(" "));
            assert_eq!(cancel.only, (running > 0).then_some(true));
        }
        let mut stopping = rented("scheduled_cancel");
        say(&mut stopping, Others { running: 1, going_on: 1 }, &now);
        assert_eq!(stopping.plan_line.as_ref().map(|line| line.words.as_str()), Some("Works until 28 December 2026, and isn’t renewed · includes your work licence"));
        assert!(stopping.cancel.is_none() && !goes_on(&stopping) && goes_on(&rented("active")));
        let mut granted = rented("scheduled_cancel");
        granted.granted = Some(true);
        say(&mut granted, Others::default(), &now);
        assert_eq!(granted.grant.map(|grant| grant.words).as_deref(), Some("Works until 28 December 2026, and isn’t renewed."));
    }

    #[test]
    fn money_groups_thousands_as_prices_are_written() {
        assert_eq!((money(147_000, "USD"), money(1_583, "USD"), money(100_000_000, "EUR"), money(4_900, "")), ("$1,470".into(), "$15.83".into(), "1,000,000 EUR".into(), "$49".into()));
    }

    #[test]
    fn plans_say_their_prices_counts_and_room() {
        let mut offer = serde_json::json!({"sales":"open","sandboxLimit":3,"plans":[
            {"id":"starter","name":"Small","currency":"USD","monthlyCents":1900,"yearlyCents":19000,"units":1,"available":true,"includesLicence":false,"most":1},
            {"id":"pro","name":"Medium","currency":"USD","monthlyCents":4900,"yearlyCents":49000,"units":2,"available":true,"includesLicence":true,"cpus":4,"memoryGb":8}
        ],"licence":{"name":"","currency":"USD","monthlyCents":900,"yearlyCents":9000}});
        say_plans(&mut offer, Some(1));
        assert_eq!(price(&offer, "pro", "monthly").as_deref(), Some("$49/mo"));
        assert_eq!(price(&offer, "pro", "yearly").as_deref(), Some("$490/yr"));
        assert_eq!(offer["from"], "$19 a month");
        assert_eq!(offer["saving"], "2 months free");
        assert_eq!(offer["room"], 2, "the account's limit less what it has");
        assert_eq!((offer["plans"][0]["most"].as_u64(), offer["plans"][1]["most"].as_u64()), (Some(1), Some(2)), "a grant's own room, else the account's");
        let pro = &offer["plans"][1]["shown"];
        assert_eq!((pro["monthly"]["price"].as_str(), pro["monthly"]["per"].as_str()), (Some("$49"), Some("/ month per sandbox")));
        for (billing, unit, period) in [("monthly", 4900, "/mo"), ("yearly", 49000, "/yr")] {
            let totals = pro[billing]["shortTotals"].as_array().unwrap();
            assert_eq!(totals.len(), MOST_AT_ONCE as usize);
            for count in 1..=MOST_AT_ONCE {
                assert_eq!(totals[count as usize - 1], format!("{}{period}", money(unit * count, "USD")));
            }
        }
        assert_eq!(pro["monthly"]["buy"][0], "Add");
        assert_eq!(pro["monthly"]["buy"][1], "Add 2 · $98/mo");
        assert_eq!(pro["monthly"]["totals"][1], "$98 a month");
        assert_eq!(pro["yearly"]["per"], "/ year per sandbox");
        assert_eq!(pro["yearly"]["buy"][1], "Add 2 · $980/yr");
        assert_eq!(pro["yearly"]["under"], "$40.83 a month per sandbox, billed yearly");
        assert_eq!(pro["monthly"]["buy"].as_array().map(Vec::len), Some(MOST_AT_ONCE as usize));
        assert_eq!(pro["specs"].as_array().map(Vec::len), Some(2), "only the specs the service gives");
        assert!(offer["plans"][0]["shown"]["size"].is_null());
        assert_eq!(offer["licenceShown"]["name"], "Work licence");
        assert_eq!(offer["licenceShown"]["monthlyShort"], "$9/mo");
        let mut unknown = offer.clone();
        unknown.as_object_mut().map(|o| o.remove("room"));
        say_plans(&mut unknown, None);
        assert!(unknown["room"].is_null(), "not said while what it has isn't known");
    }

    #[test]
    fn an_ended_plan_says_its_days_to_export_then_when_it_deletes() {
        let listed = |_: &str| Some("Sandbox".to_owned());
        let can = |_: &str| true;
        let mut ended = rental("ended", Some("2026-12-20T09:00:00Z"));
        say(&mut ended, Others::default(), &said("2026-12-08T10:00:00Z", true, true, &listed, &can));
        assert_eq!(ended.line.as_ref().map(|line| (line.words.as_str(), line.tone)), Some(("Ended · 12 days to export", Tone::Quiet)));
        assert_eq!(ended.line.as_ref().and_then(|line| line.short.as_deref()), Some("12 days to export"));
        let banner = ended.banner.as_ref().expect("a banner");
        assert_eq!(banner.title, "Plan ended — Sandbox deletes on 20 December 2026 (12 days left)");
        assert_eq!(banner.heading, None, "its banner says it: nothing under its name");
        assert_eq!(banner.file_name, "Sandbox-export-2026-12-08.tar");
        assert_eq!((banner.export_label.as_deref(), banner.resubscribe_label.as_deref(), banner.billing_label.as_deref()), (Some("Export Data"), Some("Resubscribe"), None));
        let mut unpaid = rental("ended", Some("2026-12-20T09:00:00Z"));
        unpaid.status = serde_json::from_value(serde_json::json!("past_due")).expect("a status");
        say(&mut unpaid, Others::default(), &said("2026-12-08T10:00:00Z", true, true, &listed, &can));
        let banner = unpaid.banner.as_ref().expect("a banner");
        assert_eq!((banner.resubscribe_label.as_deref(), banner.billing_label.as_deref()), (None, Some("Update Payment")), "paying it brings it back: no Resubscribe while it's unpaid");
        // The service says whether it can come back, whatever's on sale: a grant's comes back on
        // it while sales are paused; one it says can't, doesn't.
        let mut granted = rental("ended", Some("2026-12-20T09:00:00Z"));
        granted.resumable = Some(true);
        say(&mut granted, Others::default(), &said("2026-12-08T10:00:00Z", true, false, &listed, &can));
        assert_eq!(granted.banner.as_ref().and_then(|banner| banner.resubscribe_label.as_deref()), Some("Resubscribe"));
        granted.resumable = Some(false);
        say(&mut granted, Others::default(), &said("2026-12-08T10:00:00Z", true, true, &listed, &can));
        assert_eq!(granted.banner.as_ref().and_then(|banner| banner.resubscribe_label.as_deref()), None);
        say(&mut ended, Others::default(), &said("2026-12-18T10:00:00Z", true, true, &listed, &can));
        assert_eq!(ended.line.as_ref().map(|line| (line.words.as_str(), line.tone)), Some(("Ended · 2 days to export", Tone::Quiet)), "quiet before its last day");
        say(&mut ended, Others::default(), &said("2026-12-19T10:00:00Z", false, false, &listed, &can));
        assert_eq!(ended.line.as_ref().map(|line| (line.words.as_str(), line.tone)), Some(("Deletes in 1 day", Tone::Urgent)));
        let banner = ended.banner.as_ref().expect("a banner");
        assert_eq!(banner.heading.as_deref(), Some("Deletes in 1 day"), "its last day under its name");
        assert_eq!((banner.export_label.as_deref(), banner.resubscribe_label.as_deref()), (None, None), "export only where the account is");
        assert_eq!(banner.export_note.as_deref(), Some("Export it from Studio, which holds your Kuvo Account."));
    }

    /// Still listed past its window, the service is keeping it as its owner's main computer: it
    /// says so and how to hand main back, never a past day, and nothing can be exported or bought.
    #[test]
    fn an_ended_plan_kept_as_the_main_computer_says_so_and_no_past_day() {
        let listed = |_: &str| Some("Sandbox".to_owned());
        let can = |_: &str| true;
        let mut held = rental("ended", Some("2026-12-20T09:00:00Z"));
        held.status = serde_json::from_value(serde_json::json!("canceled")).expect("a status");
        say(&mut held, Others::default(), &said("2026-12-21T10:00:00Z", true, true, &listed, &can));
        assert_eq!(held.line.as_ref().map(|line| line.tone), Some(Tone::Urgent));
        let banner = held.banner.as_ref().expect("a banner");
        assert!(!banner.title.contains("20 December") && !banner.export_note.as_deref().unwrap_or_default().contains("December"), "no past day");
        assert_eq!((banner.export_label.as_deref(), banner.resubscribe_label.as_deref(), banner.billing_label.as_deref()), (None, None, None));
        assert!(banner.export_note.as_deref().is_some_and(|note| note.contains("another of your computers")), "how to hand main back");
        // A service that says when it's deleted anyway: that day, while it's still ahead.
        let mut held: Rental = serde_json::from_value({
            let mut raw = serde_json::to_value(&held).expect("a rental");
            raw["erasesAt"] = serde_json::json!("2026-12-27T09:00:00Z");
            raw
        }).expect("a rental");
        say(&mut held, Others::default(), &said("2026-12-21T10:00:00Z", true, true, &listed, &can));
        let banner = held.banner.as_ref().expect("a banner");
        assert!(banner.export_note.as_deref().is_some_and(|note| note.contains("27 December 2026")));
        assert_eq!(banner.deletes_at, "2026-12-27T09:00:00Z");
    }

    #[test]
    fn an_export_in_its_last_days_stays_urgent() {
        let listed = |_: &str| Some("Sandbox".to_owned());
        let can = |_: &str| true;
        let exporting = |_: &str| serde_json::from_value::<Export>(serde_json::json!({"state":"exporting","words":"Exporting… 1.4 / 4.2 GB","short":"Exporting… 33%","doneBytes":1_400_000_000u64,"totalBytes":4_200_000_000u64})).ok();
        let mut ended = rental("ended", Some("2026-12-20T09:00:00Z"));
        let mut now = said("2026-12-19T10:00:00Z", true, true, &listed, &can);
        now.export = &exporting;
        say(&mut ended, Others::default(), &now);
        assert_eq!(ended.line.as_ref().map(|line| (line.words.as_str(), line.tone)), Some(("Exporting… 33%", Tone::Urgent)));
        assert_eq!(ended.banner.as_ref().map(|banner| banner.title.as_str()), Some("Plan ended — Sandbox deletes on 20 December 2026 (1 day left)"));
        assert_eq!(ended.banner.as_ref().and_then(|banner| banner.heading.as_deref()), None, "its export is said in its banner");
    }

    #[test]
    fn a_granted_plan_says_so_instead_of_billing() {
        let mut granted = rental("ready", None);
        say(&mut granted, Others::default(), &said("2026-12-08T10:00:00Z", true, true, &|_| None, &|_| true));
        let grant = granted.grant.expect("a grant");
        assert_eq!((grant.title.as_str(), grant.words.as_str()), ("Medium sandbox · Complimentary grant", GRANTED));
        assert!(granted.banner.is_none());
    }

    #[test]
    fn new_sandboxes_are_numbered_after_the_first() {
        assert_eq!(new_name([]), "Sandbox");
        assert_eq!(new_name(["Studio", "Sandbox"]), "Sandbox 2");
        assert_eq!(new_name(["sandbox", "Sandbox 2"]), "Sandbox 3");
    }

    #[test]
    fn a_subscription_says_what_it_costs_from_the_prices_known_here() {
        use serde_json::json;
        let known = json!({ "licence": { "monthlyCents": 1200, "yearlyCents": 12000, "currency": "USD" }, "plans": [{ "id": "pro", "monthlyCents": 4900, "yearlyCents": 49000, "currency": "USD" }] });
        let mut licence = json!({ "kind": "licence", "status": "active", "billing": "yearly", "periodEnd": "2027-01-14T12:00:00Z" });
        say_paid(&mut licence, Some(&known));
        assert_eq!(licence["paid"]["words"], "$120 a year, renews 14 January 2027.");
        let mut rented = json!({ "kind": "sandbox", "status": "active", "billing": "monthly", "periodEnd": "2027-01-14T12:00:00Z",
            "sandbox": { "id": "a", "plan": "pro", "state": "ready" }, "sandboxes": [{ "id": "a", "plan": "pro", "state": "ready" }, { "id": "b", "plan": "gone", "state": "renewal_failed" }] });
        say_paid(&mut rented, Some(&known));
        assert_eq!(rented["sandbox"]["paid"]["words"], "$49 a month, renews 14 January 2027.");
        assert_eq!((&rented["sandboxes"][0]["paid"], &rented["sandboxes"][1]["paid"]["warning"]), (&rented["sandbox"]["paid"], &json!(true)));
        // One cancelled by itself says its own end; the others, that they renew.
        let mut one_ends = rented.clone();
        one_ends["sandboxes"][0]["endsAt"] = json!("2027-01-14T12:00:00Z");
        one_ends["sandboxes"][1]["state"] = json!("ready");
        say_paid(&mut one_ends, Some(&known));
        assert_eq!((&one_ends["sandboxes"][0]["paid"]["words"], &one_ends["sandboxes"][1]["paid"]["words"]), (&json!("Works until 14 January 2027, and isn’t renewed."), &json!("Renews 14 January 2027.")));
        let mut granted = json!({ "kind": "sandbox", "granted": true, "status": "active", "sandbox": { "plan": "pro", "state": "ready" } });
        say_paid(&mut granted, Some(&known));
        assert!(granted["sandbox"]["paid"].is_null());
    }
}
