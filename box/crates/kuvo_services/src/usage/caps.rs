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
            .and_then(|id| get(id))
            .or_else(|| {
                conversations
                    .get(1)
                    .filter(|id| id.starts_with("bot_"))
                    .and_then(|id| get(id))
            })
            .or_else(|| at(&self.default, minutes));
        let account = self.accounts.get(account).and_then(|t| at(t, minutes));
        own.into_iter()
            .chain(account)
            .chain(conversations.iter().skip(1).filter_map(|id| get(id)))
            .filter(|p| *p > 0)
            .min()
    }
}

/// Drawing declarations shared by the settings page and a conversation's own cap editor.
/// A missing override inherits; zero explicitly disables the conversation default.
pub fn rows(
    prefix: &str,
    thresholds: &Thresholds,
    inherited: bool,
    can: &serde_json::Value,
    based: &serde_json::Value,
) -> Vec<serde_json::Value> {
    use serde_json::json;
    [("session", "5-hour window", thresholds.session), ("weekly", "Weekly window", thresholds.weekly)]
        .into_iter().map(|(field, title, cap)| {
            let mut choices = Vec::new();
            if inherited {
                choices.push(json!({"id":"inherit","title":"Use default"}));
            }
            choices.push(json!({"id":"0","title":if prefix.starts_with("cap-account-") {"No extra cap"} else {"Off"}}));
            choices.extend((1..=100).map(|p| json!({"id":p.to_string(),"title":format!("{p}%")})));
            json!({"id":format!("{prefix}{field}"),"title":title,"line":"Pause new turns when this share of the plan has been used.",
                "kind":"choice","value":cap.map(|p|p.to_string()).unwrap_or_else(||if inherited {"inherit".into()} else {"0".into()}),
                "choices":choices,"can":can,"based":based})
        }).collect()
}
