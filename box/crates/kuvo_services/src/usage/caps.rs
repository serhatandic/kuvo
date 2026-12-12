//! User-set limits. A cap is a percentage of an accepted plan reading, not a
//! forecast or an instruction to the coding agent.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Thresholds {
    pub session: Option<u8>,
    pub weekly: Option<u8>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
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
/// follows Settings for a conversation, where 0 turns it off.
pub fn rows(
    prefix: &str,
    thresholds: &Thresholds,
    follows: Option<&Thresholds>,
    can: &serde_json::Value,
    based: &serde_json::Value,
) -> Vec<serde_json::Value> {
    use serde_json::json;
    let account = prefix.starts_with("cap-account-");
    [("session", "5-hour limit", thresholds.session, follows.map(|t| t.session)), ("weekly", "Weekly limit", thresholds.weekly, follows.map(|t| t.weekly))]
        .into_iter().map(|(field, title, cap, follows)| {
            let (value, placeholder) = match follows {
                Some(default) => (
                    match cap { Some(0) => "Off".to_owned(), Some(p) => p.to_string(), None => String::new() },
                    match default.filter(|p| *p > 0) { Some(p) => format!("{p}% · Settings"), None => "Off · Settings".to_owned() },
                ),
                None => (
                    cap.filter(|p| *p > 0).map(|p| p.to_string()).unwrap_or_default(),
                    if account { "None" } else { "Off" }.to_owned(),
                ),
            };
            let mut row = json!({"id":format!("{prefix}{field}"),"window":field,"title":title,"kind":"text","unit":unit(),
                "value":value,"placeholder":placeholder,"can":can,"based":based});
            if prefix == "cap-default-" {
                row["line"] = json!("New turns wait once this much of the plan is used.");
            }
            row
        }).collect()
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
        assert_eq!((rows[0]["value"].as_str(), rows[1]["value"].as_str(), rows[1]["placeholder"].as_str()), (Some("Off"), Some(""), Some("80% · Settings")));
    }

    fn rows_for_account(can: &serde_json::Value, based: &serde_json::Value) -> Vec<serde_json::Value> {
        rows("cap-account-x:", &Thresholds::default(), None, can, based)
    }
}
