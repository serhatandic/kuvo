//! A bot here changed or deleted, as Edit Bot and Delete Bot… do: in its description, and in its
//! conversation, which is told as a bot is told.

use std::{collections::BTreeSet, io, path::{Path, PathBuf}};
use serde::{Deserialize, Serialize};

use serde_json::{Map, Value, json};

use super::{
    AGENTS_DOWN, BOT_GONE, Bots,
    here::{BotHere, MOVING, change_description, plain_name_of},
    job::{given_job, given_job_fields, job_checked, set_job, settle_job, stamp},
    kit::NO_KIT,
    list::limits_from,
    make::{bot_look, bot_model},
    reach,
};

/// What a bot's work may do without asking, when you allow it.
const WORK_ACTIONS: &[&str] = &["makeProject", "cloneProject"];
/// The fields of a change whose times are noted (`edited.json`).
const EDITED_FIELDS: &[&str] = &[
    "name",
    "look",
    "personality",
    "job",
    "jobLine",
    "jobDetails",
    "model",
    "effort",
    "work",
];
/// How long a field's time is kept.
const EDITED_KEPT: i64 = 30 * 86_400_000;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeleteIntent {
    id: String,
    session: String,
    /// The existing trash layout: the batch name, not an arbitrary path.
    trash: String,
    retired: bool,
    /// The group chats of 0.7.2 it was still in. Today's know by themselves.
    groups: bool,
    conversation: bool,
}

impl DeleteIntent {
    fn read(file: &Path, id: &str) -> io::Result<Option<Self>> {
        let Some(bytes) = kuvo_store::files::read(file)? else { return Ok(None) };
        let intent: Self = serde_json::from_slice(&bytes)?;
        if !intent.valid(id) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid bot deletion intent"));
        }
        Ok(Some(intent))
    }

    fn valid(&self, id: &str) -> bool {
        self.id == id && super::here::bot_id(id)
            && (self.session.is_empty() || (self.session.starts_with("ses_") && self.session.len() > 4 && crate::wakes::folder::folder_name(&self.session)))
            && !self.trash.is_empty() && self.trash.len() <= 80
            && self.trash.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    }
}

/// The saved decision takes effect before the folder can move to trash. A
/// retired receipt only describes cleanup and must not hide a restored bot.
pub(crate) fn deleting(folder: &Path) -> io::Result<bool> {
    let Some(id) = folder.file_name().and_then(|name| name.to_str()).filter(|id| super::here::bot_id(id))
        else { return Ok(false) };
    let Some(home) = folder.parent().and_then(Path::parent) else { return Ok(false) };
    let file = home.join("run/bots-deleting").join(format!("{id}.json"));
    let Some(intent) = DeleteIntent::read(&file, id)? else { return Ok(false) };
    if intent.retired { return Ok(false); }
    let session = kuvo_store::files::read_text(&folder.join("session"))?.unwrap_or_default();
    Ok(session.trim() == intent.session)
}

/// The conversation may still answer while its bot is being moved to trash,
/// or after the move while conversation cleanup retries.
pub(crate) fn deleting_sessions(run: &Path) -> BTreeSet<String> {
    let dir = run.join("bots-deleting");
    crate::wakes::folder::names(&dir).into_iter().filter_map(|name| {
        let id = name.strip_suffix(".json")?;
        let intent = DeleteIntent::read(&dir.join(&name), id).ok()??;
        let folder = run.parent()?.join("bots").join(id);
        if folder.exists() && (intent.retired || deleting(&folder).ok() != Some(true)) {
            return None;
        }
        Some(intent.session)
    }).collect()
}

type Answer = Result<Value, (u16, String)>;

fn no(status: u16, message: impl Into<String>) -> Answer {
    Err((status, message.into()))
}

pub(super) fn same_model(a: Option<&Value>, b: Option<&Value>) -> bool {
    let field = |model: Option<&Value>, key: &str| {
        model
            .and_then(|model| model.get(key))
            .filter(|value| !value.is_null())
            .cloned()
    };
    ["id", "providerID", "variant"]
        .iter()
        .all(|key| field(a, key) == field(b, key))
}

/// What a change changes (from `before` to `after`), onto the description as it is now.
fn onto(
    now: Option<Map<String, Value>>,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
) -> Map<String, Value> {
    let Some(mut next) = now else {
        return after.clone();
    };
    let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for key in keys {
        if before.get(key) == after.get(key) {
            continue;
        }
        match after.get(key) {
            Some(value) => {
                next.insert(key.clone(), value.clone());
            }
            None => {
                next.remove(key);
            }
        }
    }
    next
}

/// With what it may do without asking as it's kept now, unless the change names that itself.
fn keep_allowed(
    mut changed: Map<String, Value>,
    now: Option<&Map<String, Value>>,
    names: bool,
) -> Map<String, Value> {
    if names {
        return changed;
    }
    let kept = now
        .and_then(|now| now.get("work"))
        .and_then(Value::as_object)
        .and_then(|work| work.get("allowed"))
        .cloned();
    let mut work = changed
        .get("work")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    match kept {
        Some(kept) => {
            work.insert("allowed".into(), kept);
        }
        None => {
            work.remove("allowed");
        }
    }
    if work.is_empty() {
        changed.remove("work");
    } else {
        changed.insert("work".into(), Value::Object(work));
    }
    changed
}

/// A folder moved whole. Windows refuses while anything has a file in it open (a listing reading
/// it a moment): tried again for up to two seconds there.
async fn move_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        let moved = {
            let _change = kuvo_store::attachment_changes::begin();
            kuvo_store::files::replace_synced(from, to)
        };
        match moved {
            Err(error)
                if cfg!(windows)
                    && error.kind() == std::io::ErrorKind::PermissionDenied
                    && tries < 40 =>
            {
                tries += 1;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            done => return done,
        }
    }
}

/// Read the timestamps from the committed description, or the older ledger.
pub(super) fn times_of(folder: &Path, description: &Map<String, Value>) -> std::io::Result<Map<String, Value>> {
    let legacy = kuvo_store::files::read(&folder.join("edited.json"))?;
    merged_times(description, legacy.as_deref())
}

fn merged_times(description: &Map<String, Value>, legacy: Option<&[u8]>) -> io::Result<Map<String, Value>> {
    let canonical = description.get("edited");
    let mut times = Map::new();
    let now = kuvo_store::now_ms();
    let mut merge = |stored: &Value| -> io::Result<()> {
        let fields = stored.as_object().ok_or(io::ErrorKind::InvalidData)?;
        for (field, at) in fields {
            let at = at.as_f64().ok_or(io::ErrorKind::InvalidData)?;
            if (now as f64) - at < EDITED_KEPT as f64 {
                let at = at.min(now as f64) as i64;
                let was = times.get(field).and_then(Value::as_i64).unwrap_or(0);
                times.insert(field.clone(), json!(was.max(at)));
            }
        }
        Ok(())
    };
    if let Some(canonical) = canonical {
        merge(canonical)?;
    }
    if let Some(bytes) = legacy {
        // COMPAT(2027-03-11): Older computers update only this ledger. A valid, newer legacy
        // timestamp must still fence off an older held edit.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        match serde_json::from_slice::<Value>(bytes) {
            Ok(value) if value.as_object().is_some_and(|fields| fields.values().all(Value::is_number)) => merge(&value)?,
            _ if canonical.is_some() => {},
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
    Ok(times)
}

pub(super) fn edited_times(folder: &Path) -> std::io::Result<Map<String, Value>> {
    let bytes = kuvo_store::files::read(&folder.join("bot.json"))?.ok_or(std::io::ErrorKind::NotFound)?;
    times_of(folder, &serde_json::from_slice(&bytes)?)
}

/// When a bot's job was last changed, where that's still known.
pub(super) fn job_changed(here: &BotHere) -> Option<i64> {
    let times = times_of(&here.folder, &here.described).ok()?;
    Some(last_edited(&times, "jobDetails")).filter(|at| *at > 0)
}

/// Which bot last changed a bot's job, by the name it had then: none for the person, or where that
/// isn't known.
fn job_by(here: &BotHere) -> Option<String> {
    let by = here.described.get("jobEditedBy")?;
    let times = times_of(&here.folder, &here.described).ok()?;
    // (A computer from before this keeps what was said here, and changes only the time.)
    (by["at"].as_i64() == Some(last_edited(&times, "jobDetails"))).then(|| Some(by["name"].as_str()?.to_owned()))?
}

/// Startup holds the bot's claim. Only repair divergent or expired times.
/// An edit, including a retry, always goes through the durable writer below.
pub(super) fn repair_edited(here: &BotHere) -> io::Result<()> {
    let Some(saved) = here.described.get("edited") else { return Ok(()) };
    let legacy = kuvo_store::files::read(&here.folder.join("edited.json"))?;
    let merged = merged_times(&here.described, legacy.as_deref())?;
    if saved.as_object() == Some(&merged)
        && legacy.as_deref() == Some(serde_json::to_vec(&merged)?.as_slice())
    {
        return Ok(());
    }
    project_edited(here)
}

pub(super) fn project_edited(here: &BotHere) -> io::Result<()> {
    if !here.described.contains_key("edited") { return Ok(()) }
    let mut projection = None;
    change_description(&here.folder, |now| {
        let Some(mut now) = now else { return Err(io::ErrorKind::NotFound.into()) };
        let times = Value::Object(times_of(&here.folder, &now)?);
        projection = Some(times.clone());
        if now.get("edited") == Some(&times) { return Ok(None) }
        now.insert("edited".into(), times);
        Ok(Some(now))
    }, true)?;
    let file = here.folder.join("edited.json");
    let bytes = serde_json::to_vec(&projection.expect("projected timestamps"))?;
    if kuvo_store::files::read(&file).is_ok_and(|saved| saved.as_ref() == Some(&bytes)) {
        return kuvo_store::files::sync_file_through(&file, &here.folder);
    }
    kuvo_store::files::write_atomic_through(&file, &bytes, &here.folder)
}

pub(super) fn note_edited(times: &mut Map<String, Value>, fields: &[&str], at: Option<&Map<String, Value>>) {
    let now = kuvo_store::now_ms();
    for field in fields {
        let was = times.get(*field).and_then(Value::as_f64).unwrap_or(0.0);
        let given = at.and_then(|at| at.get(*field)).and_then(Value::as_f64)
            .map_or(now as f64, |given| given.min(now as f64));
        times.insert((*field).into(), json!((was.max(given)) as i64));
    }
}

fn last_edited(times: &Map<String, Value>, field: &str) -> i64 {
    let at = |field: &str| times.get(field).and_then(Value::as_i64).unwrap_or(0);
    match field {
        "effort" => at("model").max(at("effort")),
        "jobLine" | "jobDetails" => at("job").max(at(field)),
        "job" => at("job").max(at("jobLine")).max(at("jobDetails")),
        _ => at(field),
    }
}

/// A change made as of when each field was given (`times`, by this clock), where only a submitting
/// device still allowed (`authorize`) may make it: an edit another computer held for a bot here.
#[derive(Clone, Copy)]
pub(crate) struct AsOf<'a> {
    pub times: &'a Map<String, Value>,
    pub authorize: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
}

/// An agent that changes a bot.
#[derive(Clone, Debug)]
pub(super) struct ByAgent<'a> {
    /// The bot it is, by name; none for a session.
    pub name: Option<&'a str>,
    /// With a changed job, `another_job::agreed_after`.
    pub agreed: Value,
}

/// What's said while the submitting device is being confirmed.
const CONFIRMING: &str = "Waiting to confirm the submitting device.";

impl Bots {
    /// `PATCH kuvo/bots/<id>`: a bot here changed as Edit Bot changes it.
    pub(crate) async fn change(&self, id: &str, given: Value) -> Answer {
        self.change_as_of(id, given, None).await
    }

    /// A bot here changed as Edit Bot changes it, now or `as_of` when it was given.
    pub(crate) async fn change_as_of(
        &self,
        id: &str,
        given: Value,
        as_of: Option<AsOf<'_>>,
    ) -> Answer {
        let Some(session) = BotHere::read(&self.inner.bots, id).map(|here| here.session) else {
            return no(404, BOT_GONE);
        };
        // (One at a time with what else tells it or writes in its folder: a retell as the engine starts.)
        let _one = self.one_at_a_time(&session).await;
        self.change_locked(id, given, as_of, None).await
    }

    /// The same for a job a person wrote from `jobBase`: what else changed in it since is kept too.
    /// Where both changed the same lines nothing is saved, and the answer (409) has both.
    pub(crate) async fn change_job(&self, id: &str, mut given: Value) -> Result<Value, (u16, Value)> {
        let said = |(status, message): (u16, String)| (status, json!({ "message": message }));
        let gone = || said((404, BOT_GONE.to_owned()));
        let (Some(base), Some(mine)) = (given["jobBase"].as_str(), given["jobDetails"].as_str()) else {
            return Err(said((400, "Say what the job was, and what it is now.".to_owned())));
        };
        let session = BotHere::read(&self.inner.bots, id).ok_or_else(gone)?.session;
        let _one = self.one_at_a_time(&session).await;
        let here = BotHere::read(&self.inner.bots, id).ok_or_else(gone)?;
        let now = job_checked(&here).map_err(|error| said((503, format!("The bot's job couldn't be read: {error}"))))?.details;
        let text = kuvo_protocol::bot_memory::over_job(base, mine, &now).map_err(|(theirs, yours)| {
            let by = job_by(&here);
            let mut changed = json!({ "message": format!("{} changed this job while you were editing.", by.as_deref().unwrap_or("Someone")),
                "text": now, "theirs": theirs, "yours": yours });
            if let Some(by) = by {
                changed["by"] = json!(by);
            }
            (409, changed)
        })?;
        given["jobDetails"] = json!(text);
        given["jobBase"] = json!(now);
        self.change_locked(id, given, None, None).await.map_err(said)
    }

    /// The bot under the same admission claim as deletion and a move's pause publication: held
    /// while it's reconciled and changed.
    pub(super) fn claimed(&self, id: &str) -> Result<(BotHere, kuvo_store::locks::OwnedLock), (u16, String)> {
        let claim = self.inner.run.join("bots-deleting").join(format!("{id}.lock"));
        let ownership = kuvo_store::locks::OwnedLock::acquire(&claim, std::time::Duration::from_secs(10))
            .map_err(|error| (503, error.to_string()))?;
        let here = BotHere::read(&self.inner.bots, id).ok_or_else(|| (404, BOT_GONE.to_owned()))?;
        if here.moving() || self.delete_intent(id).map_err(|error| (503, error.to_string()))?.is_some() {
            return Err((409, MOVING.to_owned()));
        }
        Ok((here, ownership))
    }

    /// Changes a bot's notes (`work`) while nothing else changes the bot.
    pub(super) async fn change_notes<T: Send + 'static>(
        &self,
        id: &str,
        work: impl FnOnce(&BotHere) -> Result<T, (u16, Value)> + Send + 'static,
    ) -> Result<T, (u16, Value)> {
        let said = |(status, message): (u16, String)| (status, json!({ "message": message }));
        let Some(session) = BotHere::read(&self.inner.bots, id).map(|here| here.session) else {
            return Err(said((404, BOT_GONE.to_owned())));
        };
        let _one = self.one_at_a_time(&session).await;
        let (here, claim) = self.claimed(id).map_err(said)?;
        let bots = self.clone();
        // (The claim goes along: the change is finished though the request goes away.)
        tokio::task::spawn_blocking(move || {
            let _claim = claim;
            let changed = work(&here)?;
            bots.changed();
            Ok(changed)
        })
        .await
        .map_err(|error| said((503, error.to_string())))?
    }

    /// Edit under the bot's existing one-at-a-time guard. `by`: the agent that changes it, none for
    /// the person.
    pub(super) async fn change_locked(&self, id: &str, given: Value, as_of: Option<AsOf<'_>>, by: Option<&ByAgent<'_>>) -> Answer {
        let authorize = as_of.and_then(|as_of| as_of.authorize);
        let allowed = || authorize.is_none_or(|authorize| authorize());
        let (mut here, _ownership) = self.claimed(id)?;
        if let Some(memory) = given.get("memory") {
            if as_of.is_some() || !given.as_object().is_some_and(|fields| fields.len() == 1) {
                return no(400, "Save a memory file separately from other changes.");
            }
            // Keep the ownership claim through publication even if the request is
            // cancelled while the blocking pool reads and syncs the file.
            let bots = self.clone();
            let edit = memory.clone();
            return tokio::task::spawn_blocking(move || {
                let _claim = _ownership;
                let file = edit["file"].clone();
                super::memory::save_file(&here, edit)?;
                bots.changed();
                Ok(json!({ "bot": bots.listed_one(&here.id), "memorySaved": file }))
            }).await.map_err(|error| (503, error.to_string()))?;
        }
        let Some(kit) = self.kit() else {
            return no(409, NO_KIT);
        };
        let Some(mut given) = given.as_object().cloned() else {
            return no(400, "That isn’t a change to a bot.");
        };
        let library = self.inner.setup.personalities();
        if library.is_none() && super::setup::custom_personality(given.get("personality").or_else(|| here.described.get("personality"))) {
            return no(503, super::setup::PERSONALITIES_UNAVAILABLE);
        }
        if here.described.contains_key("offlineJob") || ["job", "jobLine", "jobDetails"].iter().any(|field| given.contains_key(*field)) {
            super::job::reconcile_job(&here).map_err(|error| (503, error.to_string()))?;
            here = BotHere::read(&self.inner.bots, id).ok_or_else(|| (404, BOT_GONE.to_owned()))?;
            project_edited(&here).map_err(|error| (503, error.to_string()))?;
        }
        // (Compared with, and an effort set for, what it runs on now.)
        if ["model", "effort"].iter().any(|field| given.contains_key(*field))
            && let Some(engine) = self.inner.engine.bot_engine()
            && self.keep_model(&engine, &here, false).await.unwrap_or(false)
        {
            here = BotHere::read(&self.inner.bots, id).ok_or_else(|| (404, BOT_GONE.to_owned()))?;
        }
        let described = here.described.clone();
        let mut changed = described.clone();
        if given.contains_key("name") {
            let name = plain_name_of(given.get("name"));
            if name.is_empty() {
                return no(400, kuvo_protocol::bot_words::NEEDS_NAME);
            }
            changed.insert("name".into(), json!(name));
        }
        if given.contains_key("look") {
            if as_of.is_some() && let Some(base) = given["look"].get("agentBase") {
                if !self.inner.approvals.other_computers_allowed() {
                    return no(422, "This computer doesn’t take work from other computers.");
                }
                let current = super::by_agents::full_look(here.listed_look());
                let mut target = given["look"].clone();
                target.as_object_mut().unwrap().remove("agentBase");
                if current != target && !base.as_array().is_some_and(|choices| choices.contains(&current)) {
                    return no(422, "The bot’s look changed while this computer was away. Check Bot Settings.");
                }
            }
            if !kit.looks.fits(given.get("look")) {
                return no(400, "That isn’t a look a bot can have.");
            }
            changed.insert("look".into(), bot_look(&given["look"]));
            super::make::keep_extras(&mut changed, &given["look"]);
        }
        if given.contains_key("personality") {
            let wanted = &given["personality"];
            if wanted.is_null() {
                changed.remove("personality");
            } else if kit
                .personalities(library.as_deref().unwrap_or_default())
                .iter()
                .any(|each| wanted.as_str() == Some(each.id.as_str()))
            {
                changed.insert("personality".into(), wanted.clone());
            } else {
                return no(
                    400,
                    format!(
                        "There’s no personality “{}”.",
                        super::here::js_string(wanted)
                    ),
                );
            }
        }
        let mut job = None;
        if let Some(wanted) = given.get("job") {
            job = Some(given_job(wanted).map_err(|error| (400, error.to_owned()))?);
        }
        let (job_line, job_details) =
            given_job_fields(&given).map_err(|error| (400, error.to_owned()))?;
        if given.contains_key("effort") {
            let names_model = given.contains_key("model");
            let base = if names_model {
                given.get("model").cloned()
            } else {
                described.get("model").cloned()
            };
            let Some(base) = base.as_ref().and_then(bot_model) else {
                return no(
                    400,
                    if names_model {
                        "That isn’t a model.".to_owned()
                    } else {
                        format!("{} has no model to set an effort for.", here.name())
                    },
                );
            };
            let variant = self.effort_of(&base, &given["effort"]).await?;
            let mut model = json!({"id": base["id"], "providerID": base["providerID"]});
            if let Some(variant) = variant {
                model["variant"] = json!(variant);
            }
            given.insert("model".into(), model);
        }
        if given.contains_key("model") {
            let Some(model) = given.get("model").and_then(bot_model) else {
                return no(400, "That isn’t a model.");
            };
            if !same_model(Some(&model), described.get("model"))
                && self.inner.engine.bot_engine().is_none()
            {
                return no(503, AGENTS_DOWN);
            }
            changed.insert("model".into(), model);
        }
        let mut limits_changed = false;
        let names_allowed = given
            .get("work")
            .and_then(Value::as_object)
            .is_some_and(|work| work.contains_key("allowed"));
        if let Some(wanted) = given.get("work") {
            if !wanted.is_null() && !wanted.is_object() {
                return no(400, "That isn’t a bot’s work settings.");
            }
            let empty = Map::new();
            let asked = wanted.as_object().unwrap_or(&empty);
            let before = described
                .get("work")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut work = before.clone();
            if asked.contains_key("limits") || !asked.contains_key("allowed") {
                match limits_from(asked.get("limits")) {
                    Some(limits) => {
                        work.insert("limits".into(), Value::Object(limits));
                    }
                    None => {
                        work.remove("limits");
                    }
                }
            }
            if let Some(allowed) = asked.get("allowed") {
                let allowed: Vec<&str> = WORK_ACTIONS
                    .iter()
                    .copied()
                    .filter(|action| {
                        allowed
                            .as_array()
                            .is_some_and(|list| list.iter().any(|each| each == action))
                    })
                    .collect();
                if allowed.is_empty() {
                    work.remove("allowed");
                } else {
                    work.insert("allowed".into(), json!(allowed));
                }
            }
            limits_changed =
                serde_json::to_string(&work).ok() != serde_json::to_string(&before).ok();
            if work.is_empty() {
                changed.remove("work");
            } else {
                changed.insert("work".into(), Value::Object(work));
            }
        }
        let job_snapshot = if job.is_some() || job_line.is_some() || job_details.is_some() {
            Some(super::job::committed_job(&here).map_err(|error| (503, format!("The bot's job couldn't be read: {error}")))?)
        } else { None };
        // (An agent wrote its file directly since it was compared.)
        if let (Some(base), Some(snapshot)) = (given.get("jobBase").and_then(Value::as_str), &job_snapshot) && snapshot.details != base {
            return no(409, "The job just changed. Save again.");
        }
        let saved_here = here.clone();
        let folder = here.folder.clone();
        let fields: Vec<&str> = EDITED_FIELDS.iter().copied().filter(|field| given.contains_key(*field)).collect();
        let save = |changed: &Map<String, Value>| {
            let mut saved = None;
            change_description(
                &folder,
                |now| {
                    if !allowed() {
                        return Err(std::io::Error::other(CONFIRMING));
                    }
                    let current = now.as_ref().ok_or(std::io::ErrorKind::NotFound)?;
                    if let Some(snapshot) = &job_snapshot {
                        let mut current_here = saved_here.clone();
                        current_here.described = current.clone();
                        if job_checked(&current_here)? != *snapshot {
                            return Err(io::Error::other("The bot's job changed meanwhile. Try again."));
                        }
                    }
                    let mut times = times_of(&folder, current)?;
                    if let Some(as_of) = as_of
                        && fields.iter().any(|field| as_of.times.get(*field).and_then(Value::as_i64)
                            .is_some_and(|at| at <= last_edited(&times, field)))
                    {
                        return Err(std::io::Error::other("The bot was changed meanwhile. Try again."));
                    }
                    note_edited(&mut times, &fields, as_of.map(|as_of| as_of.times));
                    let mut next = keep_allowed(onto(now.clone(), &described, changed), now.as_ref(), names_allowed);
                    if fields.iter().any(|field| matches!(*field, "job" | "jobDetails")) {
                        match by.map(|by| &by.agreed) {
                            Some(agreed) => next.insert(super::another_job::AGREED.into(), agreed.clone()),
                            None => next.remove(super::another_job::AGREED),
                        };
                        match by.and_then(|by| by.name) {
                            Some(name) => next.insert("jobEditedBy".into(), json!({ "name": name, "at": last_edited(&times, "jobDetails") })),
                            None => next.remove("jobEditedBy"),
                        };
                    }
                    next.insert("edited".into(), Value::Object(times));
                    saved = Some(next.clone());
                    Ok(Some(next))
                },
                false,
            )
            .and_then(|()| {
                let saved = saved.expect("saved");
                kuvo_store::files::write_atomic_through(&folder.join("edited.json"),
                    &serde_json::to_vec(&saved["edited"])?, &folder)?;
                Ok(saved)
            })
        };
        // Only its work's settings changed: its description kept, nothing to tell it.
        if limits_changed && given.keys().all(|key| key == "work") {
            if let Err(error) = save(&changed) {
                return no(503, format!("The bot couldn’t be changed: {error}"));
            }
            self.changed();
            crate::work::Records::new(&self.inner.run).note_changed(id);
            return Ok(json!({ "bot": self.listed_one(id) }));
        }
        let Some(engine) = self.inner.engine.bot_engine() else {
            return no(503, AGENTS_DOWN);
        };
        // COMPAT(2027-03-11): (Its approval kept first, for one from before there were approvals: what's said to it
        // next is the last its conversation hears of this change.)
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        self.inner
            .conversations
            .settle_session(&engine, &here.session)
            .await;
        let renamed = changed.get("name") != described.get("name");
        let was = job_snapshot.clone().unwrap_or_default();
        if job_line.is_some() || job_details.is_some() {
            let mut whole = job.clone().unwrap_or_else(|| was.clone());
            if let Some(line) = job_line {
                whole.line = line;
            }
            if let Some(details) = job_details {
                whole.details = details;
            }
            job = Some(whole);
        }
        // Even an identical repeated edit may be finishing a previous commit
        // whose projection or conversation update was interrupted.
        let new_job = job.is_some() || described.get("jobPending") == Some(&Value::Bool(true));
        let personality_changed = changed.get("personality") != described.get("personality");
        let retold = renamed || personality_changed || new_job;
        let switched = !same_model(changed.get("model"), described.get("model"));
        let looks = ["color", "shape", "face"].iter().any(|part| {
            changed.get("look").and_then(|look| look.get(part))
                != described.get("look").and_then(|look| look.get(part))
        }) || ["material", "paint"].iter().any(|part| changed.get(*part) != described.get(*part));
        if retold || switched || looks || limits_changed {
            if renamed || switched || looks || personality_changed {
                changed.insert("updated".into(), json!(stamp()));
            }
            if !allowed() {
                return no(503, CONFIRMING);
            }
            if let Some(job) = job.as_ref() {
                set_job(&mut changed, job);
                changed.insert("jobPending".into(), json!(true));
            }
            match save(&changed) {
                Ok(saved) => here.described = saved,
                Err(error) => return no(503, format!("The bot couldn’t be changed: {error}")),
            }
            // Its conversation hears of a new name, personality or model, once its details are
            // saved, whatever becomes of the request.
            if renamed {
                let name = changed["name"].as_str().unwrap_or_default();
                engine.rename(&here.session, name).await;
            }
            if switched && let Some(model) = changed.get("model") {
                engine.select_model(&here.session, model).await;
            }
            if retold {
                if new_job {
                    super::job::project_saved_job(&here.folder).map_err(|error| (503, error.to_string()))?;
                    here = BotHere::read(&self.inner.bots, id).ok_or_else(|| (404, BOT_GONE.to_owned()))?;
                }
                let text = self.told_now(&kit, &here, &here.described).map_err(|error| (503, error.to_string()))?;
                let already = reach::told_there(&engine, &here.session).await
                    .is_some_and(|there| there.as_deref() == Some(text.as_str()));
                if (new_job || !already) && !Self::tell_bot(&engine, &here, &here.session, &text).await {
                    return no(503, "The job was kept, but its conversation couldn't be updated yet. Try again.");
                }
                if new_job {
                    settle_job(&here).map_err(|error| (503, error.to_string()))?;
                }
            }
            self.changed();
            if limits_changed {
                crate::work::Records::new(&self.inner.run).note_changed(id);
            }
        }
        if !(retold || switched || looks || limits_changed) && !fields.is_empty() {
            if let Err(error) = save(&changed) {
                return no(503, format!("The bot couldn’t be changed: {error}"));
            }
        }
        Ok(json!({ "bot": self.listed_one(id) }))
    }

    /// The effort `given` names for `model`, as its variant: none for null or "" (the model's own).
    /// (New Bot's too: a bot is made at one of its model's own efforts.)
    pub(super) async fn effort_of(
        &self,
        model: &Value,
        given: &Value,
    ) -> Result<Option<String>, (u16, String)> {
        let effort = match given {
            Value::Null => return Ok(None),
            Value::String(text) if text.is_empty() => return Ok(None),
            Value::String(text) => text.clone(),
            _ => return no(400, "That isn’t an effort.").map(|_| None),
        };
        let here = self.here();
        let id = model["id"].as_str().unwrap_or_default();
        let models = reach::usable_models_with(&self.inner.engine.work_engine(), model).await;
        let Some(listed) = reach::model_named(model, &models) else {
            if models.is_empty() {
                return no(
                    503,
                    format!(
                        "The efforts of {id} can’t be read on {here} now. Try again in a moment."
                    ),
                )
                .map(|_| None);
            }
            return no(422, format!("{id} can’t be used on {here} now, so its effort can’t be set: sign in to it in Settings › Accounts, or choose another model.")).map(|_| None);
        };
        if listed.efforts.is_empty() {
            return no(
                400,
                format!("{} has no efforts to choose from.", listed.name),
            )
            .map(|_| None);
        }
        if !listed.efforts.contains(&effort) {
            return no(
                400,
                format!(
                    "{} has no “{effort}” effort: its efforts are {}.",
                    listed.name,
                    listed.efforts.join(", ")
                ),
            )
            .map(|_| None);
        }
        Ok(Some(effort))
    }

    fn intent_file(&self, id: &str) -> PathBuf {
        self.inner.run.join("bots-deleting").join(format!("{id}.json"))
    }

    fn delete_intent(&self, id: &str) -> io::Result<Option<DeleteIntent>> {
        if !super::here::bot_id(id) { return Err(io::ErrorKind::InvalidInput.into()) }
        let file = self.intent_file(id);
        let Some(intent) = DeleteIntent::read(&file, id)? else { return Ok(None) };
        kuvo_store::files::sync_file_through(&file, &self.inner.home)?;
        Ok(Some(intent))
    }

    fn keep_delete(&self, intent: &DeleteIntent) -> io::Result<()> {
        if !intent.valid(&intent.id) { return Err(io::ErrorKind::InvalidData.into()) }
        kuvo_store::files::write_atomic_through(&self.intent_file(&intent.id),
            &serde_json::to_vec(intent)?, &self.inner.home)
    }

    /// DELETE: the deletion obligation is committed before moving anything
    /// or touching the conversation. An interrupted deletion resumes from it.
    pub(super) async fn delete(&self, id: &str) -> Answer {
        self.delete_named(id, None).await
    }

    pub(super) async fn delete_named(&self, id: &str, approved: Option<&str>) -> Answer {
        self.delete_checked(id, approved, false).await
    }

    /// Undo on the line that created a bot. It says the first chat and
    /// wake-ups go with it. Further work needs the normal Delete card.
    pub(crate) async fn undo_creation(&self, id: &str, name: &str) -> Answer {
        self.delete_checked(id, Some(name), true).await
    }

    pub(crate) async fn needs_delete_card(&self, here: &BotHere) -> bool {
        let Some(source) = self.inner.engine.agent_source() else { return true };
        let session = &here.session;
        let first = format!("msg_{}begin", here.id.trim_start_matches("bot_"));
        if self.inner.engine.running_sessions().contains(session)
            || !matches!(times_of(&here.folder, &here.described), Ok(times) if times.is_empty())
            || !matches!(self.inner.engine.owner_queue(session).await,
                Ok(queue) if queue["held"].as_array().is_some_and(Vec::is_empty)
                    && queue.get("waiting").is_none_or(|rows| rows.as_array().is_some_and(Vec::is_empty)))
        {
            return true;
        }
        let Ok(rows) = source.recent(session, 32).await else { return true };
        let Ok(Some(line)) = source.line(session).await else { return true };
        // Only the automatic first prompt. Work, a second message
        // (including a queued one) or missing history all ask.
        let begun = rows.iter().any(|row| row["type"] == "user" && row["id"] == first);
        !begun || rows.len() == 32 || rows.iter().any(|row| match row["type"].as_str() {
            Some("user") => row["id"] != first,
            Some("idle" | "model-switched" | "agent-switched") => false,
            Some("assistant") => row["content"].as_array().is_none_or(|parts| !parts.is_empty()),
            _ => true,
        }) || line.iter().any(|row| row["id"] != first)
    }

    async fn delete_checked(&self, id: &str, approved: Option<&str>, created: bool) -> Answer {
        let saved = self.delete_intent(id).map_err(|error| (503, error.to_string()))?;
        // A 404 completes a held delete on the sending computer. An unreadable
        // bot is still here, so keep the request pending until it can be read.
        let read = || BotHere::read_any(&self.inner.bots, id).ok_or_else(|| {
            match self.inner.bots.join(id).try_exists() {
                Ok(false) => (404, BOT_GONE.to_owned()),
                _ => (503, "The bot can't be read. Try again in a moment.".to_owned()),
            }
        });
        let session = match &saved {
            Some(intent) => intent.session.clone(),
            None => read()?.session,
        };
        let _one = self.one_at_a_time(if session.is_empty() { id } else { &session }).await;
        // The mover uses the same lock to publish its paused marker. Either
        // the move owns the bot, or deletion does, never both.
        let claim = self.inner.run.join("bots-deleting").join(format!("{id}.lock"));
        let ownership = kuvo_store::locks::OwnedLock::acquire(&claim, std::time::Duration::from_secs(10))
            .map_err(|error| (503, error.to_string()))?;
        let intent = match self.delete_intent(id).map_err(|error| (503, error.to_string()))? {
            Some(intent) if intent.retired && self.inner.bots.join(id).try_exists().map_err(|error| (503, error.to_string()))? => {
                kuvo_store::files::remove_file_synced(&self.intent_file(id)).map_err(|error| (503, error.to_string()))?;
                return no(409, "The bot was restored. Try deleting it again.");
            }
            Some(intent) => intent,
            None => {
                let here = read()?;
                if let Some(moving) = self.deleting_while_moving(id) { return no(409, moving); }
                if here.session != session { return no(409, "The bot changed meanwhile."); }
                if approved.is_some_and(|name| name != here.listed_name()) {
                    return no(409, "This bot was renamed. Check its new name on the card before deleting it.");
                }
                if created && self.needs_delete_card(&here).await {
                    return no(409, "This bot has more work now. Press Undo again to see what deleting it would remove.");
                }
                // The backup folder name uses the local calendar and time zone.
                let when = jiff::Zoned::now().strftime("%Y%m%d-%H%M%S").to_string();
                let base = format!("{when}-{}", std::process::id());
                let mut trash = base.clone();
                let mut number = 0;
                while self.inner.home.join("trash").join(&trash).join(id).try_exists()
                    .map_err(|error| (503, error.to_string()))?
                {
                    number += 1;
                    trash = format!("{base}-{number}");
                }
                let intent = DeleteIntent {
                    id: id.into(), session: here.session.clone(), trash, retired: false, groups: false,
                    conversation: !here.session.is_empty(),
                };
                // As for Cancel, let any delivery already in progress finish.
                // The next round will see the intent even if moving to trash fails.
                let _sent = self.inner.wakes.sent().await.map_err(|not| (503, not.words.unwrap_or_default()))?;
                // Its wake-ups go to the trash with it, so they're to be known. (Older files that
                // can't be read are in its folder, and go with that.)
                self.inner.wakes.places().read(|_| Ok(()))
                    .map_err(|error| (503, format!("The bot can't be deleted now, as its wake-ups can't be read: {error}")))?;
                if super::primary::is_primary(id) {
                    self.seal_primary(id).map_err(|error| (503, error.to_string()))?;
                }
                self.keep_delete(&intent).map_err(|error| (503, error.to_string()))?;
                self.changed();
                intent
            }
        };
        drop(ownership);
        self.finish_delete(intent).await.map_err(|error| (503, format!("The bot couldn't be deleted: {error}")))?;
        self.changed();
        Ok(json!({}))
    }

    /// The wake-ups and watches of `id`, it or its conversation, go to the trash with it.
    fn retire_schedule(&self, intent: &DeleteIntent, id: &str) -> io::Result<()> {
        let folder = self.inner.home.join("trash").join(&intent.trash).join(id);
        self.inner.wakes.places().retire(id, &folder).map_err(io::Error::other)
    }

    async fn finish_delete(&self, mut intent: DeleteIntent) -> io::Result<()> {
        let files = &self.inner;
        let source = files.bots.join(&intent.id);
        let destination = files.home.join("trash").join(&intent.trash).join(&intent.id);
        if !intent.retired {
            if source.try_exists()? {
                let here = BotHere::read_any(&files.bots, &intent.id)
                    .ok_or_else(|| io::Error::other("The bot can't be read"))?;
                if here.session != intent.session || here.moving() || destination.try_exists()? {
                    return Err(io::Error::other("The bot's saved deletion no longer matches its folder"));
                }
                if !intent.session.is_empty() { self.retire_schedule(&intent, &intent.session)?; }
                if !files.is_mac { self.note_deleted(&intent.id)?; }
                let trash = destination.parent().ok_or(io::ErrorKind::InvalidInput)?;
                kuvo_store::files::create_private_dirs(trash)?;
                kuvo_store::files::sync_folder_through(trash, &files.home)?;
                let moved = move_folder(&source, &destination).await;
                if cfg!(windows) && moved.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied)
                    && source.try_exists()?
                {
                    // The held process is closed only after the durable deletion
                    // claim, so a restart can complete the directory move.
                    if !intent.session.is_empty() {
                        self.inner.engine.work_engine().delete_agent_session(&intent.session).await;
                    }
                    move_folder(&source, &destination).await?;
                } else { moved?; }
            } else if !destination.try_exists()? {
                return Err(io::Error::other("The bot and its intended trash folder are both missing"));
            }
            self.retire_schedule(&intent, &intent.id)?;
            kuvo_store::files::sync_folder_through(destination.parent().unwrap(), &files.home)?;
            kuvo_store::files::sync_folder_through(&files.bots, &files.home)?;
            intent.retired = true;
            self.keep_delete(&intent)?;
        }
        if source.try_exists()? {
            // A later restore or move brought it back. Its conversation now belongs to it.
            return kuvo_store::files::remove_file_synced(&self.intent_file(&intent.id));
        }
        if let Some(vault) = files.vault.get() {
            vault.withdraw_bot(&intent.id).map_err(io::Error::other)?;
        }
        if let Some(proposals) = files.proposals.get() {
            proposals.forget_bot(&intent.id);
        }
        let mut left = json!({"id": intent.id, "session": intent.session,
            "groups": false, "conversation": intent.conversation});
        let still = self.leave_behind(&mut left).await;
        intent.groups = false;
        intent.conversation = left["conversation"] == true;
        if still { self.keep_delete(&intent) }
        else { kuvo_store::files::remove_file_synced(&self.intent_file(&intent.id)) }
    }

    /// A deleted bot's conversation is gone as far as it can be now.
    /// Whether anything is still left.
    async fn leave_behind(&self, left: &mut Value) -> bool {
        left["groups"] = json!(false);
        let session = left["session"].as_str().unwrap_or_default().to_owned();
        if left["conversation"] == true {
            let engine = self.inner.engine.work_engine();
            let gone = engine.delete_agent_session(&session).await;
            left["conversation"] = json!(!gone);
        }
        left["conversation"] == true
    }

    fn left_file(&self) -> std::path::PathBuf {
        self.inner.run.join("bots-left.json")
    }

    fn bots_left(&self) -> io::Result<Vec<Value>> {
        let Some(bytes) = kuvo_store::files::read(&self.left_file())? else { return Ok(Vec::new()) };
        let kept: Value = serde_json::from_slice(&bytes)?;
        let rows = kept["left"].as_array().ok_or(io::ErrorKind::InvalidData)?;
        if rows.iter().any(|each| !each["id"].as_str().is_some_and(super::here::bot_id)
            || !each["session"].is_string()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(rows.clone())
    }

    fn note_left(&self, id: &str, left: Option<&Value>) -> io::Result<()> {
        let _lock = kuvo_store::locks::OwnedLock::acquire(&self.inner.run.join(".bots-left.lock"), std::time::Duration::from_secs(10))?;
        let mut bots: Vec<Value> = self.bots_left()?.into_iter().filter(|each| each["id"] != id).collect();
        bots.extend(left.cloned());
        let file = self.left_file();
        if bots.is_empty() { return kuvo_store::files::remove_file_synced(&file) }
        kuvo_store::files::write_atomic_through(&file, &serde_json::to_vec(&json!({"left":bots}))?, &self.inner.home)
    }

    /// Complete durable intents, then the prior version's cleanup records.
    pub async fn finish_deletes(&self) {
        let folder = self.inner.run.join("bots-deleting");
        match kuvo_store::files::list_checked(&folder) {
            Ok(names) => for name in names {
                let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json"))
                    .filter(|id| super::here::bot_id(id)) else { continue };
                let result = match self.delete_intent(id) {
                    Ok(Some(intent)) => {
                        let _one = self.one_at_a_time(if intent.session.is_empty() { id } else { &intent.session }).await;
                        match self.delete_intent(id) {
                            Ok(Some(current)) => self.finish_delete(current).await,
                            Ok(None) => Ok(()),
                            Err(error) => Err(error),
                        }
                    }
                    Ok(None) => Ok(()),
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    eprintln!("Kuvo could not finish deleting {id}: {error}");
                }
            },
            Err(error) => eprintln!("Kuvo could not read bot deletion intents: {error}"),
        }
        let left = match self.bots_left() {
            Ok(left) => left,
            Err(error) => { eprintln!("Kuvo could not read older bot cleanup: {error}"); return; }
        };
        for mut left in left {
            let id = left["id"].as_str().unwrap_or_default().to_owned();
            let exists = match self.inner.bots.join(&id).try_exists() {
                Ok(exists) => exists,
                Err(error) => { eprintln!("Kuvo could not read bot {id}: {error}"); continue; }
            };
            if exists {
                if let Err(error) = self.note_left(&id, None) {
                    eprintln!("Kuvo could not retire a bot cleanup: {error}");
                }
                continue;
            }
            let before = left.clone();
            let still = self.leave_behind(&mut left).await;
            let after = still.then_some(left);
            if after.as_ref() != Some(&before) && let Err(error) = self.note_left(&id, after.as_ref()) {
                eprintln!("Kuvo could not keep a bot cleanup: {error}");
            }
        }
    }

    // COMPAT(beta.1 deleted-bots): [review 2027-03-11] `bots/deleted.json`, for a Mac of 0.8.0-beta.1 or earlier.
    // Goes on the user's word, once no Mac from before 1.0 connects.
    fn note_deleted(&self, id: &str) -> std::io::Result<()> {
        let file = self.inner.bots.join("deleted.json");
        let _lock = kuvo_store::locks::OwnedLock::acquire(&self.inner.bots.join(".deleted.lock"), std::time::Duration::from_secs(10))?;
        let kept: Value = match kuvo_store::files::read(&file)? {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => json!({"deleted":[]}),
        };
        let rows = kept["deleted"].as_array().ok_or(io::ErrorKind::InvalidData)?;
        if rows.iter().any(|row| !row.is_string()) { return Err(io::ErrorKind::InvalidData.into()); }
        let mut deleted = vec![json!(id)];
        deleted.extend(rows.iter().filter(|each| *each != id).cloned());
        deleted.truncate(500);
        kuvo_store::files::write_atomic_through(&file, &serde_json::to_vec(&json!({"deleted":deleted}))?, &self.inner.home)
    }
}
