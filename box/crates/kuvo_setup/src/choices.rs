//! Choices that count on every computer of the setup. Each is an independent edit of one signed
//! value (`setupChoices`), so two made at once both stay. One that isn't in it was never chosen
//! for the setup: every computer keeps its own. A null one is Kuvo's default.
use serde_json::{Map, Value};

pub const MODEL: &str = "model";
pub const SUBAGENT_MODEL: &str = "subagentModel";
/// The rules for what agents ask (`permissions` in a computer's settings), whole.
pub const PERMISSIONS: &str = "permissions";
pub const BRANCH_PREFIX: &str = "branchPrefix";
pub const SEARCH_ENGINE: &str = "searchEngine";
pub const OFFERS_TO_SAVE: &str = "offersToSave";
/// The sites Kuvo never offers to save a sign-in for.
pub const NEVER_OFFERED: &str = "neverOffered";

const MOST_RULES: usize = 500;
const MOST_SITES: usize = 1000;
/// A list goes to every computer with each copy of the setup.
const MOST_BYTES: usize = 48 * 1024;

/// The accepted choices, and where the setup stood with them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupChoices {
    pub setup: String,
    pub primary: bool,
    pub sequence: u64,
    pub fields: Map<String, Value>,
}

impl SetupChoices {
    pub(crate) fn accepted(link: &crate::model::Link) -> Option<Self> {
        let setup = link.setup().ok()?;
        let kind = crate::SharedKind::SetupChoices;
        Some(Self {
            setup: setup.position.id.clone(),
            primary: setup.role == crate::model::Role::Primary,
            sequence: link.value(kind).and(link.shared.get(&kind)).map_or(0, |entry| entry.sequence),
            fields: link.value(kind).and_then(Value::as_object).cloned().unwrap_or_default(),
        })
    }
}

fn text(value: &Value, most: usize) -> bool {
    value.as_str().is_some_and(|text| text.chars().count() <= most && !text.chars().any(char::is_control))
}

fn small(value: &Value) -> bool {
    serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= MOST_BYTES)
}

/// `value` where it's one this choice can have.
pub fn checked(key: &str, value: &Value) -> Option<Value> {
    let fits = match key {
        MODEL | SUBAGENT_MODEL => value.is_null() || text(value, 300) && value != "",
        // (Empty is a choice of its own: branches start with nothing.)
        BRANCH_PREFIX => value.is_null() || text(value, 200),
        SEARCH_ENGINE => value.is_null() || text(value, 40) && value != "",
        OFFERS_TO_SAVE => value.is_null() || value.is_boolean(),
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
    use serde_json::json;

    #[test]
    fn a_choice_is_only_what_its_page_can_offer() {
        for (key, good, bad) in [
            (MODEL, json!("anthropic/claude"), json!("")),
            (SUBAGENT_MODEL, Value::Null, json!(3)),
            (BRANCH_PREFIX, json!(""), json!("a\nb")),
            (SEARCH_ENGINE, json!("kagi"), json!("")),
            (OFFERS_TO_SAVE, json!(false), json!("no")),
            (PERMISSIONS, json!([{ "action": "edit", "resource": "*", "effect": "ask" }]), json!(["edit"])),
            (NEVER_OFFERED, json!(["example.com"]), json!([""])),
        ] {
            assert_eq!(checked(key, &good), Some(good), "{key}");
            assert_eq!(checked(key, &bad), None, "{key}");
        }
        assert_eq!(checked("somethingElse", &json!(true)), None);
    }
}
