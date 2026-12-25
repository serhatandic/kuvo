//! Choices that count on every computer of the setup. Each is an independent edit of one signed
//! value (`setupChoices`), so two made at once both stay. One that isn't in it was never chosen
//! for the setup: every computer keeps its own. A null one is Kuvo's default.
//!
//! What's one computer's own (`keepAwake:<its key>`) is in it too, told by that computer and used by it
//! alone: so it can be read and changed while that computer is away, and counts once it's back.
use std::collections::BTreeMap;

use kuvo_protocol::settings_pages::updates::AgentUpdates;
use serde_json::{Map, Value, json};

pub const MODEL: &str = "model";
pub const SUBAGENT_MODEL: &str = "subagentModel";
/// The model that suggests what to write next. None: nothing is suggested.
pub const SUGGESTION_MODEL: &str = "suggestionModel";
/// How hard each of those two thinks, for the model it was picked for ("provider/id#level").
pub const SUBAGENT_THINKING: &str = "subagentThinking";
pub const SUGGESTION_THINKING: &str = "suggestionThinking";
/// The coding agent a new session starts on where no model is chosen.
pub const AGENT: &str = "agent";
pub const THINKING: &str = "thinking";
/// The rules for what agents ask (`permissions` in a computer's settings), whole.
pub const PERMISSIONS: &str = "permissions";
pub const BRANCH_PREFIX: &str = "branchPrefix";
pub const COMMIT_INSTRUCTIONS: &str = "commitInstructions";
pub const PULL_REQUEST_INSTRUCTIONS: &str = "pullRequestInstructions";
pub const SEARCH_ENGINE: &str = "searchEngine";
pub const OFFERS_TO_SAVE: &str = "offersToSave";
/// The sites Kuvo never offers to save a sign-in for.
pub const NEVER_OFFERED: &str = "neverOffered";
/// Whether Kuvo's betas are installed too. Null: each computer goes on with the kind it runs.
pub const BETAS: &str = "betas";
/// How the coding agents get new versions (`AgentUpdates`, by its id).
pub const AGENT_UPDATES: &str = "agentUpdates";
/// One computer's own: how it's kept awake (`keepsAwake`, and `awakeOnBattery` where it has one).
pub const KEEP_AWAKE: &str = "keepAwake";
/// The mode new sessions start in, on every computer; and, as one computer's own, there instead
/// (null: as everywhere).
pub const START: &str = "startMode";
/// One computer's own: whether the others may start work there.
pub const OTHER_COMPUTERS: &str = "otherComputers";

/// Where one bot or group chat is pinned (`pin:<its id>`): its place among them, or false once it
/// was unpinned.
const PIN: &str = "pin:";

/// The key of what's pinned.
pub fn of_pin(id: &str) -> String {
    format!("{PIN}{id}")
}

/// The bot or group chat whose pin `choice` is.
pub fn pinned(choice: &str) -> Option<&str> {
    choice.strip_prefix(PIN).filter(|id| kuvo_store::pins::can_be_pinned(id))
}

const MOST_RULES: usize = 500;
const MOST_SITES: usize = 1000;
/// A list goes to every computer with each copy of the setup.
const MOST_BYTES: usize = 48 * 1024;

/// The rules every computer can have of `kept`, one computer's own list, and those there's no room
/// for, which hold on that computer alone. The last that allow something stay behind first, then those
/// that ask: one that never allows something goes before any other. None: it's no list of rules.
pub fn shared_rules(kept: &Value) -> Option<(Value, Vec<Value>)> {
    if kept.is_null() {
        return Some((Value::Null, Vec::new()));
    }
    // (What's no rule at all stays where it is: no other computer's setup takes it.)
    let (rules, odd): (Vec<Value>, Vec<Value>) = kept.as_array()?.iter().cloned().partition(Value::is_object);
    if rules.is_empty() && !odd.is_empty() {
        return None;
    }
    let bytes = |rule: &Value| rule.to_string().len() + 1;
    let (mut count, mut size) = (rules.len(), 1 + rules.iter().map(bytes).sum::<usize>());
    let mut stays = vec![false; rules.len()];
    let strict = |rule: &Value| match rule["effect"].as_str() {
        Some("allow") => 0,
        Some("ask") | None => 1,
        Some(_) => 2,
    };
    for tier in 0..3 {
        for (rule, stays) in rules.iter().zip(&mut stays).rev().filter(|(rule, _)| strict(rule) == tier) {
            if count <= MOST_RULES && size <= MOST_BYTES {
                break;
            }
            *stays = true;
            count -= 1;
            size -= bytes(rule);
        }
    }
    let (alone, shared): (Vec<_>, Vec<_>) = rules.iter().cloned().zip(stays).partition(|(_, stays)| *stays);
    let only = |rules: Vec<(Value, bool)>| rules.into_iter().map(|(rule, _)| rule).collect::<Vec<_>>();
    Some((Value::Array(only(shared)), only(alone).into_iter().chain(odd).collect()))
}

/// Where `name` of the computer with `key` is.
pub fn of_computer(name: &str, key: &str) -> String {
    format!("{name}:{key}")
}

/// The computer whose own `choice` is, by its key.
pub fn whose(choice: &str) -> Option<&str> {
    let (name, key) = choice.split_once(':')?;
    ([KEEP_AWAKE, OTHER_COMPUTERS, START].contains(&name) && kuvo_wire::keys::decode_exact::<32>(key).is_some()).then_some(key)
}

/// A standalone computer reports these from its own files each time it joins.
pub(crate) fn only_own(fields: &Map<String, Value>, own: &str) -> bool {
    !fields.is_empty() && fields.iter().all(|(key, value)| {
        whose(key) == Some(own) && value["by"] == own && accepted(key, value).as_ref() == Some(value)
    })
}

/// Who made a choice (a computer, by its key), and when (Unix ms, by its clock).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Made {
    pub by: String,
    pub at: i64,
}

/// The accepted choices, and where the setup stood with them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupChoices {
    pub setup: String,
    /// This computer, by its key.
    pub own: String,
    /// The main computer, by its key.
    pub main: String,
    /// It rises each time another computer becomes the main one, and `sequence` can start again then.
    pub epoch: u64,
    pub sequence: u64,
    /// The member list's own: without a removed computer's choices the setup's are others, at the same `sequence`.
    pub members: u64,
    pub fields: Map<String, Value>,
    pub made: BTreeMap<String, Made>,
}

impl SetupChoices {
    pub(crate) fn accepted(link: &crate::model::Link) -> Option<Self> {
        let setup = link.setup().ok()?;
        let kind = crate::SharedKind::SetupChoices;
        let mut choices = Self {
            setup: setup.position.id.clone(),
            own: crate::model::Identity::read(link).ok()?.public,
            main: setup.position.primary.clone(),
            epoch: setup.position.epoch,
            sequence: link.value(kind).and(link.shared.get(&kind)).map_or(0, |entry| entry.sequence),
            members: link.shared.get(&crate::SharedKind::MembershipAndAccess).map_or(0, |entry| entry.sequence),
            ..Self::default()
        };
        for (key, choice) in link.value(kind).and_then(Value::as_object).into_iter().flatten() {
            let Some(value) = choice.get("value") else { continue };
            choices.fields.insert(key.clone(), value.clone());
            if let (Some(by), Some(at)) = (choice["by"].as_str(), choice["at"].as_i64()) {
                choices.made.insert(key.clone(), Made { by: by.to_owned(), at });
            }
        }
        Some(choices)
    }

    /// Whether this is the main computer.
    pub fn primary(&self) -> bool {
        self.own == self.main
    }
}

/// A new name for a change, by which its maker asks how it stands ([`crate::SetupHandle::edit_status`]).
pub fn operation() -> Result<String, crate::Error> {
    crate::random::<16>().map(|bytes| kuvo_wire::keys::encode(&bytes))
}

/// `value` as `by` chose it at `at`.
pub(crate) fn made(value: Value, by: &str, at: i64) -> Value {
    json!({ "value": value, "by": by, "at": at })
}

/// `choice` (its value, who made it and when) where it's one `key` can have.
pub(crate) fn accepted(key: &str, choice: &Value) -> Option<Value> {
    let value = checked(key, choice.get("value")?)?;
    kuvo_wire::keys::decode_exact::<32>(choice["by"].as_str()?)?;
    Some(made(value, choice["by"].as_str()?, choice["at"].as_i64()?))
}

fn text(value: &Value, most: usize) -> bool {
    value.as_str().is_some_and(|text| text.chars().count() <= most && !text.chars().any(char::is_control))
}

fn mode(value: &Value) -> bool {
    value.as_str().is_some_and(|mode| kuvo_protocol::approval::offered(mode).is_some())
}

fn small(value: &Value) -> bool {
    serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= MOST_BYTES)
}

fn written(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.is_empty() && text.chars().count() <= 20_000 && !text.contains('\0'))
}

/// `value` where it's one this choice can have.
pub fn checked(key: &str, value: &Value) -> Option<Value> {
    if whose(key).is_some() {
        let fits = match key.split(':').next() {
            Some(KEEP_AWAKE) => value["keepsAwake"].is_boolean() && (value["awakeOnBattery"].is_null() || value["awakeOnBattery"].is_boolean()),
            Some(START) => value.is_null() || mode(value),
            _ => value.is_boolean(),
        };
        return fits.then(|| value.clone());
    }
    if pinned(key).is_some() {
        return kuvo_store::pins::place_of(value).map(|_| value.clone());
    }
    let fits = match key {
        MODEL | SUBAGENT_MODEL | SUGGESTION_MODEL => value.is_null() || text(value, 300) && value != "",
        SUBAGENT_THINKING | SUGGESTION_THINKING => value.is_null() || text(value, 400) && value.as_str().is_some_and(|text| text.contains('#')),
        // (Empty is a choice of its own: branches start with nothing.)
        BRANCH_PREFIX => value.is_null() || text(value, 200),
        AGENT | THINKING => value.is_null() || text(value, 200) && value != "",
        COMMIT_INSTRUCTIONS | PULL_REQUEST_INSTRUCTIONS => value.is_null() || written(value),
        SEARCH_ENGINE => value.is_null() || text(value, 40) && value != "",
        OFFERS_TO_SAVE | BETAS => value.is_null() || value.is_boolean(),
        START => value.is_null() || mode(value),
        AGENT_UPDATES => value.is_null() || value.as_str().is_some_and(|id| AgentUpdates::parse(id).is_some()),
        PERMISSIONS => value.is_null() || value.as_array().is_some_and(|rules| {
            rules.len() <= MOST_RULES && rules.iter().all(Value::is_object) && small(value)
        }),
        NEVER_OFFERED => value.is_null() || value.as_array().is_some_and(|sites| {
            sites.len() <= MOST_SITES && sites.iter().all(|site| text(site, 260) && site != "") && small(value)
        }),
        _ => false,
    };
    fits.then(|| value.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    #[test]
    fn what_is_no_rule_stays_on_its_computer_and_the_others_go_to_every_one() {
        let rule = json!({"action": "shell", "resource": "rm *", "effect": "deny"});
        let odd = json!({"action": "shell", "effect": "deny"});
        assert_eq!(shared_rules(&json!([rule, "words", odd])), Some((json!([rule, odd]), vec![json!("words")])));
        assert_eq!(shared_rules(&json!({"shell": "ask"})), None);
    }

    #[test]
    fn only_local_settings_reported_by_their_owner_are_bootstrap_data() {
        let other = kuvo_wire::keys::encode(&[1; 32]);
        let setting = of_computer(OTHER_COMPUTERS, KEY);
        let mut fields = Map::from_iter([
            (setting.clone(), made(json!(true), KEY, 1)),
            (of_computer(KEEP_AWAKE, KEY), made(json!({"keepsAwake": false}), KEY, 1)),
        ]);
        assert!(only_own(&fields, KEY));
        assert!(!only_own(&fields, &other));
        fields.insert(setting.clone(), made(json!(true), &other, 2));
        assert!(!only_own(&fields, KEY));
        fields.insert(setting.clone(), made(Value::Null, KEY, 3));
        assert!(!only_own(&fields, KEY));
        fields.insert(setting, made(json!(false), KEY, 4));
        fields.insert(BRANCH_PREFIX.into(), made(json!("dev/"), KEY, 5));
        assert!(!only_own(&fields, KEY));
    }

    #[test]
    fn what_is_never_allowed_goes_to_every_computer_before_what_is() {
        let of = |n: usize, effect: &str| json!({ "action": "shell", "resource": format!("tool-{n} *"), "effect": effect });
        let some = json!([of(1, "allow"), of(2, "deny")]);
        assert_eq!(shared_rules(&some), Some((some, vec![])));
        assert_eq!(shared_rules(&Value::Null), Some((Value::Null, vec![])));
        assert_eq!(shared_rules(&json!(["edit"])), None);

        let mut many: Vec<_> = (0..MOST_RULES).map(|n| of(n, if n % 2 == 0 { "allow" } else { "ask" })).collect();
        many.extend([of(900, "deny"), of(901, "deny")]);
        let (shared, alone) = shared_rules(&json!(many)).unwrap();
        assert_eq!(alone, [of(496, "allow"), of(498, "allow")]);
        assert!(checked(PERMISSIONS, &shared).is_some());
        assert_eq!(shared.as_array().unwrap()[498..], [of(900, "deny"), of(901, "deny")]);
        // What another computer had taken from that comes to the same again beside those.
        let beside: Vec<_> = shared.as_array().unwrap().iter().cloned().chain(alone.clone()).collect();
        assert_eq!(shared_rules(&json!(beside)), Some((shared, alone)));

        let long = |n: usize, effect: &str| json!({ "action": "edit", "resource": format!("{n}{}", "a".repeat(600)), "effect": effect });
        let large: Vec<_> = (0..100).map(|n| long(n, if n < 90 { "deny" } else { "ask" })).collect();
        let (shared, alone) = shared_rules(&json!(large)).unwrap();
        assert!(checked(PERMISSIONS, &shared).is_some());
        assert!(alone.iter().filter(|rule| rule["effect"] == "ask").count() == 10, "all that ask, before one that never allows");
    }

    #[test]
    fn a_choice_is_only_what_its_page_can_offer() {
        for (key, good, bad) in [
            (MODEL, json!("anthropic/claude"), json!("")),
            (SUBAGENT_MODEL, Value::Null, json!(3)),
            (SUGGESTION_MODEL, json!("codex-cli/gpt"), json!("")),
            (BRANCH_PREFIX, json!(""), json!("a\nb")),
            (SEARCH_ENGINE, json!("kagi"), json!("")),
            (OFFERS_TO_SAVE, json!(false), json!("no")),
            (PERMISSIONS, json!([{ "action": "edit", "resource": "*", "effect": "ask" }]), json!(["edit"])),
            (NEVER_OFFERED, json!(["example.com"]), json!([""])),
            (AGENT, json!("codex-cli"), json!("")),
            (THINKING, json!("high"), json!(3)),
            (SUBAGENT_THINKING, json!("codex-cli/gpt#high"), json!("high")),
            (SUGGESTION_THINKING, Value::Null, json!(3)),
            (BETAS, json!(true), json!("betas")),
            (AGENT_UPDATES, json!("early"), json!("sometimes")),
            (COMMIT_INSTRUCTIONS, json!("Short.\nNo prefixes."), json!("")),
            (&of_computer(KEEP_AWAKE, KEY), json!({ "keepsAwake": true, "awakeOnBattery": null }), json!(true)),
            (&of_computer(OTHER_COMPUTERS, KEY), json!(false), Value::Null),
            (START, json!("acceptEdits"), json!("auto")),
            (&of_computer(START, KEY), Value::Null, json!(true)),
            (&of_pin("bot_mira"), json!(1048576), Value::Null),
            (&of_pin("group_chat_a1"), json!(false), json!(true)),
        ] {
            assert_eq!(checked(key, &good), Some(good), "{key}");
            assert_eq!(checked(key, &bad), None, "{key}");
        }
        for unknown in ["somethingElse", "otherComputers", "otherComputers:mini", &of_computer("model", KEY), &of_pin("folder_a"), &of_pin("bot_../a")] {
            assert_eq!(checked(unknown, &json!(true)), None, "{unknown}");
        }
        assert_eq!(accepted(MODEL, &made(json!("a/b"), KEY, 7)), Some(made(json!("a/b"), KEY, 7)));
        assert_eq!(accepted(MODEL, &json!({ "value": "a/b", "by": "somebody", "at": 7 })), None);
        assert_eq!(accepted(MODEL, &json!("a/b")), None);
    }
}
