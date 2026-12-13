//! User-set limits. A cap is a percentage of an accepted plan reading, not a
//! forecast or an instruction to the coding agent.
use kuvo_engine::{CapInForce, PlanMeter, PlanReading};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Thresholds {
    pub session: Option<u8>,
    pub weekly: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Caps {
    pub default: Thresholds,
    pub accounts: BTreeMap<String, Thresholds>,
    pub conversations: BTreeMap<String, Thresholds>,
}

impl Caps {
    pub fn enabled(&self) -> bool {
        std::iter::once(&self.default)
            .chain(self.accounts.values())
            .chain(self.conversations.values())
            .any(|t| [t.session, t.weekly].into_iter().flatten().any(|p| p > 0))
    }
    pub fn valid(&self) -> bool {
        let valid = |t: &Thresholds| {
            [t.session, t.weekly]
                .into_iter()
                .flatten()
                .all(|p| p <= 100)
        };
        let map = |m: &BTreeMap<String, Thresholds>| {
            m.len() <= 500
                && m.iter().all(|(id, t)| {
                    !id.is_empty()
                        && id.len() <= 200
                        && !id.chars().any(char::is_control)
                        && valid(t)
                })
        };
        valid(&self.default)
            && map(&self.accounts)
            && map(&self.conversations)
            && serde_json::to_string(self).is_ok_and(|wire| wire.encode_utf16().count() <= 60_000)
    }

    /// Conversation overrides inherit the default per window; a plan-wide ceiling
    /// and a same-plan lead's own cap are additional constraints, not bypasses.
    pub fn percent(&self, account: &str, conversations: &[String], minutes: u32) -> Option<u8> {
        self.cap(account, conversations, minutes).map(|(percent, _, _)| percent)
    }

    /// The cap in force, the setting it comes from, and the bot or session whose it is (for its
    /// own, its bot's and a lead's). Where two are equal, the conversation's own is named before
    /// the account's, and that before a lead's.
    pub fn cap(&self, account: &str, conversations: &[String], minutes: u32) -> Option<(u8, Source, Option<String>)> {
        fn at(t: &Thresholds, minutes: u32) -> Option<u8> {
            match minutes {
                300 => t.session,
                10080 => t.weekly,
                _ => None,
            }
        }
        let get = |id: &str| self.conversations.get(id).and_then(|t| at(t, minutes));
        let own = conversations
            .first()
            .and_then(|id| get(id).map(|p| (p, if id.starts_with("bot_") { Source::Bot } else { Source::Own }, Some(id.clone()))))
            .or_else(|| {
                conversations
                    .get(1)
                    .filter(|id| id.starts_with("bot_"))
                    .and_then(|id| get(id).map(|p| (p, Source::Bot, Some(id.clone()))))
            })
            .or_else(|| at(&self.default, minutes).map(|p| (p, Source::Default, None)));
        let account = self.accounts.get(account).and_then(|t| at(t, minutes)).map(|p| (p, Source::Account, None));
        // (A session's own bot comes second in the list: its cap is the session's own, not a lead's.)
        let leads = conversations.iter().enumerate().skip(1).filter_map(|(i, id)| {
            get(id).map(|p| (p, if i == 1 && id.starts_with("bot_") { Source::Bot } else { Source::Lead }, Some(id.clone())))
        });
        own.into_iter()
            .chain(account)
            .chain(leads)
            .filter(|(p, _, _)| *p > 0)
            .min_by_key(|(p, _, _)| *p)
    }
}

/// Which setting a cap in force comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The session's own.
    Own,
    /// Its bot's own.
    Bot,
    /// Settings' default for every conversation.
    Default,
    /// The account's ceiling.
    Account,
    /// The conversation that started it, on the same plan.
    Lead,
}

impl Source {
    pub fn id(self) -> &'static str {
        match self {
            Source::Own => "own",
            Source::Bot => "bot",
            Source::Default => "default",
            Source::Account => "account",
            Source::Lead => "lead",
        }
    }
}

/// What may be typed for a cap: a whole percentage from 0 to 100, with or without "%" ("65",
/// "65%", " 65 % "), "off" (0), or nothing (none: it follows, or there's no cap).
pub fn parse(text: &str) -> Result<Option<u8>, &'static str> {
    let text = text.trim();
    let text = text.strip_suffix('%').unwrap_or(text).trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.eq_ignore_ascii_case("off") {
        return Ok(Some(0));
    }
    text.parse::<u8>().ok().filter(|p| *p <= 100).map(Some).ok_or(REFUSED)
}

/// Why what was typed isn't a cap.
pub const REFUSED: &str = "Enter a whole percentage from 0 to 100, such as 65.";

/// The unit beside a cap's field.
fn unit() -> serde_json::Value {
    serde_json::json!({"name":"%","factor":1,"decimals":0,"rounding":"nearest"})
}

/// Where a cap is typed: Settings' defaults (`cap-default-`), an account's ceiling
/// (`cap-account-<id>:`) or one conversation's own (`cap-conversation-`, `follows`: what each
/// window follows from Settings). Empty is off for a default, no extra cap for an account, and
/// follows Settings for a conversation, where 0 turns it off. `short` names the window where a
/// row is one line beside its meter.
pub fn rows(
    prefix: &str,
    thresholds: &Thresholds,
    follows: Option<&Thresholds>,
    can: &serde_json::Value,
    based: &serde_json::Value,
) -> Vec<serde_json::Value> {
    use serde_json::json;
    let account = prefix.starts_with("cap-account-");
    [("session", "5-hour limit", "5 hours", thresholds.session, follows.map(|t| t.session)), ("weekly", "Weekly limit", "Week", thresholds.weekly, follows.map(|t| t.weekly))]
        .into_iter().map(|(field, title, short, cap, follows)| {
            let (value, placeholder) = match follows {
                Some(default) => (
                    match cap { Some(0) => "Off".to_owned(), Some(p) => p.to_string(), None => String::new() },
                    match default.filter(|p| *p > 0) { Some(p) => format!("{p}%"), None => "Off".to_owned() },
                ),
                None => (
                    cap.filter(|p| *p > 0).map(|p| p.to_string()).unwrap_or_default(),
                    if account { "None" } else { "Off" }.to_owned(),
                ),
            };
            let mut row = json!({"id":format!("{prefix}{field}"),"title":title,"kind":"text","unit":unit(),
                "value":value,"placeholder":placeholder,"can":can,"based":based});
            // Only conversation meters take these fields. Settings rows use the title and id.
            if follows.is_some() {
                row["window"] = json!(field);
                row["short"] = json!(short);
            }
            if prefix == "cap-default-" {
                row["line"] = json!("New turns wait once this much of the plan is used.");
            }
            row
        }).collect()
}

/// How close to its cap a window's use is said to be near it, in points.
const NEAR: f64 = 10.;

/// What a conversation's own rows (`rows`, `follows` given) say of its plan now: `meter` (how much
/// is used, and whether that's near the cap) or `unread`, why there's none to draw; `cap`, the one
/// its next turn is held at, with the setting it comes from; and `stricter`, in words, where that
/// isn't the one typed here or Settings'. `owner` is the bot or session whose rows they are.
pub fn metered(rows: &mut [serde_json::Value], owner: &str, meters: Option<&[PlanMeter]>) {
    use serde_json::json;
    for row in rows {
        let minutes = if row["window"] == "session" { 300 } else { 10080 };
        let meter = meters.and_then(|meters| meters.iter().find(|meter| meter.minutes == minutes));
        let cap = meter.and_then(|meter| meter.cap.as_ref());
        match meter.map(|meter| meter.reading) {
            Some(PlanReading::Used(used)) => {
                let near = cap.is_some_and(|cap| used * 100. + 1e-9 >= f64::from(cap.percent) - NEAR);
                row["meter"] = json!({"used":used,"near":near});
            }
            Some(PlanReading::Resetting) => row["unread"] = json!("Checking the reset"),
            Some(PlanReading::Unread) | None => row["unread"] = json!("No current reading"),
        }
        if let (Some(meter), Some(cap)) = (meter, cap) {
            row["cap"] = json!({"percent":cap.percent,"from":cap.from});
            if let Some(words) = stricter(owner, meter, cap) {
                row["stricter"] = json!(words);
            }
        }
    }
}

/// Why a cap other than the one typed here, or the one Settings gives it, is in force.
fn stricter(owner: &str, meter: &PlanMeter, cap: &CapInForce) -> Option<String> {
    let percent = cap.percent;
    let of = if meter.minutes == 300 { "the 5-hour limit" } else { "the week" };
    let name = cap.name.as_deref();
    match cap.from {
        "account" => Some(format!("{} pauses every conversation at {percent}% of {of}.", meter.account)),
        "lead" => Some(match name {
            Some(name) => format!("{name} started this session on the same plan, so it pauses at {name}’s {percent}% of {of}."),
            None => format!("The conversation that started this one is on the same plan, so this one pauses at its {percent}% of {of}."),
        }),
        // (A bot's card over a session with a cap of its own, or the other way round.)
        "own" | "bot" if cap.whose.as_deref() != Some(owner) => Some(match (cap.from, name) {
            ("bot", Some(name)) => format!("{name}’s own cap pauses it at {percent}% of {of}."),
            ("bot", None) => format!("Its bot’s own cap pauses it at {percent}% of {of}."),
            _ => format!("This session’s own cap pauses it at {percent}% of {of}."),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cap_is_typed_as_a_whole_percentage_with_or_without_its_sign() {
        for (typed, read) in [("65", Some(65)), ("65%", Some(65)), (" 65 % ", Some(65)), ("100", Some(100)), ("0", Some(0)), ("Off", Some(0)), ("", None), ("  ", None)] {
            assert_eq!(parse(typed), Ok(read), "{typed:?}");
        }
        for typed in ["101", "6.5", "65 percent", "-1", "1e2"] {
            assert_eq!(parse(typed), Err(REFUSED), "{typed:?}");
        }
    }

    #[test]
    fn rows_are_typed_and_say_what_an_empty_field_means() {
        let can = serde_json::json!(true);
        let based = serde_json::json!(3);
        let default = Thresholds { session: None, weekly: Some(80) };
        let rows = rows("cap-default-", &default, None, &can, &based);
        assert_eq!((rows[0]["value"].as_str(), rows[0]["placeholder"].as_str()), (Some(""), Some("Off")));
        assert_eq!((rows[1]["kind"].as_str(), rows[1]["value"].as_str()), (Some("text"), Some("80")));
        let account = rows_for_account(&can, &based);
        assert_eq!(account[0]["placeholder"], "None");
        assert!(account[0].get("line").is_none());
        let own = Thresholds { session: Some(0), weekly: None };
        let rows = super::rows("cap-conversation-", &own, Some(&default), &can, &based);
        assert_eq!((rows[0]["value"].as_str(), rows[1]["value"].as_str(), rows[1]["placeholder"].as_str()), (Some("Off"), Some(""), Some("80%")));
        assert_eq!((rows[0]["short"].as_str(), rows[1]["short"].as_str()), (Some("5 hours"), Some("Week")));
    }

    /// `owner`'s weekly row over `meter`, beside a 5-hour window nothing is known of.
    fn week(owner: &str, meter: PlanMeter) -> serde_json::Value {
        let can = serde_json::json!(true);
        let mut rows = rows("cap-conversation-", &Thresholds::default(), Some(&Thresholds::default()), &can, &can);
        metered(&mut rows, owner, Some(&[meter]));
        assert_eq!((rows[0]["unread"].as_str(), rows[0].get("meter"), rows[0].get("cap")), (Some("No current reading"), None, None));
        rows.remove(1)
    }

    fn weekly(reading: PlanReading, cap: Option<(u8, &'static str, Option<&str>, Option<&str>)>) -> PlanMeter {
        PlanMeter {
            account: "Claude Code · Max".into(), minutes: 10080, reading,
            cap: cap.map(|(percent, from, whose, name)| CapInForce { percent, from, whose: whose.map(Into::into), name: name.map(Into::into) }),
        }
    }

    #[test]
    fn a_meter_is_drawn_only_from_a_current_reading() {
        // (Near from 10 points under the cap: 55% of 65%, not a hair under it.)
        for (used, near) in [(0.5499, false), (0.55, true), (0.65, true), (0.9, true)] {
            let row = week("bot_mira", weekly(PlanReading::Used(used), Some((65, "bot", Some("bot_mira"), Some("Mira")))));
            assert_eq!(row["meter"], serde_json::json!({"used":used,"near":near}), "{used}");
            assert!(row.get("unread").is_none() && row.get("stricter").is_none(), "{row}");
            assert_eq!(row["cap"], serde_json::json!({"percent":65,"from":"bot"}));
        }
        // Off: how much is used shows, with nothing to be near.
        let off = week("bot_mira", weekly(PlanReading::Used(0.99), None));
        assert_eq!((off["meter"]["near"].as_bool(), off.get("cap")), (Some(false), None));
        // No reading is never an empty meter, and the cap is still said.
        for (reading, words) in [(PlanReading::Resetting, "Checking the reset"), (PlanReading::Unread, "No current reading")] {
            let row = week("bot_mira", weekly(reading, Some((80, "default", None, None))));
            assert_eq!((row["unread"].as_str(), row.get("meter")), (Some(words), None));
            assert_eq!(row["cap"]["percent"], 80);
        }
    }

    #[test]
    fn a_stricter_cap_says_whose_it_is_and_only_where_it_isnt_the_one_typed() {
        let said = |owner: &str, cap| week(owner, weekly(PlanReading::Unread, Some(cap)))["stricter"].as_str().map(str::to_owned);
        assert_eq!(said("ses_a", (80, "default", None, None)), None);
        assert_eq!(said("ses_a", (65, "own", Some("ses_a"), None)), None);
        assert_eq!(said("bot_mira", (65, "bot", Some("bot_mira"), Some("Mira"))), None);
        assert_eq!(said("ses_a", (70, "account", None, None)).unwrap(), "Claude Code · Max pauses every conversation at 70% of the week.");
        assert_eq!(said("ses_a", (65, "lead", Some("bot_mira"), Some("Mira"))).unwrap(), "Mira started this session on the same plan, so it pauses at Mira’s 65% of the week.");
        assert_eq!(said("ses_a", (65, "lead", Some("ses_lead"), None)).unwrap(), "The conversation that started this one is on the same plan, so this one pauses at its 65% of the week.");
        assert_eq!(said("bot_mira", (50, "own", Some("ses_mira"), None)).unwrap(), "This session’s own cap pauses it at 50% of the week.");
    }

    fn rows_for_account(can: &serde_json::Value, based: &serde_json::Value) -> Vec<serde_json::Value> {
        rows("cap-account-x:", &Thresholds::default(), None, can, based)
    }
}
