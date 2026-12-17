//! Chief once for a setup that existed before it: every computer reports what its own disk
//! shows (whether its person was welcomed, and any Chief it still has or had deleted) through
//! the setup's shared edits. The main computer decides once every roster computer reads the
//! new kind and none reports evidence, or when a computer proposes the evidence's decision.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::Owner;
use crate::{
    Error, SharedKind, edits,
    model::{Identity, Link, Role},
    storage::Files,
};

pub(crate) const FEATURE: &str = kuvo_peers::setup_lists::SETUP_PRIMARY_BOT;
const DECISION: SharedKind = SharedKind::SetupPrimaryBot;
const REPORTS: SharedKind = SharedKind::SetupPrimaryBotReports;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Evidence {
    Id(String),
    Settled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Report {
    pub welcomed: bool,
    pub evidence: Option<Evidence>,
}

impl Report {
    fn json(&self) -> Value {
        let mut fields = Map::new();
        fields.insert("welcomed".into(), json!(self.welcomed));
        match &self.evidence {
            Some(Evidence::Id(id)) => {
                fields.insert("id".into(), json!(id));
            }
            Some(Evidence::Settled) => {
                fields.insert("settled".into(), json!(true));
            }
            None => {}
        }
        Value::Object(fields)
    }

    pub(crate) fn evidence(&self) -> Option<&Evidence> {
        self.evidence.as_ref()
    }
}

fn is_primary(id: &str) -> bool {
    kuvo_peers::directory::is_primary_bot(id)
}

/// A report as the shared value keeps it, or None when it is malformed.
pub(crate) fn checked_report(value: &Value) -> Option<Value> {
    let map = value.as_object()?;
    if map
        .keys()
        .any(|key| !matches!(key.as_str(), "welcomed" | "id" | "settled"))
    {
        return None;
    }
    let welcomed = map.get("welcomed")?.as_bool()?;
    let mut checked = Map::new();
    checked.insert("welcomed".into(), json!(welcomed));
    match (map.get("id"), map.get("settled")) {
        (None, None) => {}
        (Some(id), None) => {
            let id = id.as_str().filter(|id| is_primary(id))?;
            checked.insert("id".into(), json!(id));
        }
        (None, Some(Value::Bool(true))) => {
            checked.insert("settled".into(), json!(true));
        }
        _ => return None,
    }
    Some(Value::Object(checked))
}

pub(crate) fn parse_report(value: &Value) -> Option<Report> {
    let checked = checked_report(value)?;
    let map = checked.as_object()?;
    let welcomed = map.get("welcomed")?.as_bool()?;
    let evidence = match (
        map.get("id").and_then(Value::as_str),
        map.get("settled").and_then(Value::as_bool),
    ) {
        (Some(id), None) => Some(Evidence::Id(id.to_owned())),
        (None, Some(true)) => Some(Evidence::Settled),
        _ => None,
    };
    Some(Report { welcomed, evidence })
}

/// A Chief decision as the shared value keeps it, or None when it is malformed.
pub(crate) fn checked_decision(value: &Value) -> Option<Value> {
    let map = value.as_object()?;
    if map.len() != 2 {
        return None;
    }
    let setup = map.get("setup")?.as_str()?;
    if !setup
        .strip_prefix("set_")
        .is_some_and(|id| crate::model::safe_token(id, 22, 22))
    {
        return None;
    }
    let mut checked = Map::new();
    checked.insert("setup".into(), json!(setup));
    match (map.get("id"), map.get("settled")) {
        (Some(id), None) => {
            let id = id.as_str().filter(|id| is_primary(id))?;
            checked.insert("id".into(), json!(id));
        }
        (None, Some(Value::Bool(true))) => {
            checked.insert("settled".into(), json!(true));
        }
        _ => return None,
    }
    Some(Value::Object(checked))
}

/// What this computer's own disk says: whether its person finished the first run, and whether a
/// Chief exists here, was deleted here, or was originated here.
pub(crate) fn local_report(files: &Files, link: &Link) -> Result<Report, Error> {
    let setup = link.setup()?;
    let welcomed = super::startup::read_welcome(files)?;
    let existing = files
        .names("bots")?
        .into_iter()
        .find(|name| is_primary(name));
    let receipt = files.names("run/primary-bots")?.iter().any(|name| {
        name.strip_suffix(".json").is_some_and(is_primary)
    });
    let deleted = files
        .read::<Value>("bots/deleted.json")?
        .and_then(|kept| {
            kept["deleted"]
                .as_array()
                .map(|rows| rows.iter().filter_map(Value::as_str).any(is_primary))
        })
        .unwrap_or(false);
    let origin = link
        .extra
        .get("primaryBotOrigin")
        .filter(|origin| origin["setup"].as_str() == Some(&setup.position.id))
        .and_then(|origin| origin["id"].as_str())
        .filter(|id| is_primary(id));
    let evidence = if let Some(id) = existing {
        Some(Evidence::Id(id))
    } else if receipt || deleted {
        Some(Evidence::Settled)
    } else {
        origin.map(|id| Evidence::Id(id.to_owned()))
    };
    Ok(Report { welcomed, evidence })
}

impl Owner {
    pub(super) async fn primary_bot_work(&mut self) -> Result<(), Error> {
        self.share_primary_bot_report().await?;
        self.try_primary_bot().await?;
        Ok(())
    }

    fn primary_report_pending(&self, own: &str) -> Result<bool, Error> {
        for row in edits::rows(&self.files)? {
            if row.reference.kind != REPORTS {
                continue;
            }
            if let Some(envelope) = row.queued_edit.as_ref()
                && envelope
                    .edit
                    .fields
                    .as_ref()
                    .is_some_and(|fields| fields.contains_key(own))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn primary_decision_pending(&self, decision: &Value) -> Result<bool, Error> {
        for row in edits::rows(&self.files)? {
            if row.reference.kind != DECISION {
                continue;
            }
            if let Some(envelope) = row.queued_edit.as_ref()
                && envelope
                    .edit
                    .fields
                    .as_ref()
                    .and_then(|fields| fields.get("value"))
                    == Some(decision)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn submit_primary_edit(&mut self, kind: SharedKind, fields: Value) -> Result<(), Error> {
        let target = edits::Target { kind };
        let view = edits::view(&self.files, &self.link, target, false)?;
        let revision = view["revision"]
            .as_str()
            .ok_or(Error::Invalid("setup edit revision"))?
            .to_owned();
        let operation = kuvo_wire::keys::encode(&crate::random::<16>()?);
        let edit = edits::Edit::read(json!({
            "ref": {"kind": kind},
            "operation": operation,
            "baseRevision": revision,
            "fields": fields,
        }))?;
        let own = self.own()?.public.clone();
        let mut outgoing = edits::Outgoing::stage(
            &self.files,
            &self.link,
            &own,
            edit,
            edits::Submitter::Computer,
        )?;
        self.deliver_edit(&mut outgoing).await?;
        self.next_edits = Some(tokio::time::Instant::now() + Duration::from_secs(5));
        Ok(())
    }

    async fn share_primary_bot_report(&mut self) -> Result<(), Error> {
        let Ok(setup) = self.link.setup() else {
            return Ok(());
        };
        let setup_id = setup.position.id.clone();
        let role = setup.role;
        let primary = setup.position.primary.clone();
        if self.link.value(DECISION).is_some() {
            return Ok(());
        }
        let own = self.own()?.public.clone();
        if role == Role::Member {
            let Some(key) = kuvo_wire::keys::decode_exact::<32>(&primary) else {
                return Ok(());
            };
            if !self.knows_feature(&key, FEATURE) {
                return Ok(());
            }
        }
        let report = local_report(&self.files, &self.link)?;
        let value = report.json();
        let current = self
            .link
            .value(REPORTS)
            .and_then(|reports| reports.get(&own))
            .cloned();
        if current.as_ref() != Some(&value)
            && !self.primary_report_pending(&own)?
        {
            self.submit_primary_edit(REPORTS, json!({ own.clone(): value }))
                .await?;
        }
        if let Some(evidence) = report.evidence()
            && self.link.value(DECISION).is_none()
        {
            let decision = match evidence {
                Evidence::Id(id) => json!({"setup": setup_id, "id": id}),
                Evidence::Settled => json!({"setup": setup_id, "settled": true}),
            };
            if !self.primary_decision_pending(&decision)? {
                self.submit_primary_edit(DECISION, json!({"value": decision}))
                    .await?;
            }
        }
        Ok(())
    }

    pub(super) async fn try_primary_bot(&mut self) -> Result<(), Error> {
        let Ok(setup) = self.link.setup() else {
            return Ok(());
        };
        if setup.role != Role::Primary || self.link.value(DECISION).is_some() {
            return Ok(());
        }
        if self.can_write().is_err() {
            return Ok(());
        }
        let own = self.own()?.public.clone();
        let Some(heard) = self.handle.heard.get().cloned() else {
            return Ok(());
        };
        let seen = heard.view();
        let roster = self.roster()?;
        let Some(reports) = self
            .link
            .value(REPORTS)
            .and_then(Value::as_object)
            .cloned()
        else {
            return Ok(());
        };
        let mut welcomed = false;
        for peer in &roster.boxes {
            if peer.key == own {
                let Some(report) = reports.get(&peer.key).and_then(parse_report) else {
                    return Ok(());
                };
                if report.evidence.is_some() {
                    return Ok(());
                }
                welcomed |= report.welcomed;
                continue;
            }
            let Some(key) = kuvo_wire::keys::decode_exact::<32>(&peer.key) else {
                return Ok(());
            };
            if !seen.advertises(&key, FEATURE) {
                return Ok(());
            }
            let Some(report) = reports.get(&peer.key).and_then(parse_report) else {
                return Ok(());
            };
            if report.evidence.is_some() {
                return Ok(());
            }
            welcomed |= report.welcomed;
        }
        if !welcomed {
            return Ok(());
        }
        let id = super::startup::new_primary_bot_id()?;
        let setup_id = setup.position.id.clone();
        let mut next = self.link.clone();
        next.put(
            self.own()?,
            DECISION,
            json!({"setup": setup_id, "id": id}),
            None,
            None,
        )?;
        next.extra
            .insert("primaryBotAdoption".into(), json!({"setup": setup_id, "id": id}));
        self.commit(next).await?;
        if let Err(error) = self.publish(false).await {
            eprintln!("publishing Chief for the setup: {error}");
        }
        Ok(())
    }
}
