//! Revisioned preferences. Each field is compared to the caller's accepted baseline; an
//! intervening change to that field becomes a choice, while independent fields still commit.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    Error, SharedKind,
    actor::Response,
    model::{Identity, Link, fingerprint, safe_token},
    preferences,
    storage::Files,
};

const OUTBOX: &str = "run/owned-data/edit-outbox";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Target {
    pub kind: SharedKind,
}

impl Target {
    pub fn validate(self) -> Result<(), Error> {
        if !matches!(
            self.kind,
            SharedKind::SetupUsageDisplay
                | SharedKind::SetupUsageNotices
                | SharedKind::SetupChoices
                | SharedKind::SetupNames
                | SharedKind::SetupTimeZone
                | SharedKind::SetupPersonalities
                | SharedKind::QueueLabels
                | SharedKind::SetupPrimaryBotReports
        ) {
            return Err(Error::Invalid("setup preference"));
        }
        Ok(())
    }

    /// Kinds only a computer itself writes (what it found on its own disk), never a person
    /// through an app or a paired device.
    pub fn computer_only(self) -> bool {
        self.kind == SharedKind::SetupPrimaryBotReports
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Edit {
    #[serde(rename = "ref")]
    pub reference: Target,
    pub operation: String,
    pub base_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolve: Option<Resolution>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Resolution {
    id: String,
    #[serde(rename = "use")]
    use_choice: ChoiceSide,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ChoiceSide {
    Accepted,
    Proposed,
}

impl Edit {
    pub fn read(given: Value) -> Result<Self, Error> {
        let edit: Self = serde_json::from_value(given).map_err(|_| Error::Invalid("setup edit"))?;
        edit.validate()?;
        Ok(edit)
    }

    fn validate(&self) -> Result<(), Error> {
        self.reference.validate()?;
        if !safe_token(&self.operation, 1, 80)
            || !safe_token(&self.base_revision, 43, 43)
            || self.fields.as_ref().is_some_and(|fields| fields.len() > 64)
            || self
                .resolve
                .as_ref()
                .is_some_and(|resolve| !safe_token(&resolve.id, 43, 43))
            || self.resolve.is_some() == self.fields.is_some()
        {
            return Err(Error::Invalid("setup edit"));
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum Submitter {
    Computer,
    Paired { key: String, pairing: String },
}

impl Submitter {
    pub fn current(&self, link: &Link) -> bool {
        match self {
            Self::Computer => true,
            Self::Paired { key, pairing } if !link.devices_disabled => {
                kuvo_wire::keys::decode_exact::<32>(key)
                    .and_then(|key| {
                        let own = Identity::read(link).ok()?;
                        link.grants(&link.member_list().ok()?, &own.public)
                            .remove(&key)
                    })
                    .is_some_and(|grant| grant.id == *pairing)
            }
            Self::Paired { .. } => false,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Envelope {
    pub setup: String,
    nonce: String,
    pub edit: Edit,
    submitter: Submitter,
    #[serde(default, skip_serializing_if = "is_false")]
    pub replay_only: bool,
    /// For one made earlier: which change of the setup's value it's for. One that was changed since and
    /// put back looks the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<u64>,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Envelope {
    pub fn can_edit(&self, link: &Link) -> bool {
        !self.replay_only && self.submitter.current(link)
    }

    pub fn read(value: &Value, sender: &str) -> Result<Self, Error> {
        if value
            .get("formatVersion")
            .is_some_and(|v| !matches!(v.as_f64(), Some(0.0 | 1.0)))
        {
            return Err(Error::Version("queued setup edit"));
        }
        let envelope: Self = serde_json::from_value(value.clone())
            .map_err(|_| Error::Invalid("queued setup edit"))?;
        let edit = &envelope.edit;
        edit.validate()?;
        if !safe_token(&envelope.nonce, 1, 80)
            || (edit.operation != fingerprint(&json!([envelope.setup, envelope.nonce]))
                && edit.operation != fingerprint(&json!([envelope.setup, sender, envelope.nonce])))
        {
            return Err(Error::Invalid("queued edit operation"));
        }
        Ok(envelope)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Outgoing {
    #[serde(default)]
    format_version: u8,
    pub setup: String,
    pub owner: String,
    digest: String,
    #[serde(rename = "ref")]
    pub reference: Target,
    pub receipt: Value,
    pub submitter: Submitter,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_edit: Option<Envelope>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub recovery: Map<String, Value>,
    /// When it was made (Unix ms), to go in the order they were. 0: by an earlier Kuvo.
    #[serde(default)]
    pub at: i64,
}

/// What a main computer says of a setting, or a value of one, its Kuvo doesn't know.
pub(crate) const NOT_EDITABLE: &str = "That is not an editable setup preference or value.";

/// Takes back an edit still waiting here for the main computer: it isn't sent again. Its row as
/// it is where it was settled already.
pub(crate) fn withdraw(files: &Files, operation: &str) -> Result<Option<Outgoing>, Error> {
    let settled = read_outgoing(files, operation)?.filter(|row| row.queued_edit.is_none());
    if settled.is_none() {
        files.remove(&address(operation)?)?;
    }
    Ok(settled)
}

/// What an edit its maker calls `nonce` is filed as here, in `setup`.
pub(crate) fn filed_as(setup: &str, nonce: &str) -> String {
    fingerprint(&json!([setup, nonce]))
}

fn address(operation: &str) -> Result<String, Error> {
    if !safe_token(operation, 43, 43) {
        return Err(Error::Invalid("edit operation"));
    }
    Ok(format!("{OUTBOX}/{operation}.json"))
}

pub(crate) fn read_outgoing(files: &Files, operation: &str) -> Result<Option<Outgoing>, Error> {
    let Some(row) = files.read::<Value>(&address(operation)?)? else {
        return Ok(None);
    };
    if row
        .get("formatVersion")
        .is_some_and(|value| !matches!(value.as_f64(), Some(0.0 | 1.0)))
    {
        return Err(Error::Version("edit outbox"));
    }
    let Some(reference) = row
        .get("ref")
        .and_then(|value| serde_json::from_value::<Target>(value.clone()).ok())
    else {
        return Ok(None);
    };
    if reference.validate().is_err() {
        return Ok(None);
    }
    let outgoing = serde_json::from_value(row).map_err(|_| Error::Invalid("edit outbox"))?;
    Ok(Some(outgoing))
}

pub(crate) fn rows(files: &Files) -> Result<Vec<Outgoing>, Error> {
    let mut rows = Vec::new();
    for name in files.names(OUTBOX)? {
        if let Some(operation) = name
            .strip_suffix(".json")
            .filter(|id| safe_token(id, 43, 43))
            && let Some(row) = read_outgoing(files, operation)?
        {
            rows.push(row);
        }
    }
    Ok(rows)
}

/// Those the main computer has yet to answer, in the order they were made.
pub(crate) fn waiting(files: &Files) -> Result<Vec<Outgoing>, Error> {
    let mut waiting = rows(files)?;
    waiting.retain(|row| row.queued_edit.is_some());
    waiting.sort_by_cached_key(Outgoing::turn);
    Ok(waiting)
}

/// Only startup reports in an otherwise empty setup. The caller has checked
/// the accepted values in the link. Unreadable files still count as work.
pub(crate) fn bootstrap_edit(files: &Files, name: &str) -> bool {
    let Some(operation) = name.strip_suffix(".json").filter(|id| safe_token(id, 43, 43)) else {
        return false;
    };
    let Ok(Some(row)) = read_outgoing(files, operation) else {
        return false;
    };
    if row.reference.kind == SharedKind::SetupChoices {
        // A completed receipt can outlast the standalone identity. If it
        // hasn't settled, check the actual fields against the original owner.
        return row.recovery.is_empty() && match &row.queued_edit {
            Some(queued) => queued.edit.fields.as_ref()
                .is_some_and(|fields| crate::choices::only_own(fields, &row.owner)),
            None => row.receipt["status"] == "committed",
        };
    }
    row.reference.kind == SharedKind::SetupPrimaryBotReports
        && row.queued_edit.as_ref().is_none_or(|queued| {
            queued.edit.fields.as_ref().is_some_and(|fields| {
                crate::actor::primary_bot::traceless(&Value::Object(fields.clone()))
            })
        })
}

impl Outgoing {
    /// Its place among those that wait.
    pub(crate) fn turn(&self) -> (i64, String) {
        (self.at, self.receipt["operation"].as_str().unwrap_or_default().to_owned())
    }

    pub fn stage(files: &Files, link: &Link, own: &str, edit: Edit, submitter: Submitter) -> Result<Self, Error> {
        Self::stage_for(files, link, own, edit, submitter, None)
    }

    /// `seen`: as the envelope says it.
    pub fn stage_for(
        files: &Files,
        link: &Link,
        own: &str,
        mut edit: Edit,
        submitter: Submitter,
        seen: Option<u64>,
    ) -> Result<Self, Error> {
        edit.validate()?;
        let setup = &link.setup()?.position;
        let nonce = edit.operation.clone();
        let preferred = filed_as(&setup.id, &nonce);
        // COMPAT(2027-03-11): Read pending edits under their old operation fingerprint. Goes when supported upgrades, restores and rollbacks no longer need the old records.
        let legacy = fingerprint(&json!([setup.id, own, nonce]));
        let previous = read_outgoing(files, &preferred)?.or(read_outgoing(files, &legacy)?);
        let operation = previous
            .as_ref()
            .and_then(|row| row.receipt["operation"].as_str())
            .unwrap_or(&preferred)
            .to_owned();
        edit.operation = operation.clone();
        let reference = edit.reference;
        let digest = fingerprint(&json!({ "setup": setup.id, "nonce": nonce, "edit": edit }));
        if let Some(previous) = previous {
            return if previous.digest == digest && previous.submitter == submitter {
                Ok(previous)
            } else {
                Err(Error::Conflict)
            };
        }
        // (After the others that wait, also where the clock was set back.)
        let last = waiting(files)?.last().map_or(0, |row| row.at);
        let outgoing = Self {
            format_version: 1,
            setup: setup.id.clone(),
            owner: setup.primary.clone(),
            digest,
            reference,
            receipt: json!({"operation": operation, "status": "pending", "message": "Saved here. Waiting for the current owner to accept it."}),
            queued_edit: Some(Envelope {
                setup: setup.id.clone(),
                nonce,
                edit,
                submitter: submitter.clone(),
                replay_only: false,
                seen,
            }),
            submitter,
            recovery: Map::new(),
            at: kuvo_store::now_ms().max(last + 1),
        };
        outgoing.keep(files)?;
        Ok(outgoing)
    }

    pub fn keep(&self, files: &Files) -> Result<(), Error> {
        let operation = self
            .receipt
            .get("operation")
            .and_then(Value::as_str)
            .ok_or(Error::Invalid("edit outbox address"))?;
        files.write(&address(operation)?, self)
    }

    pub fn finish(&mut self, files: &Files, receipt: Value) -> Result<(), Error> {
        if let Some(envelope) = self.queued_edit.take() {
            if matches!(
                receipt.get("status").and_then(Value::as_str),
                Some("interrupted" | "refresh" | "capacity" | "deleted")
            ) {
                self.recovery = envelope
                    .edit
                    .fields
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(_, value)| value.is_string())
                    .collect();
            }
            self.receipt = receipt;
            self.keep(files)?;
        }
        Ok(())
    }

    pub fn answer(&self) -> Response {
        let status = match self.receipt["status"].as_str() {
            Some("pending") => 202,
            Some("interrupted" | "refresh" | "deleted") => 409,
            Some("capacity") => 413,
            _ => 200,
        };
        Response {
            status,
            value: self.receipt.clone(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct History {
    #[serde(default)]
    versions: Vec<Version>,
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    receipts: Vec<Value>,
    #[serde(default)]
    additions: Map<String, Value>,
}

#[derive(Serialize, Deserialize)]
struct Version {
    revision: String,
    fields: Map<String, Value>,
    deleted: bool,
}

#[derive(Serialize, Deserialize)]
struct Choice {
    id: String,
    field: String,
    base: Value,
    accepted: Value,
    proposed: Value,
}

fn field<'a>(values: &'a Map<String, Value>, key: &str) -> &'a Value {
    values.get(key).unwrap_or(&Value::Null)
}

impl History {
    fn observe(&mut self, address: &str, fields: Map<String, Value>) {
        let head = self.versions.last();
        let revision =
            if let Some(head) = head.filter(|head| !head.deleted && head.fields == fields) {
                head.revision.clone()
            } else {
                let revision = fingerprint(&json!([
                    address,
                    head.map(|head| &head.revision),
                    false,
                    fields
                ]));
                self.versions.push(Version {
                    revision: revision.clone(),
                    fields: fields.clone(),
                    deleted: false,
                });
                let mut byte_count = 0;
                let present = self
                    .versions
                    .iter()
                    .rev()
                    .take(8)
                    .take_while(|version| {
                        byte_count += serde_json::to_vec(version)
                            .expect("revision serializes")
                            .len();
                        byte_count <= 64 * 1024
                    })
                    .count()
                    .max(1);
                self.versions.drain(..self.versions.len() - present);
                revision
            };

        self.choices.retain_mut(|choice| {
            let accepted = field(&fields, &choice.field);
            if &choice.accepted == accepted {
                return true;
            }
            if &choice.proposed == accepted {
                return false;
            }
            choice.id = fingerprint(&json!([choice.id, revision]));
            choice.base = std::mem::replace(&mut choice.accepted, accepted.clone());
            true
        });
    }

    fn head(&self) -> &Version {
        self.versions.last().expect("the setup value was observed")
    }
}

fn checked_usage(key: &str, value: &Value) -> Option<Value> {
    if matches!(key, crate::auto_archive::DAYS | crate::auto_archive::MERGED) {
        return crate::auto_archive::checked(key, value);
    }
    if key == crate::activity_card::UNIT {
        return crate::activity_card::checked(value);
    }
    if key == crate::bot_suggestions::UNIT {
        return crate::bot_suggestions::checked(value);
    }
    if key == "pauseCaps" {
        return crate::pause_caps::checked(value);
    }
    if key == crate::ring_pins::UNIT {
        return crate::ring_pins::checked(value);
    }
    const LISTS: [&str; 6] = [
        "placed",
        "providerOrder",
        "pinned",
        "expanded",
        "expandOnEnable",
        "seeded",
    ];
    let is_id = |id: &str| {
        !id.is_empty() && id.encode_utf16().count() <= 200 && !id.chars().any(|c| c < ' ')
    };
    let ids = |value: &Value| -> Option<Value> {
        let list = value.as_array()?;
        if list.len() > 200 {
            return None;
        }
        let mut seen = std::collections::HashSet::new();
        Some(json!(
            list.iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .filter(|item| is_id(item) && seen.insert(*item))
                .collect::<Vec<_>>()
        ))
    };
    if key == "codexFallback" {
        return (value.is_null() || value.as_str().is_some_and(is_id)).then(|| value.clone());
    }
    let mut fields = value.as_object()?.clone();
    let empty = json!([]);
    match key {
        "totalSpend" => {
            value.get("show")?.as_bool()?;
            for key in ["period", "metric"] {
                if !fields.get(key).and_then(Value::as_str).is_some_and(|v| {
                    !v.is_empty() && v.encode_utf16().count() <= 40 && !v.chars().any(|c| c < ' ')
                }) {
                    fields.shift_remove(key);
                }
            }
        }
        "notifications" => {
            for key in ["underTenPercent", "healthyToClose", "closeToRunningOut"] {
                value.get(key)?.as_bool()?;
            }
        }
        "providers" => {
            fields.insert("enabled".into(), ids(value.get("enabled")?)?);
            fields.insert("known".into(), ids(value.get("known").unwrap_or(&empty))?);
        }
        "layout" => {
            let order = value["metricOrder"].as_object()?;
            if order.len() > 200 {
                return None;
            }
            let order: Map<_, _> = order
                .iter()
                .map(|(provider, list)| is_id(provider).then_some((provider.clone(), ids(list)?)))
                .collect::<Option<_>>()?;
            fields.insert("metricOrder".into(), json!(order));
            for key in LISTS {
                fields.insert(key.into(), ids(value.get(key).unwrap_or(&empty))?);
            }
        }
        _ => return None,
    }
    Some(Value::Object(fields))
}

fn normalize(
    kind: SharedKind,
    fields: &Map<String, Value>,
    key: &str,
    value: &Value,
) -> Option<Value> {
    use SharedKind::*;
    match kind {
        SetupTimeZone if key == "zone" => preferences::Zone::choose(value.as_str()?, None)
            .ok()
            .map(|choice| json!(choice.zone)),
        SetupUsageDisplay => checked_usage(key, value),
        SetupPrimaryBotReports if fields.contains_key(key) => {
            crate::actor::primary_bot::checked_report(value)
        }
        SetupUsageNotices if crate::usage_notices::is_field(key) => {
            crate::usage_notices::Delivery::read(value).map(|_| value.clone())
        }
        SetupChoices => crate::choices::accepted(key, value),
        SetupNames if fields.contains_key(key) => {
            let name = preferences::short_name(value.as_str()?, 100);
            (!name.is_empty()).then(|| json!(name))
        }
        SetupPersonalities if fields.contains_key(key) => {
            let (_, name) = key.rsplit_once(':')?;
            let value = value.as_str()?.trim();
            let value = match name {
                "name" => preferences::short_name(value, 80),
                "description" => preferences::truncate(value, 2000),
                "symbol" => preferences::truncate(value, 80),
                _ => return None,
            };
            (!value.is_empty()).then(|| json!(value))
        }
        QueueLabels if fields.contains_key(key) => {
            let (_, name) = key.rsplit_once(':')?;
            let value = value.as_str()?;
            if name == "color" {
                [
                    "coral", "orange", "amber", "lime", "mint", "sky", "indigo", "violet", "pink",
                    "graphite",
                ]
                .contains(&value)
                .then(|| json!(value))
            } else {
                let value = preferences::short_name(value, 50);
                (!value.is_empty()).then(|| json!(value))
            }
        }
        _ => None,
    }
}

pub(crate) fn project(files: &Files, link: &Link, kind: SharedKind) -> Result<Map<String, Value>, Error> {
    use SharedKind::*;
    let value = link.value(kind).unwrap_or(&Value::Null);
    let mut fields = Map::new();
    match kind {
        SetupTimeZone => {
            fields.insert(
                "zone".into(),
                json!(preferences::zone(files, link)?.map(|zone| zone.zone)),
            );
        }
        SetupUsageNotices => {
            fields = value.as_object().cloned().unwrap_or_default();
        }
        SetupChoices => {
            fields = value.as_object().cloned().unwrap_or_default();
            // (A computer's own go with it.)
            let members = link.member_list()?.boxes;
            fields.retain(|key, _| crate::choices::whose(key).is_none_or(|computer| members.iter().any(|peer| peer.key == computer)));
        }
        SetupPrimaryBotReports => {
            for peer in link.member_list()?.boxes {
                fields.insert(
                    peer.key.clone(),
                    value.get(&peer.key).cloned().unwrap_or(Value::Null),
                );
            }
        }
        SetupNames => {
            for peer in link.member_list()?.boxes {
                fields.insert(
                    peer.key.clone(),
                    value.get(&peer.key).cloned().unwrap_or_default(),
                );
            }
        }
        SetupUsageDisplay => {
            if let Some(units) = value.get("units").and_then(Value::as_object) {
                for (key, entry) in units {
                    if let Some(value) = entry
                        .get("value")
                        .and_then(|value| checked_usage(key, value))
                    {
                        fields.insert(key.clone(), value);
                    }
                }
            }
        }
        SetupPersonalities => {
            let library = preferences::library(files, link)?.shared();
            project_entries(
                &mut fields,
                &library["personalities"],
                &["name", "description", "symbol"],
            );
        }
        QueueLabels => {
            let library = labels(files, link)?;
            project_entries(&mut fields, &library["labels"], &["name", "color"]);
        }
        _ => return Err(Error::Invalid("setup preference")),
    }
    Ok(fields)
}

fn labels(files: &Files, link: &Link) -> Result<Value, Error> {
    Ok(match link.value(SharedKind::QueueLabels) {
        Some(value) => value.clone(),
        None => files
            .queue_state(kuvo_store::work_queue::state::LABELS)?
            .unwrap_or_else(|| json!({"labels": [], "removed": []})),
    })
}

fn project_entries(output: &mut Map<String, Value>, entries: &Value, keys: &[&str]) {
    for entry in entries.as_array().into_iter().flatten() {
        if let Some(id) = entry.get("id").and_then(Value::as_str) {
            for key in keys {
                output.insert(format!("{id}:{key}"), entry[*key].clone());
            }
        }
    }
}

fn new_value(
    files: &Files,
    link: &Link,
    own: &Identity,
    kind: SharedKind,
    current: &Map<String, Value>,
    changed: &Map<String, Value>,
) -> Result<Value, Error> {
    use SharedKind::*;
    match kind {
        SetupTimeZone => {
            let before = preferences::zone(files, link)?;
            let Some(zone) = changed.get("zone").and_then(Value::as_str) else {
                return Ok(json!(before));
            };
            Ok(json!(preferences::Zone::choose(zone, before.as_ref())?))
        }
        SetupNames | SetupUsageNotices | SetupChoices => {
            let mut fields = current.clone();
            fields.extend(changed.clone());
            Ok(json!(fields))
        }
        // (A computer since removed keeps its report: what it had of Chief still counts.)
        SetupPrimaryBotReports => {
            let mut fields = link
                .value(kind)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            fields.extend(changed.clone());
            Ok(json!(fields))
        }
        SetupUsageDisplay => {
            let mut value = link
                .value(kind)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut units = value
                .remove("units")
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default();
            for (field, value) in changed {
                let count = units
                    .get(field)
                    .and_then(|unit| unit["stamp"]["v"].as_u64())
                    .unwrap_or(0)
                    .saturating_add(1);
                units.insert(
                    field.clone(),
                    json!({"value": value, "stamp": {"v": count, "by": own.public}}),
                );
            }
            let imported = value
                .get("imported")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            value.insert("imported".into(), json!(imported));
            value.insert("units".into(), json!(units));
            Ok(json!(value))
        }
        SetupPersonalities | QueueLabels => {
            let (mut value, list) = if kind == SetupPersonalities {
                (preferences::library(files, link)?.shared(), "personalities")
            } else {
                (labels(files, link)?, "labels")
            };
            if let Some(entries) = value[list].as_array_mut() {
                let mut label_names = std::collections::HashMap::new();
                let mut edited = Vec::new();
                for entry in entries {
                    let Some(id) = entry["id"].as_str().map(str::to_owned) else {
                        continue;
                    };
                    let mut modified = false;
                    for key in ["name", "description", "symbol", "color"] {
                        if let Some(value) = changed.get(&format!("{id}:{key}")) {
                            entry[key] = value.clone();
                            modified = true;
                            if kind == QueueLabels && key == "name" {
                                edited.push(value.as_str().unwrap_or_default().to_lowercase());
                            }
                        }
                    }
                    if kind == QueueLabels {
                        *label_names
                            .entry(entry["name"].as_str().unwrap_or_default().to_lowercase())
                            .or_insert(0) += 1;
                    } else if modified {
                        entry["updated"] = json!(entry["updated"].as_u64().unwrap_or_default() + 1);
                    }
                }
                if edited.iter().any(|name| label_names[name] > 1) {
                    return Err(Error::Invalid("duplicate setup label name"));
                }
            }
            Ok(value)
        }
        _ => Err(Error::Invalid("setup preference")),
    }
}

fn history(files: &Files, link: &Link, kind: SharedKind, address: &str) -> Result<History, Error> {
    let mut history: History = link
        .shared
        .get(&kind)
        .and_then(|entry| entry.offline_edits.as_ref())
        .map(|prior| serde_json::from_value(prior.clone()))
        .transpose()
        .map_err(|_| Error::Invalid("setup edit history"))?
        .unwrap_or_default();
    if !link.shared.contains_key(&kind) {
        history.additions.insert("setup-seed:".into(), json!("1"));
    }
    history.observe(address, project(files, link, kind)?);
    Ok(history)
}

fn history_address(link: &Link, kind: SharedKind) -> Result<String, Error> {
    let name = json!(kind);
    Ok(format!(
        "{}:{}",
        link.setup()?.position.id,
        name.as_str().expect("shared kind is a string")
    ))
}

pub(crate) fn view(
    files: &Files,
    link: &Link,
    target: Target,
    stale: bool,
) -> Result<Value, Error> {
    target.validate()?;
    let setup = link.setup()?;
    let history = history(
        files,
        link,
        target.kind,
        &history_address(link, target.kind)?,
    )?;
    let head = history.head();
    Ok(json!({
        "fields": head.fields, "revision": head.revision, "deleted": head.deleted, "choices": history.choices,
        "owner": setup.position.primary, "stale": stale,
    }))
}

pub(crate) fn apply(
    files: &Files,
    link: &Link,
    identity: &Identity,
    envelope: &Envelope,
) -> Result<(Option<Link>, Value), Error> {
    let edit = &envelope.edit;
    let kind = edit.reference.kind;
    let digest = fingerprint(&json!(edit));
    if let Some(previous) = link.shared_outcomes.get(&edit.operation) {
        let previous = previous.known().ok_or(Error::Conflict)?;
        if let Some(record) = &previous.offline_edit {
            if record["digest"] == digest {
                return Ok((None, record["decision"].clone()));
            }
            return Err(Error::Conflict);
        }
        return Ok((
            None,
            interrupted(
                &edit.operation,
                "The main computer changed before this edit committed.",
            ),
        ));
    }
    if !envelope.can_edit(link)
        || (edit.reference.computer_only() && envelope.submitter != Submitter::Computer)
    {
        return Ok((
            None,
            interrupted(
                &edit.operation,
                "This device no longer has access to edit here.",
            ),
        ));
    }

    let address = history_address(link, kind)?;
    let mut history = history(files, link, kind, &address)?;
    let head = history.head();
    let revision = head.revision.clone();
    let current = head.fields.clone();
    let Some(index) = history
        .versions
        .iter()
        .position(|version| version.revision == edit.base_revision)
    else {
        return Ok((None, decision(&edit.operation, "refresh", &revision, &[])));
    };
    if envelope.seen.is_some_and(|seen| link.shared.get(&kind).map_or(0, |entry| entry.sequence) != seen) {
        return Ok((None, decision(&edit.operation, "refresh", &revision, &[])));
    }
    let mut changes = Map::new();
    let mut added = vec![];
    if let Some(resolution) = &edit.resolve {
        let choice = history.choices.iter().position(|choice| {
            choice.id == resolution.id && &choice.accepted == field(&current, &choice.field)
        });
        let Some(choice) = choice.filter(|_| revision == edit.base_revision) else {
            return Ok((None, decision(&edit.operation, "refresh", &revision, &[])));
        };
        let choice = history.choices.remove(choice);
        if matches!(resolution.use_choice, ChoiceSide::Proposed) {
            changes.insert(choice.field, choice.proposed);
        }
    } else if let Some(fields) = &edit.fields {
        let base = &history.versions[index].fields;
        for (key, wanted) in fields {
            let wanted = normalize(kind, &current, key, wanted)
                .ok_or(Error::Invalid("editable setup preference or value"))?;
            let original = field(base, key);
            let accepted = field(&current, key);
            let changed_since = || history.versions[index + 1..]
                .iter()
                .any(|version| field(&version.fields, key) != original);
            // (Nobody is asked to pick between two of these: who made the later one is told what counts.)
            let settles_itself = kind == SharedKind::SetupChoices
                || kind == SharedKind::SetupUsageDisplay && matches!(key.as_str(),
                    crate::ring_pins::UNIT | "pauseCaps" | "notifications" | crate::auto_archive::DAYS | crate::auto_archive::MERGED);
            if settles_itself && changed_since() {
                return Ok((None, decision(&edit.operation, "refresh", &revision, &[])));
            }
            if &wanted == original || &wanted == accepted {
                continue;
            }
            if changed_since() {
                let id = fingerprint(&json!([edit.operation, key]));
                history.choices.push(Choice {
                    id: id.clone(),
                    field: key.clone(),
                    base: original.clone(),
                    accepted: accepted.clone(),
                    proposed: wanted,
                });
                added.push(id);
            } else {
                changes.insert(key.clone(), wanted);
            }
        }
    }
    // (A name another computer has is refused here too, and the old one stays.)
    if kind == SharedKind::SetupNames
        && let Some(taken) = changes.iter().find_map(|(key, name)| crate::names::in_use(link, key, name.as_str()?, &changes))
    {
        return Ok((None, interrupted(&edit.operation, &taken)));
    }
    let value = new_value(files, link, identity, kind, &current, &changes)?;
    let mut next = link.clone();
    next.put(identity, kind, value, None, Some(edit.operation.clone()))?;
    let mut accepted = current;
    accepted.extend(changes);
    history.observe(&address, accepted);
    let result = decision(
        &edit.operation,
        if added.is_empty() {
            "committed"
        } else {
            "choice"
        },
        &history.head().revision,
        &added,
    );
    history.receipts.clear();
    let entry = next.shared.get_mut(&kind).expect("saved preference");
    entry.offline_edits = Some(json!(history));
    let outcome = next
        .shared_outcomes
        .get_mut(&edit.operation)
        .and_then(|o| o.known_mut())
        .expect("saved outcome");
    outcome.offline_edit = Some(json!({"digest": digest, "decision": result}));
    outcome.mutation_digest = None;
    next.fit(link.room())?;
    Ok((Some(next), result))
}

fn decision(operation: &str, status: &str, revision: &str, choices: &[String]) -> Value {
    json!({"operation": operation, "status": status, "revision": revision, "choices": choices})
}

pub(crate) fn interrupted(operation: &str, message: &str) -> Value {
    json!({"operation": operation, "status": "interrupted", "message": message})
}

pub(crate) fn received_receipt(value: &Value) -> Option<(&str, &str, Value)> {
    let setup = value.get("setup")?.as_str()?;
    let receipt = value.get("receipt")?;
    let operation = receipt["operation"].as_str()?;
    if !safe_token(operation, 43, 43) {
        return None;
    }
    let body = match receipt["status"].as_str()? {
        status @ ("interrupted" | "capacity") => {
            json!({"operation": operation, "status": status, "message": receipt["message"].as_str()?})
        }
        status @ ("committed" | "choice" | "deleted" | "refresh") => {
            let revision = receipt["revision"].as_str()?;
            let choices = receipt["choices"].as_array()?;
            if !safe_token(revision, 43, 43)
                || choices
                    .iter()
                    .any(|id| !id.as_str().is_some_and(|id| safe_token(id, 43, 43)))
            {
                return None;
            }
            json!({"operation": operation, "status": status, "revision": revision, "choices": choices})
        }
        _ => return None,
    };
    Some((setup, operation, body))
}

#[test]
fn a_conversation_cap_can_travel_in_a_shared_edit() {
    let mut value = json!({"default": {}, "accounts": {}, "conversations":{"bot_mira":{"weekly":65}}});
    assert_eq!(checked_usage("pauseCaps", &value).unwrap()["conversations"]["bot_mira"]["weekly"], 65);
    value["conversations"]["bot_mira"]["weekly"] = json!(101);
    assert!(checked_usage("pauseCaps", &value).is_none());
}
