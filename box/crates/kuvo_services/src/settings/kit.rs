//! Shared settings revisions, form safety and validation.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::config::sorted_json;

fn hash(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(sorted_json(value)))[..16].to_owned()
}

fn fields_of(value: &Value, names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .filter_map(|name| value.get(*name).map(|v| (name.to_string(), v.clone())))
        .collect()
}

fn governed_can(fields: &mut Map<String, Value>) {
    if let Some(can) = fields.get_mut("can") {
        *can = json!(*can == true);
    }
}

fn safe_field(field: &mut Value) {
    let Some(field) = field.as_object_mut() else {
        return;
    };
    let kind = field
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let value = field.shift_remove("value");
    let shows = field.shift_remove("shows");
    match kind.as_str() {
        "secret" => {
            if let Some(shows) = shows
                && shows["route"].as_str().is_some_and(|route| {
                    route
                        .strip_prefix("kuvo/vault/items/v_")
                        .and_then(|s| s.strip_suffix("/values"))
                        .is_some_and(|id| {
                            id.len() == 10
                                && id
                                    .bytes()
                                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                        })
                })
            {
                field.insert("shows".into(), shows);
            }
        }
        "pairs" if field.get("secret") == Some(&Value::Bool(true)) => {
            let pairs = value
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|pair| json!({"key":pair["key"].as_str().unwrap_or_default(), "value":""}))
                .collect::<Vec<_>>();
            field.insert("value".into(), json!(pairs));
        }
        "file" => {
            if let Some(name) = value
                .as_ref()
                .and_then(|v| v["name"].as_str())
                .filter(|s| !s.is_empty())
            {
                field.insert("value".into(), json!({"name":name}));
            }
        }
        _ => {
            if let Some(value) = value {
                field.insert("value".into(), value);
            }
        }
    }
}

fn governed_fields(fields: &[Value], changed: Option<u64>) -> Value {
    let fields = json!(
        fields
            .iter()
            .map(|field| {
                let mut fields = fields_of(field, &["id", "kind", "value", "can"]);
                governed_can(&mut fields);
                fields
            })
            .collect::<Vec<_>>()
    );
    match changed {
        Some(stamp) => json!({"fields":fields,"changed":stamp}),
        None => fields,
    }
}

/// Recheck a stamped form against the item read to prepare its write.
pub(super) fn form_still_current(form: &Value, changed: u64) -> bool {
    form["fields"].as_array().is_some_and(|fields| {
        form["revision"] == hash(&governed_fields(fields, Some(changed)))
    })
}

fn action(action: &mut Value) -> Value {
    let mut governs = fields_of(action, &["id", "can", "opens", "confirm"]);
    governed_can(&mut governs);
    // (Each of Add…'s kinds is a sheet of its own, with its own revision: never the list's, which
    // moves with every item in it, #5844.)
    for each in action.get_mut("menu").and_then(Value::as_array_mut).into_iter().flatten() {
        self::action(each);
    }
    // Only the revision leaves here. A Vault edit includes the item's change
    // stamp because its stored values never enter the form.
    let changed = action.as_object_mut().and_then(|a| a.shift_remove("itemChanged")).and_then(|v| v.as_u64());
    if let Some(fields) = action
        .get_mut("form")
        .and_then(|f| f.get_mut("fields"))
        .and_then(Value::as_array_mut)
    {
        for field in fields.iter_mut() {
            safe_field(field);
        }
        let fields = governed_fields(fields, changed);
        action["form"]["revision"] = json!(hash(&fields));
        governs.insert("form".into(), fields);
    }
    Value::Object(governs)
}

/// A row's revision depends only on what governs its changes, not its display words.
pub fn row(mut row: Value) -> Value {
    let mut governs = fields_of(
        &row,
        &[
            "confirmBelow",
            "min",
            "max",
            "kind",
            "value",
            "can",
            "set",
            "section",
            "address",
            "integration",
            "name",
            "based",
        ],
    );
    governed_can(&mut governs);
    if row["kind"] == "secret" {
        if let Some(set) = row["set"].as_bool() { row["words"] = json!(if set {"Set"} else {"Not set"}); }
        governs.shift_remove("value");
        row.as_object_mut().unwrap().shift_remove("value");
    }
    if let Some(choices) = row["choices"].as_array() {
        governs.insert(
            "choices".into(),
            json!(choices.iter().map(|v| &v["id"]).collect::<Vec<_>>()),
        );
    }
    if let Some(items) = row.get_mut("items").and_then(Value::as_array_mut) {
        for item in items.iter_mut() {
            *item = self::row(std::mem::take(item));
        }
        governs.insert(
            "items".into(),
            json!(items.iter().map(|v| &v["revision"]).collect::<Vec<_>>()),
        );
    }
    for key in ["actions", "start", "add"] {
        if let Some(at) = row.get_mut(key) {
            governs.insert(
                key.into(),
                if key == "actions" {
                    json!(
                        at.as_array_mut()
                            .into_iter()
                            .flatten()
                            .map(action)
                            .collect::<Vec<_>>()
                    )
                } else {
                    action(at)
                },
            );
        }
    }
    // (An empty list's first steps open the same sheets as Add…: theirs have their own revisions,
    // and don't govern the list's.)
    for each in row.get_mut("emptyActions").and_then(Value::as_array_mut).into_iter().flatten() {
        action(each);
    }
    if let Some(flow) = row.get_mut("flow") {
        governs.insert(
            "flow".into(),
            Value::Object(fields_of(flow, &["id", "state"])),
        );
        if let Some(actions) = flow.get_mut("actions").and_then(Value::as_array_mut) {
            for each in actions {
                action(each);
            }
        }
    }
    row["revision"] = json!(hash(&Value::Object(governs)));
    if row["kind"] == "secret" {
        row["secretWords"] = json!({"replace":"Replace","remove":"Remove","cancel":"Cancel"});
    }
    if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
        for window in windows {
            if let Some(used) = window["used"].as_f64() {
                window["words"] = json!(format!("{}% used", (used * 100.).round().max(0.) as u64));
                window["level"] = json!("calm");
            }
            if let Some(at) = window["resets"].as_f64() {
                let minutes = ((at - kuvo_store::now_ms() as f64) / 60_000.).max(0.).ceil() as u64;
                let time = if minutes < 60 { format!("{} min",minutes.max(1)) }
                    else if minutes < 1440 { if minutes % 60 == 0 { format!("{} h",minutes/60) } else { format!("{} h {} min",minutes/60, minutes%60) } }
                    else if minutes < 2880 {"1 day".into()} else {format!("{} days", minutes/1440)};
                window["resetWords"] = json!(format!("Resets in {time}"));
            }
        }
    }
    row
}

/// The whole-tab protocol carries the exact revision to send with each action.
/// The older section protocol keeps its original shape.
pub fn action_revisions(page: &mut Value) {
    fn action(value: &mut Value, revision: &Value) {
        if !value.is_object() { return; }
        value["was"] = value.get("form").and_then(|form| form.get("revision")).cloned().unwrap_or_else(|| revision.clone());
        if let Some(menu) = value.get_mut("menu").and_then(Value::as_array_mut) {
            for item in menu { action(item, revision); }
        }
    }
    fn row(value: &mut Value) {
        let revision = value["revision"].clone();
        for key in ["actions", "emptyActions"] {
            if let Some(actions) = value.get_mut(key).and_then(Value::as_array_mut) {
                for each in actions { action(each, &revision); }
            }
        }
        for key in ["start", "add"] {
            if let Some(each) = value.get_mut(key) { action(each, &revision); }
        }
        if let Some(actions) = value.get_mut("flow").and_then(|flow| flow.get_mut("actions")).and_then(Value::as_array_mut) {
            for each in actions { action(each, &revision); }
        }
        if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
            for item in items { row(item); }
        }
    }
    if let Some(groups) = page.get_mut("groups").and_then(Value::as_array_mut) {
        for group in groups {
            if let Some(rows) = group.get_mut("rows").and_then(Value::as_array_mut) {
                for each in rows { row(each); }
            }
        }
    }
}

pub fn page(id: &str, title: &str, groups: Vec<Value>) -> Value {
    json!({"id":id,"title":title,"groups":groups})
}

/// A page described without its rows' revisions (`kuvo_protocol::settings_pages`), with them.
pub fn stamped(mut page: Value) -> Value {
    for each in kuvo_protocol::settings_pages::rows_mut(&mut page) {
        *each = row(std::mem::take(each));
    }
    page
}

pub fn unread(id: &str, title: &str, words: impl Into<String>) -> Value {
    json!({"id":id,"title":title,"groups":[],"notes":[{"words":words.into(),"tone":"warning"}]})
}

pub fn group(id: &str, rows: Vec<Value>) -> Value {
    json!({"id":id,"rows":rows.into_iter().map(row).collect::<Vec<_>>()})
}

pub(crate) fn find_row<'a>(page: &'a Value, id: &str) -> Option<&'a Value> {
    page["groups"]
        .as_array()?
        .iter()
        .flat_map(|g| g["rows"].as_array().into_iter().flatten())
        .flat_map(|r| std::iter::once(r).chain(r["items"].as_array().into_iter().flatten()))
        .find(|r| r["id"] == id)
}

/// A row's action by its id: its own, its list's Add… and the kinds in Add…'s menu, a flow's, and
/// an empty list's first steps and their menus.
pub(crate) fn find_action<'a>(row: &'a Value, id: &str) -> Option<&'a Value> {
    let menu = |action: &'a Value| std::iter::once(action).chain(action["menu"].as_array().into_iter().flatten());
    row["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(row.get("add").into_iter().flat_map(menu))
        .chain(row["flow"]["actions"].as_array().into_iter().flatten())
        .chain(row["emptyActions"].as_array().into_iter().flatten().flat_map(menu))
        .find(|a| a["id"] == id)
}

/// Why an action in a menu can't be done because the action whose menu it's in can't (Add… turned
/// off turns off each of its kinds).
pub(crate) fn why_not_its_menu<'a>(row: &'a Value, id: &str) -> Option<&'a str> {
    row.get("add")
        .into_iter()
        .chain(row["emptyActions"].as_array().into_iter().flatten())
        .filter(|parent| parent["menu"].as_array().is_some_and(|menu| menu.iter().any(|a| a["id"] == id)))
        .find_map(why_not)
}

/// Whether `action` is one of the kinds in a list's Add… menu (or an empty list's first steps and
/// their menus), with a form. Those are the sheets an app opened, before #5844, at the whole list's
/// revision, which anything else in the list moves; what one adds goes on top of the list as it is
/// when it's sent, and each list refuses a name that's taken, so it overwrites nothing, and it isn't
/// held to a revision. (Add… with a form of its own, like New Agent…, is: its form's revision
/// moves only with its own fields, such as the permission defaults it's filled in with.)
pub(crate) fn adds_from_a_menu(row: &Value, action: &Value) -> bool {
    let kinds = row.get("add").into_iter().flat_map(|add| add["menu"].as_array().into_iter().flatten())
        .chain(row["emptyActions"].as_array().into_iter().flatten().flat_map(|step| std::iter::once(step).chain(step["menu"].as_array().into_iter().flatten())));
    action["form"].is_object() && kinds.into_iter().any(|kind| std::ptr::eq(kind, action))
}

/// Whether `was`, the revision a change was read at, is still the row's (or its action's form's),
/// or doesn't need to be: one of Add…'s kinds isn't held to one.
pub(crate) fn still_as_read(row: &Value, action_id: Option<&str>, was: &Value) -> bool {
    let action = action_id.and_then(|id| find_action(row, id));
    action.is_some_and(|action| adds_from_a_menu(row, action)) || revision(row, action) == was
}

pub fn revision<'a>(row: &'a Value, action: Option<&'a Value>) -> &'a Value {
    action
        .and_then(|a| a["form"].get("revision"))
        .unwrap_or(&row["revision"])
}

pub fn why_not(value: &Value) -> Option<&str> {
    value["can"]["why"].as_str()
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    Number,
    Folder,
    Text,
    Switch,
    Choice,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Choice {
    id: String,
}

#[derive(Deserialize)]
pub struct Rule {
    kind: Kind,
    min: Option<f64>,
    max: Option<f64>,
    #[serde(default)]
    choices: Vec<Choice>,
}

impl Rule {
    pub fn fits(&self, value: &Value) -> Result<(), &'static str> {
        let (fits, words) = match self.kind {
            Kind::Number => (
                value.as_f64().is_some_and(|n| {
                    self.min.is_none_or(|min| n >= min) && self.max.is_none_or(|max| n <= max)
                }),
                "Send a number within its limits.",
            ),
            Kind::Folder | Kind::Text => (value.is_string(), "Send text."),
            Kind::Switch => (value.is_boolean(), "Send true or false."),
            Kind::Choice => (
                self.choices.iter().any(|c| value == &c.id),
                "Pick one of its choices.",
            ),
            Kind::Other => (false, "Send true or false."),
        };
        if fits { Ok(()) } else { Err(words) }
    }
}
