//! Shared caps on a plan. Validate the same limits for local saves and edits from other computers.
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

pub fn checked(value: &serde_json::Value) -> Option<serde_json::Value> {
    let caps: Caps = serde_json::from_value(value.clone()).ok()?;
    caps.valid().then(|| serde_json::json!(caps))
}
