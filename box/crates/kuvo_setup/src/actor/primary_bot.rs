//! Chief once for a setup that existed before it. A Chief made by an earlier release, deleted, or
//! moved leaves its traces only on the disks of the computers it lived on, so every computer
//! reports what its own disk shows (whether its person finished the first run, and any Chief of
//! this setup it has, had or was to make) into the setup's shared reports. The main computer
//! alone decides, once, into the setup's shared decision:
//! - a report with a trace: the setup keeps what it has (that Chief, or none once deleted);
//! - none with a trace: a new Chief once every computer has reported and one was welcomed. A
//!   computer still on an earlier release never reports, so the setup waits for it.
//!
//! The decision outlives the main moving to another computer; a Chief it names is made by the
//! computer that decided it, which keeps that intent (`primaryBotAdoption`) until it's made.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{Owner, PrimaryDecision};
use crate::{
    Error, SharedKind, edits,
    model::{Link, Role},
    storage::Files,
};

pub(crate) const FEATURE: &str = kuvo_peers::setup_lists::SETUP_PRIMARY_BOT;
const DECISION: SharedKind = SharedKind::SetupPrimaryBot;
const REPORTS: SharedKind = SharedKind::SetupPrimaryBotReports;

/// A computer's trace of this setup's Chief.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Evidence {
    /// A Chief here now, or one this computer is to make.
    Id(String),
    /// One made or deleted here that isn't here any more.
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

    fn read(value: &Value) -> Option<Self> {
        let checked = checked_report(value)?;
        let evidence = match (checked.get("id").and_then(Value::as_str), checked.get("settled")) {
            (Some(id), None) => Some(Evidence::Id(id.to_owned())),
            (None, Some(_)) => Some(Evidence::Settled),
            _ => None,
        };
        Some(Self { welcomed: checked["welcomed"] == true, evidence })
    }
}

fn is_primary(id: &str) -> bool {
    kuvo_peers::directory::is_primary_bot(id)
}

/// A report as the shared value keeps it, or None when it is malformed.
pub(crate) fn checked_report(value: &Value) -> Option<Value> {
    let map = value.as_object()?;
    if map.keys().any(|key| !matches!(key.as_str(), "welcomed" | "id" | "settled")) {
        return None;
    }
    let mut checked = Map::new();
    checked.insert("welcomed".into(), json!(map.get("welcomed")?.as_bool()?));
    match (map.get("id"), map.get("settled")) {
        (None, None) => {}
        (Some(id), None) => {
            checked.insert("id".into(), json!(id.as_str().filter(|id| is_primary(id))?));
        }
        (None, Some(Value::Bool(true))) => {
            checked.insert("settled".into(), json!(true));
        }
        _ => return None,
    }
    Some(Value::Object(checked))
}

/// Reports that name no Chief, made or deleted: what every computer shares when it starts, which
/// isn't setup data of its own (it reports again into a setup it joins).
pub(crate) fn traceless(reports: &Value) -> bool {
    reports.as_object().is_some_and(|reports| {
        reports.values().all(|report| Report::read(report).is_some_and(|read| read.evidence.is_none()))
    })
}

/// What the main computer decides from the reports, or None while it must wait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The setup has (or had) its Chief: keep that, make none.
    Keep(Evidence),
    /// Make the setup's one Chief.
    Make,
}

/// `computers`: the setup's computers now. A trace in any report (one of a computer since
/// removed too) keeps what the setup has; a new Chief needs every computer's report, so one that
/// hasn't updated yet, or hasn't been heard since, holds it.
pub(crate) fn decide(computers: &[String], reports: &Map<String, Value>) -> Option<Decision> {
    let read: Vec<Report> = reports.values().filter_map(Report::read).collect();
    if let Some(id) = read.iter().find_map(|report| match &report.evidence {
        Some(Evidence::Id(id)) => Some(id.clone()),
        _ => None,
    }) {
        return Some(Decision::Keep(Evidence::Id(id)));
    }
    if read.iter().any(|report| report.evidence == Some(Evidence::Settled)) {
        return Some(Decision::Keep(Evidence::Settled));
    }
    let mut welcomed = false;
    for computer in computers {
        welcomed |= reports.get(computer).and_then(Report::read)?.welcomed;
    }
    (!computers.is_empty() && welcomed).then_some(Decision::Make)
}

/// How the setup stands about its Chief, as this computer knows it.
pub(super) fn standing(files: &Files, link: &Link) -> PrimaryDecision {
    let Ok(setup) = link.setup() else {
        return PrimaryDecision::None;
    };
    if let Some(decided) = link.value(DECISION) {
        return decided["id"].as_str().filter(|id| is_primary(id))
            .map_or(PrimaryDecision::None, |id| PrimaryDecision::Named(id.to_owned()));
    }
    if setup.role != Role::Primary || crate::leaving::rented(files.root()) {
        return PrimaryDecision::None;
    }
    let Ok(members) = link.member_list() else {
        return PrimaryDecision::None;
    };
    // (As it will be decided once someone here is welcomed.)
    let mut reports = link.value(REPORTS).and_then(Value::as_object).cloned().unwrap_or_default();
    for report in reports.values_mut() {
        report["welcomed"] = json!(true);
    }
    let computers: Vec<String> = members.boxes.into_iter().map(|peer| peer.key).collect();
    match decide(&computers, &reports) {
        Some(Decision::Make) => PrimaryDecision::AfterWelcome,
        Some(Decision::Keep(Evidence::Id(id))) => PrimaryDecision::Named(id),
        _ => PrimaryDecision::None,
    }
}

/// The setup a Chief with this id was made for, as this computer recorded it, when it was
/// another's: made for a setup this computer was in before, or a former one's Chief kept from
/// joining this one. Such a Chief is not this setup's.
fn of_another_setup(files: &Files, link: &Link, setup: &str, id: &str) -> Result<bool, Error> {
    let recorded = ["primaryBotOrigin", "primaryBotAdoption"].iter().any(|field| {
        link.extra.get(*field).is_some_and(|record| {
            record["id"].as_str() == Some(id) && record["setup"].as_str().is_some_and(|made| made != setup)
        })
    });
    if recorded {
        return Ok(true);
    }
    let described = files.read::<Value>(&format!("bots/{id}/bot.json")).unwrap_or(None);
    Ok(described.is_some_and(|record| {
        // (`primaryNamed`: a former one kept as an ordinary bot, by then of no setup. It stays one
        // once this computer leaves for a setup of its own, which gets its own Chief.)
        record["primaryNamed"] == true
            || ["primarySetup", "primaryJoin"]
                .iter()
                .any(|field| record[*field].as_str().is_some_and(|made| made != setup))
    }))
}

/// What this computer's own disk says of this setup's Chief. Anything this computer can't place
/// counts as this setup's: a trace never wrongly read is never a second Chief.
pub(crate) fn local_report(files: &Files, link: &Link, welcomed: bool) -> Result<Report, Error> {
    let setup = link.setup()?.position.id.clone();
    let ours = |id: &str| -> Result<bool, Error> { Ok(is_primary(id) && !of_another_setup(files, link, &setup, id)?) };
    for name in files.names("bots")? {
        if ours(&name)? {
            return Ok(Report { welcomed, evidence: Some(Evidence::Id(name)) });
        }
    }
    for field in ["primaryBotOrigin", "primaryBotAdoption"] {
        if let Some(id) = link
            .extra
            .get(field)
            .filter(|record| record["setup"].as_str() == Some(&setup))
            .and_then(|record| record["id"].as_str())
            .filter(|id| is_primary(id))
            && !files.path(&format!("run/primary-bots/{id}.json")).is_file()
        {
            return Ok(Report { welcomed, evidence: Some(Evidence::Id(id.to_owned())) });
        }
    }
    let mut made = Vec::new();
    for name in files.names("run/primary-bots")? {
        if let Some(id) = name.strip_suffix(".json") {
            made.push(id.to_owned());
        }
    }
    if let Some(Value::Array(rows)) = files
        .read::<Value>("bots/deleted.json")
        .unwrap_or(None)
        .map(|mut kept| kept["deleted"].take())
    {
        made.extend(rows.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    for id in made {
        if ours(&id)? {
            return Ok(Report { welcomed, evidence: Some(Evidence::Settled) });
        }
    }
    Ok(Report { welcomed, evidence: None })
}

impl Owner {
    /// Report this computer's traces, and decide where this is the main. Nothing once decided.
    pub(super) async fn primary_bot_work(&mut self) -> Result<(), Error> {
        if self.identity.is_none() || self.link.setup().is_err() || self.link.value(DECISION).is_some() {
            return Ok(());
        }
        self.share_primary_bot_report().await?;
        self.try_primary_bot().await
    }

    fn primary_report_pending(&self, own: &str) -> Result<bool, Error> {
        Ok(edits::rows(&self.files)?.iter().any(|row| {
            row.reference.kind == REPORTS
                && row
                    .queued_edit
                    .as_ref()
                    .and_then(|envelope| envelope.edit.fields.as_ref())
                    .is_some_and(|fields| fields.contains_key(own))
        }))
    }

    async fn share_primary_bot_report(&mut self) -> Result<(), Error> {
        let setup = self.link.setup()?;
        if setup.role == Role::Member
            && !kuvo_wire::keys::decode_exact::<32>(&setup.position.primary)
                .is_some_and(|main| self.knows_feature(&main, FEATURE))
        {
            // A main on an earlier release can't keep it: this computer reports once it updates.
            return Ok(());
        }
        let own = self.own()?.public.clone();
        let report = local_report(&self.files, &self.link, self.welcomed)?.json();
        let shared = self.link.value(REPORTS).and_then(|reports| reports.get(&own));
        if shared == Some(&report) || self.primary_report_pending(&own)? {
            return Ok(());
        }
        let target = edits::Target { kind: REPORTS };
        let view = edits::view(&self.files, &self.link, target, false)?;
        let revision = view["revision"].as_str().ok_or(Error::Invalid("setup edit revision"))?.to_owned();
        if self.primary_report_base.as_ref() == Some(&revision) {
            // (Sent against this copy and refused: the main's newer one is still on its way here.)
            return Ok(());
        }
        let edit = edits::Edit::read(json!({
            "ref": {"kind": REPORTS},
            "operation": kuvo_wire::keys::encode(&crate::random::<16>()?),
            "baseRevision": revision,
            "fields": {own.clone(): report},
        }))?;
        let mut outgoing =
            edits::Outgoing::stage(&self.files, &self.link, &own, edit, edits::Submitter::Computer)?;
        self.deliver_edit(&mut outgoing).await?;
        self.primary_report_base = Some(revision);
        self.next_edits = Some(tokio::time::Instant::now() + Duration::from_secs(5));
        Ok(())
    }

    /// The main decides once, under its lease. Never on a sandbox.
    pub(super) async fn try_primary_bot(&mut self) -> Result<(), Error> {
        let Ok(setup) = self.link.setup() else {
            return Ok(());
        };
        if setup.role != Role::Primary
            || self.link.value(DECISION).is_some()
            || self.can_write().is_err()
            || crate::leaving::rented(self.files.root())
        {
            return Ok(());
        }
        let setup_id = setup.position.id.clone();
        let computers: Vec<String> = self.roster()?.boxes.into_iter().map(|peer| peer.key).collect();
        let reports = self.link.value(REPORTS).and_then(Value::as_object).cloned().unwrap_or_default();
        let mut next = self.link.clone();
        let decided = match decide(&computers, &reports) {
            None => return Ok(()),
            Some(Decision::Keep(Evidence::Id(id))) => json!({"setup": setup_id, "id": id}),
            Some(Decision::Keep(Evidence::Settled)) => json!({"setup": setup_id, "settled": true}),
            Some(Decision::Make) => {
                let id = super::startup::new_primary_bot_id()?;
                // (In the same write as the decision: a restart can't lose the intent to make it.)
                next.extra.insert("primaryBotAdoption".into(), json!({"setup": setup_id, "id": id}));
                json!({"setup": setup_id, "id": id})
            }
        };
        next.put(self.own()?, DECISION, decided, None, None)?;
        self.commit(next).await?;
        if let Err(error) = self.publish(false).await {
            eprintln!("publishing the setup's Chief: {error}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHIEF: &str = "bot_primary0123456789abcdef0123";

    fn reports(rows: &[(&str, Value)]) -> Map<String, Value> {
        rows.iter().map(|(key, value)| (key.to_string(), value.clone())).collect()
    }

    fn computers(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn a_new_chief_waits_for_every_computer_and_a_welcome() {
        let both = computers(&["main", "desk"]);
        // The desk hasn't reported (an earlier release, or not heard yet): wait.
        let main_only = reports(&[("main", json!({"welcomed": true}))]);
        assert_eq!(decide(&both, &main_only), None);
        // Both reported and none was welcomed: wait for the first run to finish somewhere.
        let none = reports(&[("main", json!({"welcomed": false})), ("desk", json!({"welcomed": false}))]);
        assert_eq!(decide(&both, &none), None);
        // A main without the app (never welcomed itself) gets Chief from the desk's welcome.
        let desk = reports(&[("main", json!({"welcomed": false})), ("desk", json!({"welcomed": true}))]);
        assert_eq!(decide(&both, &desk), Some(Decision::Make));
        // A malformed report is no report.
        let bad = reports(&[("main", json!({"welcomed": true})), ("desk", json!({"welcomed": "yes"}))]);
        assert_eq!(decide(&both, &bad), None);
        assert_eq!(decide(&[], &Map::new()), None);
    }

    #[test]
    fn any_trace_keeps_what_the_setup_has_without_waiting() {
        let both = computers(&["main", "desk"]);
        // Chief lives on the desk (made there before the main moved): keep it.
        let there = reports(&[("desk", json!({"welcomed": true, "id": CHIEF}))]);
        assert_eq!(decide(&both, &there), Some(Decision::Keep(Evidence::Id(CHIEF.into()))));
        // Deleted on a computer: none, also when another hasn't reported.
        let deleted = reports(&[("desk", json!({"welcomed": true, "settled": true}))]);
        assert_eq!(decide(&both, &deleted), Some(Decision::Keep(Evidence::Settled)));
        // A computer since removed still counts.
        let removed = reports(&[
            ("main", json!({"welcomed": true})), ("desk", json!({"welcomed": true})),
            ("gone", json!({"welcomed": true, "settled": true})),
        ]);
        assert_eq!(decide(&both, &removed), Some(Decision::Keep(Evidence::Settled)));
        // Moved: made on one and living on another; the one living is named.
        let moved = reports(&[("main", json!({"welcomed": true, "settled": true})), ("desk", json!({"welcomed": true, "id": CHIEF}))]);
        assert_eq!(decide(&both, &moved), Some(Decision::Keep(Evidence::Id(CHIEF.into()))));
    }

    #[tokio::test]
    async fn a_computer_reports_only_traces_of_this_setups_chief() {
        let root = tempfile::tempdir().unwrap();
        let mut prepared = crate::SetupRuntime::prepare(root.path(), "Desk".into(), false, None).await.unwrap();
        let setup = prepared.link.setup().unwrap().position.id.clone();
        // (Made fresh: keep its origin aside, as a setup from before Chief has none.)
        let origin = prepared.link.extra.shift_remove("primaryBotOrigin").unwrap();
        let (files, link) = (&prepared.files, &prepared.link);
        let report = |link: &Link| local_report(files, link, true).unwrap();
        assert_eq!(report(link), Report { welcomed: true, evidence: None });
        // A Chief this computer is to make (made fresh, not yet made) is this setup's.
        let mut made_fresh = link.clone();
        made_fresh.extra.insert("primaryBotOrigin".into(), origin.clone());
        assert_eq!(report(&made_fresh).evidence, Some(Evidence::Id(origin["id"].as_str().unwrap().into())));
        // A former setup's Chief, kept from joining this one, isn't; nor its receipt, where this
        // computer recorded it was made for that setup.
        let former = "bot_primaryffffffffffffffffffff";
        files.write(&format!("bots/{former}/bot.json"), &json!({"id": former, "primaryJoin": "set_other"})).unwrap();
        assert_eq!(report(link).evidence, None);
        // Nor once it's an ordinary bot, its join long finished, with its receipt still here.
        files.write(&format!("bots/{former}/bot.json"), &json!({"id": former, "primaryNamed": true})).unwrap();
        files.write(&format!("run/primary-bots/{former}.json"), &json!({"formatVersion": 1})).unwrap();
        assert_eq!(report(link).evidence, None);
        std::fs::remove_dir_all(files.path(&format!("bots/{former}"))).unwrap();
        files.write(&format!("run/primary-bots/{former}.json"), &json!({"formatVersion": 1})).unwrap();
        let mut joined = link.clone();
        joined.extra.insert("primaryBotOrigin".into(), json!({"setup": "set_other", "id": former}));
        assert_eq!(report(&joined).evidence, None);
        // A receipt it can't place counts as this setup's: a deleted Chief is never made again.
        assert_eq!(report(link).evidence, Some(Evidence::Settled));
        // This setup's Chief here is named.
        files.write(&format!("bots/{CHIEF}/bot.json"), &json!({"id": CHIEF, "primarySetup": setup})).unwrap();
        assert_eq!(report(link).evidence, Some(Evidence::Id(CHIEF.into())));
    }

    /// Either can be taken first, so it's done several times over.
    #[tokio::test]
    async fn a_request_as_it_starts_does_not_cost_a_setup_its_chief() {
        for _ in 0..24 {
            let root = tempfile::tempdir().unwrap();
            Files::new(root.path().to_owned()).write("run/welcomed.json", &json!({"formatVersion": 1})).unwrap();
            // (Welcomed before there was a Chief: which one is this setup's is still to be decided.)
            let prepared = crate::SetupRuntime::prepare(root.path(), "Desk".into(), false, None).await.unwrap();
            assert!(!prepared.link.extra.contains_key("primaryBotOrigin"));
            let runtime = prepared.start(None).unwrap();
            let mut setup = runtime.handle();
            assert!(setup.request(crate::actor::Command::Welcome(true)).await.is_ok());
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while setup.primary_bot().is_none() {
                    assert!(setup.changed().await);
                }
            })
            .await
            .expect("no Chief was decided");
        }
    }

    #[test]
    fn a_report_keeps_only_its_known_fields() {
        assert!(checked_report(&json!({"welcomed": true, "id": "bot_other"})).is_none());
        assert!(checked_report(&json!({"welcomed": true, "id": CHIEF, "settled": true})).is_none());
        assert!(checked_report(&json!({"welcomed": true, "extra": 1})).is_none());
        assert!(checked_report(&json!({"welcomed": true, "settled": false})).is_none());
        assert_eq!(checked_report(&json!({"welcomed": false, "id": CHIEF})), Some(json!({"welcomed": false, "id": CHIEF})));
    }
}
