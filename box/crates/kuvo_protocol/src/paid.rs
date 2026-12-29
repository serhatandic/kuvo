//! What something you pay for says under its name on Settings › Kuvo Account, and what can be done
//! about it: the box says it into each subscription (`paid`) and into each of its sandboxes, and a
//! client draws it as it is.
use serde_json::{Value, json};

/// How the billing stands, as the account service says it.
pub struct Paid<'a> {
    /// "$12 a month", where it's known.
    pub price: Option<&'a str>,
    pub status: &'a str,
    /// The day it renews or ends, as people read it.
    pub day: Option<&'a str>,
}

fn sentence(parts: impl IntoIterator<Item = String>) -> String {
    let words = parts.into_iter().collect::<Vec<_>>().join(", ");
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).chain(['.']).collect()).unwrap_or_default()
}

/// The work licence bought on its own.
pub fn licence(paid: &Paid) -> Value {
    let cancel = json!({
        "label": "Cancel Licence",
        "title": "Cancel your work licence?",
        "message": match paid.day {
            Some(day) => format!("It stays active until {day}, and isn’t renewed."),
            None => "It stays active until the end of what you paid for, and isn’t renewed.".into(),
        },
    });
    match paid.status {
        // (What the service does next, and when, isn't told: only what's known is said.)
        "past_due" | "unpaid" => json!({ "words": "The last payment didn’t go through.", "warning": true, "billingLabel": "Fix Payment" }),
        "scheduled_cancel" => json!({ "words": paid.day.map_or("It isn’t renewed.".into(), |day| format!("Active until {day}, and not renewed.")) }),
        _ => json!({ "words": renewing(paid), "cancel": cancel }),
    }
}

/// A rented sandbox, in `state`. What can be done about it is on its own page.
pub fn sandbox(paid: &Paid, state: &str) -> Value {
    let warns = |words: &str| json!({ "words": words, "warning": true });
    match state {
        // (No longer kept, as far as is known here: only that it ended. See `ended`.)
        "ended" => json!({ "words": "Ended." }),
        "starting" => json!({ "words": sentence(paid.price.map(str::to_owned).into_iter().chain(["getting ready".into()])) }),
        "failed" => warns("It couldn’t be made."),
        "renewal_failed" => warns("Its renewal didn’t go through."),
        "paused" => warns("Paused, as its renewal wasn’t paid."),
        _ if paid.status == "scheduled_cancel" => json!({ "words": paid.day.map_or("It isn’t renewed.".into(), |day| format!("Works until {day}, and isn’t renewed.")) }),
        _ => json!({ "words": renewing(paid) }),
    }
}

/// A sandbox whose plan ended, while it's still kept.
pub enum Ended<'a> {
    /// Until this day, as people read it.
    Kept(&'a str),
    /// Its files are being saved, for as long as that takes.
    Saving,
    /// Past its day, as it's still its owner's main computer.
    StillMain,
}

/// What a sandbox whose plan ended says: until when it's kept, never a price or a renewal.
/// (`ended`: a client from before lists only those that go on.)
pub fn ended(ended: &Ended) -> Value {
    let words = match ended {
        Ended::Kept(day) => format!("Ended. Kept until {day}."),
        Ended::Saving => "Ended. Its files are being saved.".into(),
        Ended::StillMain => "Ended. It’s still your main computer.".into(),
    };
    json!({ "words": words, "ended": true })
}

/// The plan line on a sandbox's page. Both pending fields can be present even when
/// just one changes. Compare them with the sandbox's own terms in effect today.
pub fn plan_line(
    (plan, billing): (&str, &str),
    (pending_plan, pending_billing): (Option<&str>, Option<&str>),
    day: Option<&str>,
    stops: bool,
    name: impl Fn(&str) -> Option<String>,
    includes_licence: impl Fn(&str) -> Option<bool>,
) -> String {
    let next = pending_plan.unwrap_or(plan);
    let billed = pending_billing.filter(|period| *period != billing);
    let changing = !stops && (next != plan || billed.is_some());
    let mut words = if stops {
        day.map_or_else(|| "It isn’t renewed".into(), |day| format!("Works until {day}, and isn’t renewed"))
    } else if changing {
        let to = name(next).map(|name| format!(" to {name}")).unwrap_or_default();
        let when = day.map_or_else(|| "at renewal".into(), |day| format!("on {day}"));
        match billed {
            Some(period) => format!("Changes{to}, billed {period}, {when}"),
            None => format!("Changes{to} {when}"),
        }
    } else {
        day.map(|day| format!("Renews {day}")).unwrap_or_default()
    };
    if includes_licence(plan) == Some(true) {
        words.push_str(if words.is_empty() { "Includes your work licence" } else { " · includes your work licence" });
        if changing && includes_licence(next) == Some(false) {
            words.push_str(" until then");
        }
    }
    words
}

fn renewing(paid: &Paid) -> String {
    sentence(paid.price.map(str::to_owned).into_iter().chain(paid.day.map(|day| format!("renews {day}"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_you_pay_for_says_its_price_and_when_it_renews_or_what_is_wrong() {
        let paid = |status| Paid { price: Some("$12 a month"), status, day: Some("14 January 2027") };
        let active = licence(&paid("active"));
        assert_eq!(active["words"], "$12 a month, renews 14 January 2027.");
        assert_eq!(active["cancel"]["message"], "It stays active until 14 January 2027, and isn’t renewed.");
        let due = licence(&paid("past_due"));
        assert_eq!((&due["warning"], &due["billingLabel"], &due["cancel"]), (&json!(true), &json!("Fix Payment"), &Value::Null));
        assert_eq!(licence(&paid("scheduled_cancel")), json!({ "words": "Active until 14 January 2027, and not renewed." }));
        assert_eq!(sandbox(&paid("active"), "starting")["words"], "$12 a month, getting ready.");
        assert_eq!(sandbox(&paid("past_due"), "renewal_failed")["warning"], true);
        assert_eq!(ended(&Ended::Kept("17 November 2026")), json!({ "words": "Ended. Kept until 17 November 2026.", "ended": true }));
        for (state, said) in [("ended", sandbox(&paid("active"), "ended")), ("saving", ended(&Ended::Saving)), ("main", ended(&Ended::StillMain))] {
            let words = said["words"].as_str().unwrap();
            assert!(words.starts_with("Ended.") && !words.contains("renews") && !words.contains('$'), "{state}: {words}");
        }
        // What isn't known isn't said.
        let unknown = Paid { price: None, status: "active", day: None };
        assert_eq!((licence(&unknown)["words"].clone(), sandbox(&unknown, "ready")["words"].clone()), (json!(""), json!("")));
        assert_eq!(licence(&Paid { price: None, ..paid("active") })["words"], "Renews 14 January 2027.");
    }
}
