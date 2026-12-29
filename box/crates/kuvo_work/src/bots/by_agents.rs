//! The bots here as agents' tools reach them (`bot_read`, `bot_propose`, `bot_change`,
//! `bot_delete`), from this computer or another (`kuvo_peers::calls::Tool::Bots`): one read, a new
//! one planned and later made, one changed at once and changed back. The conversation checks
//! the person's words before direct creation. Other creations and deletions use cards.

use kuvo_engine::folded;
use kuvo_peers::directory::FLAT;
use kuvo_protocol::{bot_look, bot_words};
use serde_json::{Map, Value, json};

use super::{
    BOT_GONE, Bots, another_job, edit::{self, ByAgent},
    here::{BotHere, MOVING, bot_id, plain_name_of},
    import::words::schedule,
    job::{Job, first_message_of, given_job, trimmed},
    make::{MadeAs, Setup, new_id, pick, typed_job},
    primary, reach,
};
use crate::wakes::{
    changes, clock,
    listing::Detail,
};

type Told = Result<Value, (u16, String)>;

const MOST_WAKES: usize = 10;
const UNREAD: &str = "Its wake-ups can’t be read right now. Try again in a moment.";

fn no<T>(status: u16, words: impl Into<String>) -> Result<T, (u16, String)> {
    Err((status, words.into()))
}

fn text<'a>(args: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    args.get(field).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty())
}

/// A bot as agents may change it.
struct State {
    here: BotHere,
    fields: Map<String, Value>,
}

fn color_word(look: &Value) -> Option<&str> {
    Some(bot_look::meant(look["color"].as_str()?, look["paint"].as_str()))
}

/// Normalize both partial tool inputs and complete looks from listings, including
/// a graphite from an earlier computer with no paint beside it.
fn told_look(mut look: Value) -> Value {
    if let Some(word) = color_word(&look) {
        let (color, paint) = bot_look::told(word);
        let (color, paint) = (json!(color), paint.map(Value::from));
        look["color"] = color;
        if let Some(paint) = paint {
            look["paint"] = paint;
        } else {
            look.as_object_mut().unwrap().remove("paint");
        }
    }
    look
}

/// Undo must name flat explicitly. An omitted material means "leave it alone".
pub(super) fn full_look(mut look: Value) -> Value {
    if look.is_object() && look.get("material").is_none() {
        look["material"] = json!(FLAT);
    }
    told_look(look)
}

/// A patch already uses the wire form. Color and paint are a single choice.
fn apply_look(look: &mut Value, given: &Value) {
    if given.get("color").is_some() {
        look.as_object_mut().unwrap().remove("paint");
        if let Some(paint) = given.get("paint") { look["paint"] = paint.clone(); }
    }
    for part in ["color", "shape", "face", "material"] {
        if let Some(value) = given.get(part) { look[part] = value.clone(); }
    }
}

fn look_words(look: &Value) -> String {
    [color_word(look), look["shape"].as_str(), look["face"].as_str(), look["material"].as_str()]
        .map(|word| word.unwrap_or("unknown")).join(", ")
}

impl Bots {
    /// What one of the tools does here (`do`), for an agent on any of the person's computers.
    pub(crate) async fn for_agent(&self, args: &Map<String, Value>) -> Told {
        match text(args, "do") {
            Some("read") => self.read_for_agent(text(args, "bot").unwrap_or_default()).await,
            Some("plan") => self.plan(args).await,
            Some("make") => self.make_planned(&args["plan"]).await,
            Some("change") => self.change_by_agent(text(args, "bot").unwrap_or_default(), args, true).await,
            Some("replace") => self.replace_by_person(args).await,
            Some("undo") => self.undo_by_person(args).await,
            Some("delete") => {
                let Some(id) = text(args, "bot").filter(|id| bot_id(id)) else { return no(400, BOT_GONE) };
                let Some(name) = args.get("name").and_then(Value::as_str) else { return no(400, "Missing approved name.") };
                if let Some(why) = self.deleting_while_moving(id) { return no(409, why); }
                if self.lives_elsewhere(id) { return no(409, "The bot moved. Check its computer and try again."); }
                self.delete_named(id, Some(name)).await
            }
            _ => no(400, "This computer can't do that yet."),
        }
    }

    fn state_of(&self, id: &str) -> Result<State, (u16, String)> {
        let here = BotHere::read(&self.inner.bots, id)
            .filter(|here| matches!(edit::deleting(&here.folder), Ok(false)))
            .ok_or((404, BOT_GONE.to_owned()))?;
        if here.moving() {
            return no(409, MOVING);
        }
        let job = super::job::job_of(&here, false);
        let mut fields = Map::new();
        fields.insert("name".into(), json!(here.listed_name()));
        fields.insert("look".into(), full_look(here.listed_look()));
        fields.insert("job".into(), job_value(id, &job));
        fields.insert("personality".into(), here.described.get("personality").cloned().unwrap_or_default());
        fields.insert("model".into(), here.described.get("model").cloned().unwrap_or_default());
        fields.insert("paused".into(), json!(self.inner.wakes.listing(id, Detail::Line).ok_or((503, UNREAD.to_owned()))?.paused));
        Ok(State { here, fields })
    }

    /// One of a bot's fields as an agent's change to it is kept, for whether its Undo still holds.
    pub(crate) fn field_for_agent(&self, id: &str, field: &str) -> Option<Value> {
        self.state_of(id).ok()?.fields.remove(field)
    }

    /// The owner keeps both jobs before the write. The other computer
    /// needs only this bot's identity and the receipt for Undo.
    pub(crate) fn requested_job(&self, id: &str, job: &Value) -> Told {
        let state = self.state_of(id)?;
        let job = if job.is_object() {
            given_job(job).map_err(|why| (400, why.to_owned()))?
        } else {
            job_from(job.as_str().unwrap_or_default())?
        };
        let now = job_value(id, &whole(id, job));
        if state.fields["job"] == now { return no(409, "That job is already in place."); }
        Ok(json!({ "bot": id, "name": state.here.listed_name(), "was": state.fields["job"], "now": now }))
    }

    /// The personalities by id and name.
    fn personality_names(&self) -> Vec<(String, String)> {
        let library = self.inner.setup.personalities().unwrap_or_default();
        self.kit().map(|kit| kit.personalities(&library)).unwrap_or_default().into_iter().map(|each| (each.id, each.name)).collect()
    }

    fn personality_named(&self, wanted: &str) -> Result<(String, String), (u16, String)> {
        let all = self.personality_names();
        all.iter().find(|(id, name)| id == wanted || folded(name) == folded(wanted)).cloned().ok_or_else(|| {
            let names: Vec<&str> = all.iter().map(|(_, name)| name.as_str()).collect();
            (400, format!("There's no personality {wanted}. There are: {}.", names.join(", ")))
        })
    }

    async fn models(&self) -> Vec<reach::Usable> {
        reach::usable_models(&self.inner.engine.work_engine()).await
    }

    /// `provider/model` and an effort as a bot keeps them, where they run here.
    async fn model_given(&self, wanted: &str, effort: Option<&str>) -> Told {
        let models = reach::usable_models_with(&self.inner.engine.work_engine(), &json!(wanted)).await;
        let found = wanted.split_once('/')
            .and_then(|(provider, id)| reach::model_named(&json!({ "providerID": provider, "id": id }), &models));
        let Some(found) = found else {
            return no(400, format!("{wanted} doesn't run on {}. Use provider/model from list_models.", self.inner.computer));
        };
        let mut model = json!({ "id": found.id, "providerID": found.provider });
        if let Some(effort) = effort
            && let Some(variant) = self.effort_of(&model, &json!(effort)).await?
        {
            model["variant"] = json!(variant);
        }
        Ok(model)
    }

    async fn model_words(&self, model: &Value) -> String {
        match reach::model_named(model, &self.models().await) {
            Some(named) => bot_words::model(&named.name, model["variant"].as_str(), !named.efforts.is_empty()),
            None => model["id"].as_str().unwrap_or(bot_words::NO_MODEL).to_owned(),
        }
    }

    pub(crate) fn look_for_agent(&self, look: &Value) -> String {
        let choices = self.kit().map(|kit| kit.looks.options()).unwrap_or_else(|| super::kit::NO_KIT.into());
        format!("look: {}\nChoices for look:\n{choices}\n", look_words(&full_look(look.clone())))
    }

    /// Validate at the tool boundary, before planning, saving or asking a peer.
    pub(crate) fn prepare_look(&self, args: &mut Map<String, Value>) -> Result<(), String> {
        if let Some(look) = args.get_mut("look") {
            *look = told_look(self.kit().ok_or(super::kit::NO_KIT)?.looks.agent_parts(look)?);
        }
        Ok(())
    }

    fn changed_look(&self, mut look: Value, given: &Value) -> Told {
        let Some(kit) = self.kit() else { return no(409, super::kit::NO_KIT) };
        if !kit.looks.fits(Some(&look)) {
            return no(409, "Kuvo couldn’t read the current look. Check Bot Settings.");
        }
        apply_look(&mut look, given);
        if !kit.looks.fits(Some(&look)) { return no(400, kit.looks.options()); }
        Ok(look)
    }

    /// The same single field and Undo as a live edit, based on the last
    /// advertised look plus any edits already waiting here.
    pub(crate) async fn wait_for_look(&self, row: &Value, given: &Value, undo: bool) -> Told {
        let (was, now) = if undo {
            (given["now"]["look"].clone(), given["was"]["look"].clone())
        } else {
            let was = full_look(row["look"].clone());
            let now = self.changed_look(was.clone(), given)?;
            (was, now)
        };
        if now == was { return no(400, "That’s its look already. Nothing changed."); }
        let (Some(bot), Some(owner)) = (row["id"].as_str(), row["box"].as_str()) else {
            return no(409, "Kuvo couldn’t check where the bot lives.");
        };
        let (_, held) = self.hold_look(bot, owner, &was, &now, undo).await?;
        Ok(json!({
            "warning":held["warning"], "name":row["name"], "waiting":true, "was":{"look":was}, "now":{"look":now},
            "changes":[self.change_words("look", &was, &now).await]
        }))
    }

    async fn read_for_agent(&self, id: &str) -> Told {
        let State { here, fields } = self.state_of(id)?;
        let listing = self.inner.wakes.listing(id, Detail::Line).ok_or((503, UNREAD.to_owned()))?;
        let model = match &fields["model"] {
            Value::Null => bot_words::NO_MODEL.to_owned(),
            model => {
                let named = format!("{}/{}", model["providerID"].as_str().unwrap_or_default(), model["id"].as_str().unwrap_or_default());
                format!("{named} ({})", self.model_words(model).await)
            }
        };
        let wanted = fields["personality"].as_str().unwrap_or_default();
        let personality = self.personality_names().into_iter().find(|(id, _)| id == wanted).map_or_else(|| "none".to_owned(), |(_, name)| name);
        let mut told = format!("name: {}\npersonality: {personality}\nmodel: {model}\n", here.listed_name());
        told.push_str(&self.look_for_agent(&fields["look"]));
        if listing.paused {
            told.push_str("paused: its wake-ups wait\n");
        }
        let zone = self.zone_here();
        for wake in &listing.wakes {
            // (The listing leaves out the time of day a repeat keeps.)
            let when = wake.every.as_deref().map_or_else(|| "Once".to_owned(), |every| schedule(&clock::kept(&zone, wake.due as i64, every)));
            let what = if wake.summary.is_empty() { &wake.note } else { &wake.summary };
            told.push_str(&format!("wake-up: {when}: {what}\n"));
        }
        if !listing.watches.is_empty() {
            told.push_str(&format!("watches: {}\n", listing.watches.len()));
        }
        let (line, details) = (fields["job"]["line"].as_str().unwrap_or_default(), fields["job"]["details"].as_str().unwrap_or_default());
        told.push_str(&if primary::is_primary(id) {
            let added = if details.is_empty() { "nothing yet" } else { details };
            format!("\nrole, which Kuvo gives it and nothing changes: {line}\njob, what the user wants of it on top of that: {added}")
        } else {
            format!("\njob: {}", if details.is_empty() { line } else { details })
        });
        Ok(json!({ "text": told }))
    }

    /// A new bot as it would be made here, whole: what its card shows, and what Create makes.
    /// `id` and `look` are the ones an earlier proposal of it had.
    async fn plan(&self, args: &Map<String, Value>) -> Told {
        let Some(kit) = self.kit() else { return no(409, super::kit::NO_KIT) };
        let name = plain_name_of(args.get("name"));
        if name.is_empty() {
            return no(400, bot_words::NEEDS_NAME);
        }
        let Some(job) = text(args, "job") else {
            return no(400, "Give its whole job: what it does, when, and any limit the user gave.");
        };
        let job = job_from(job)?;
        let mut plan = json!({ "id": new_id(), "name": name, "job": { "line": job.line, "details": job.details } });
        if let Some(id) = text(args, "id").filter(|id| bot_id(id)) {
            plan["id"] = json!(id);
        }
        let mut look = args.get("previousLook").cloned().unwrap_or_else(|| json!({
            "color": pick(&kit.looks.given_colors()), "shape": pick(&kit.looks.shapes), "face": pick(&kit.looks.faces)
        }));
        if !look.is_object() { return no(400, "Kuvo couldn’t read the earlier look."); }
        if let Some(given) = args.get("look") {
            apply_look(&mut look, given);
        }
        if !kit.looks.fits(Some(&look)) {
            return no(400, format!("Choose a look.\n{}", kit.looks.options()));
        }
        plan["look"] = told_look(look);
        if let Some(wanted) = text(args, "personality") {
            let (id, name) = self.personality_named(wanted)?;
            plan["personality"] = json!(id);
            plan["personalityWords"] = json!(name);
        }
        if let Some(wanted) = text(args, "project") {
            let Some((directory, name)) = kuvo_engine::project_named(&self.inner.home, wanted)
                .map_err(|why| (400, why))? else {
                return no(400, format!("There's no project {wanted} on {}. list_projects lists them.", self.inner.computer));
            };
            plan["project"] = json!(directory);
            plan["projectWords"] = json!(name);
        }
        let effort = text(args, "effort");
        let model = match text(args, "model") {
            Some(wanted) => self.model_given(wanted, effort).await?,
            None => {
                let Some(mut model) = reach::starting_model(&self.inner.engine.work_engine()).await else {
                    return no(422, format!("There’s no model to start it on: the user signs in to an account on {} first (Settings › Accounts).", self.inner.computer));
                };
                if let Some(effort) = effort
                    && let Some(variant) = self.effort_of(&model, &json!(effort)).await?
                {
                    model["variant"] = json!(variant);
                }
                model
            }
        };
        plan["modelWords"] = json!(self.model_words(&model).await);
        plan["model"] = model;
        let zone = self.zone_here();
        let now = kuvo_store::now_secs();
        let given = args.get("wakes").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        if given.len() > MOST_WAKES {
            return no(400, format!("Give at most {MOST_WAKES} wake-ups."));
        }
        let mut wakes = Vec::new();
        for wake in given {
            let field = |field: &str| wake[field].as_str().map(str::trim).filter(|text| !text.is_empty());
            let (Some(when), Some(every), Some(note)) = (field("when"), field("every"), field("note")) else {
                return no(400, "Each wake-up needs when, every and note, as in schedule_wake_up.");
            };
            if !clock::repeats(every) {
                return no(400, format!("Couldn't read the repeat \"{every}\". Use 30m, 2h, 1d, 1w (at least 5m), or weekdays."));
            }
            let Some(due) = crate::wakes::verbs::seconds(when, &zone, now) else {
                return no(400, format!("Couldn't read the time \"{when}\". Use +20m, +2h, +1d, or a time like 2026-10-21T09:00."));
            };
            let due = if every == "weekdays" { clock::next_weekday(&zone, due) } else { due };
            let every = clock::kept(&zone, due, every);
            wakes.push(json!({ "due": due, "every": every, "note": note, "words": schedule(&every) }));
        }
        if !wakes.is_empty() {
            plan["wakes"] = json!(wakes);
        }
        Ok(plan)
    }

    fn zone_here(&self) -> jiff::tz::TimeZone {
        self.set_zone().and_then(|zone| jiff::tz::TimeZone::get(&zone).ok()).unwrap_or_else(jiff::tz::TimeZone::system)
    }

    /// The planned bot, made with its first piece of work begun. Its id is the plan's, so asked
    /// again (an answer that was lost, a box that stopped partway) it's the same bot, and its work
    /// begins once. `made: false`, with why, only where it's certain that there's no bot.
    async fn make_planned(&self, plan: &Value) -> Told {
        let Some(id) = plan["id"].as_str().filter(|id| bot_id(id)) else {
            return no(400, "That isn’t a bot to make.");
        };
        let _one = self.one_at_a_time(id).await;
        // (Made before, its answer lost: gone from here since, it moved or was deleted, and it isn't
        // made a second time.)
        let made = self.inner.run.join("bots-made").join(id);
        let session = match BotHere::read(&self.inner.bots, id) {
            Some(here) => here.session,
            None if !matches!(made.try_exists(), Ok(false)) => return Ok(json!({ "bot": id })),
            None => {
                let not_made = |why: String| Ok(json!({ "made": false, "why": why }));
                let job = match job_from(plan["job"]["details"].as_str().unwrap_or_default()) {
                    Ok(job) => job,
                    Err((_, why)) => return not_made(why),
                };
                let zone = self.zone_here();
                let wakes = plan["wakes"].as_array().cloned().unwrap_or_default();
                let prepare = move |folder: &std::path::Path, _: &std::path::Path| {
                    let now = kuvo_store::now_secs();
                    let wakes = wakes.iter().map(|wake| {
                        let every = wake["every"].as_str().unwrap_or_default();
                        // (Said yes to later than it was first due: its next time.)
                        let due = wake["due"].as_i64().unwrap_or_default();
                        let due = if due <= now + 60 { clock::next(&zone, due, every, now + 60) } else { due };
                        Ok(changes::new_wake(&zone, changes::letters()?, due, Some(every), None, wake["note"].as_str().unwrap_or_default())?)
                    });
                    changes::keep_with(folder, wakes.collect::<std::io::Result<_>>()?)
                };
                let given = json!({
                    "name": plan["name"], "model": plan["model"], "look": plan["look"], "personality": plan["personality"],
                    "project": plan["project"], "job": { "line": "", "details": job.details },
                });
                let setup = Setup { job, prepare: Box::new(prepare) };
                if let Err((status, why)) = self.make_new(given, Some(setup), MadeAs::Planned(id)).await {
                    return if BotHere::read(&self.inner.bots, id).is_none() { not_made(why) } else { no(status, why) };
                }
                kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed { feature: Some(kuvo_telemetry::catalog::Feature::BotCreated) });
                BotHere::read(&self.inner.bots, id).ok_or((503, "The bot couldn’t be made. Try again.".to_owned()))?.session
            }
        };
        if !made.exists() {
            kuvo_store::files::write_atomic_through(&made, b"", &self.inner.home)
                .map_err(|error| (503, format!("It’s made, but that couldn’t be written down: {error}. Try again.")))?;
        }
        let mut first = first_message_of("", plan["job"]["details"].as_str().unwrap_or_default());
        let wakes: Vec<&str> = plan["wakes"].as_array().into_iter().flatten().filter_map(|wake| wake["words"].as_str()).collect();
        if !wakes.is_empty() {
            first.push_str(&format!("\n\nYour wake-ups are set already, so don't schedule them again: {}.", wakes.join("; ")));
        }
        // (One message id for this bot's first work: sent again, it's taken once.)
        let message = format!("msg_{}begin", id.trim_start_matches("bot_"));
        let started = match self.inner.engine.bot_engine() {
            Some(engine) => engine.start_job_as(&session, &message, &first).await,
            None => false,
        };
        self.changed();
        if !started {
            return no(503, "It’s made, but couldn’t start on its job yet. Try again to start it.");
        }
        Ok(json!({ "bot": id }))
    }

    /// Said with what each field it changed was and is now, for the Undo: read under the same turn
    /// as the change, so what someone else changes meanwhile is never taken for the agent's.
    pub(crate) async fn change_by_agent(&self, id: &str, args: &Map<String, Value>, may_change: bool) -> Told {
        let session = self.state_of(id)?.here.session;
        let _one = self.one_at_a_time(&session).await;
        let before = self.state_of(id)?;
        let mut patch = Map::new();
        if let Some(name) = text(args, "name") {
            patch.insert("name".into(), json!(name));
        }
        let was = super::job::job_of(&before.here, false);
        let given = ["job", "passage", "add"].into_iter().filter(|field| args.get(*field).is_some_and(|given| given.is_object() || text(args, field).is_some())).count();
        if given > 1 {
            return no(400, "Give one of these: a line to add, a passage and its replacement, or the whole job.");
        }
        let job = if let Some(job) = args.get("job").filter(|job| job.is_object()) {
            // (set_job's: the whole of it, or an empty pair to clear it.)
            Some(whole(id, given_job(job).map_err(|why| (400, why.to_owned()))?))
        } else if let Some(passage) = args.get("passage").and_then(Value::as_str).filter(|passage| !passage.trim().is_empty()) {
            let Some(replacement) = args.get("replacement").and_then(Value::as_str) else {
                return no(400, "Give the replacement too: what stands there instead, or empty words to take the passage out.");
            };
            Some(with_passage(&was, passage, replacement, text(args, "summary"))?)
        } else if let Some(add) = text(args, "add") {
            Some(with_added(id, &was, add, text(args, "summary"))?)
        } else {
            text(args, "job").map(job_from).transpose()?.map(|job| whole(id, job))
        };
        // (Another job in place of the one it has is the person's to decide, whichever way it's given.)
        let asked = job.as_ref().filter(|job| another_job::asks(&before.here, &was, job));
        // A wake-up or an agent's letter can only offer a replacement. Never
        // apply the other fields of that call, or a partial edit, along with it.
        if !may_change {
            let Some(now) = asked else {
                return no(409, "Only the user can change a bot: ask them, and change it when they answer.");
            };
            return Ok(json!({ "name": before.here.listed_name(), "asks": { "was": job_value(id, &was), "now": job_value(id, now) } }));
        }
        if asked.is_some() && args.get("asks") != Some(&json!(true)) {
            return no(409, "That puts another job in place of the one it has, which only the user decides: they can change it on the bot's page.");
        }
        let mut by = ByAgent { name: text(args, "by"), agreed: Value::Null };
        if let Some(job) = job.as_ref().filter(|_| asked.is_none()) {
            by.agreed = another_job::agreed_after(&before.here, &was, job);
            patch.insert("job".into(), json!({ "line": job.line, "details": job.details }));
        }
        if let Some(wanted) = text(args, "personality") {
            let id = if folded(wanted) == "none" { Value::Null } else { json!(self.personality_named(wanted)?.0) };
            patch.insert("personality".into(), id);
        }
        if let Some(given) = args.get("look") {
            let look = self.changed_look(before.fields["look"].clone(), given)?;
            if look != before.fields["look"] {
                patch.insert("look".into(), look);
            }
        }
        let effort = text(args, "effort");
        if let Some(wanted) = text(args, "model") {
            patch.insert("model".into(), self.model_given(wanted, effort).await?);
        } else if let Some(effort) = effort {
            patch.insert("effort".into(), json!(effort));
        }
        let paused = args.get("paused").and_then(Value::as_bool);
        let asks = asked.map(|job| json!({ "was": job_value(id, &was), "now": job_value(id, job) }));
        if patch.is_empty() && paused.is_none() && asks.is_none() {
            if args.contains_key("look") { return no(400, "That’s its look already. Nothing changed."); }
            return no(400, "Say what changes: name, look, job (add a line, or a passage of it), personality, model, effort or paused.");
        }
        let mine: Vec<String> = patch.keys().map(|field| if field == "effort" { "model" } else { field.as_str() })
            .chain(paused.map(|_| "paused")).map(str::to_owned).collect();
        // (Stopped partway, what was changed is still said, with its Undo.)
        let stopped = self.change_and_pause(&before.here, patch, paused, Some(&by)).await.err();
        let after = self.state_of(id)?;
        let (mut was, mut now, mut changes) = (Map::new(), Map::new(), Vec::new());
        for (field, then) in &before.fields {
            let value = &after.fields[field];
            if value == then || !mine.contains(field) {
                continue;
            }
            was.insert(field.clone(), then.clone());
            now.insert(field.clone(), value.clone());
            changes.push(self.change_words(field, then, value).await);
        }
        let name = after.here.listed_name();
        if let Some(stopped) = stopped.clone().filter(|_| changes.is_empty()) {
            return Err(stopped);
        }
        if changes.is_empty() && asks.is_none() {
            return no(400, format!("{name} is that way already. Nothing changed."));
        }
        Ok(json!({ "name": name, "changes": changes, "was": was, "now": now, "stopped": stopped.map(|(_, why)| why), "asks": asks }))
    }

    async fn change_words(&self, field: &str, then: &Value, value: &Value) -> Value {
        let (title, style) = match field {
            "name" => ("Name", "line"),
            "look" => ("Look", "line"),
            "job" => ("Job", "markdown"),
            "personality" => ("Personality", "line"),
            "model" => ("Model", "line"),
            _ => ("Schedule", "line"),
        };
        json!({ "key": field, "title": title, "style": style,
            "was": self.said_value(field, then).await, "now": self.said_value(field, value).await })
    }

    async fn said_value(&self, field: &str, value: &Value) -> String {
        match field {
            "look" => look_words(value),
            "job" => {
                let details = value["details"].as_str().unwrap_or_default();
                if details.is_empty() { value["line"].as_str().unwrap_or_default() } else { details }.to_owned()
            }
            "personality" => value.as_str().map_or_else(|| "None".to_owned(), |id| {
                self.personality_names().into_iter().find(|(each, _)| each == id).map_or_else(|| id.to_owned(), |(_, name)| name)
            }),
            "model" => self.model_words(value).await,
            "paused" => if value == &json!(true) { "Paused" } else { "On" }.to_owned(),
            _ => value.as_str().unwrap_or_default().to_owned(),
        }
    }

    /// Under the bot's turn (`one_at_a_time`).
    async fn change_and_pause(&self, here: &BotHere, patch: Map<String, Value>, paused: Option<bool>, by: Option<&ByAgent<'_>>) -> Result<(), (u16, String)> {
        if !patch.is_empty() {
            if patch.contains_key("model") {
                self.forget_model_names();
            }
            self.change_locked(&here.id, Value::Object(patch), None, by).await?;
        }
        if let Some(paused) = paused {
            self.inner.wakes.pause(&here.session, paused).await?;
            self.changed();
        }
        Ok(())
    }

    /// A requested replacement, or one the person accepted on a card.
    /// Replace only the job that was seen. A retry finds the same result.
    async fn replace_by_person(&self, args: &Map<String, Value>) -> Told {
        let id = text(args, "bot").unwrap_or_default();
        let session = self.state_of(id)?.here.session;
        let _one = self.one_at_a_time(&session).await;
        let state = self.state_of(id)?;
        let (was, now, is) = (&args["was"], &args["now"], &state.fields["job"]);
        if is == now { return Ok(json!({ "name": state.here.listed_name(), "already": true })); }
        if is != was {
            return no(409, format!("{}’s job was changed since this was asked. Ask for it again.", state.here.listed_name()));
        }
        self.change_and_pause(&state.here, Map::from_iter([("job".into(), now.clone())]), None, None).await?;
        Ok(json!({ "name": state.here.listed_name() }))
    }

    /// Whether a bot's field still is `now`, as an agent's change left it.
    pub(crate) fn still_for_agent(&self, id: &str, field: &str, now: &Value) -> Option<bool> {
        let is = self.field_for_agent(id, field)?;
        Some(if field == "job" { is == kept_job_value(id, now) } else { &is == now })
    }

    /// A change by an agent taken back, where nothing else has changed it since.
    async fn undo_by_person(&self, args: &Map<String, Value>) -> Told {
        let id = text(args, "bot").unwrap_or_default();
        let session = self.state_of(id)?.here.session;
        let _one = self.one_at_a_time(&session).await;
        let state = self.state_of(id)?;
        let name = state.here.listed_name();
        let (Some(was), now) = (args.get("was").and_then(Value::as_object), &args["now"]) else {
            return no(400, "That isn’t a change to a bot.");
        };
        let (mut was, mut now) = (was.clone(), now.clone());
        for job in [was.get_mut("job"), now.get_mut("job")].into_iter().flatten() {
            *job = kept_job_value(id, job);
        }
        if was.iter().any(|(field, was)| state.fields.get(field).is_none_or(|is| is != was && is != &now[field])) {
            return no(409, format!("{name} has been changed since, so this can’t be undone. Change it on its page."));
        }
        // (Said, so what's done again later is only what this took back.)
        if was.iter().all(|(field, was)| state.fields.get(field) == Some(was)) {
            return Ok(json!({ "name": name, "already": true }));
        }
        let mut patch = was;
        let paused = patch.remove("paused").and_then(|paused| paused.as_bool());
        // (One that had no model can't be given none.)
        patch.retain(|field, value| field != "model" || !value.is_null());
        self.change_and_pause(&state.here, patch, paused, None).await?;
        Ok(json!({ "name": self.state_of(&state.here.id)?.here.listed_name() }))
    }
}

/// A bot's job as an agent's change to it is kept. (Chief's line isn't its job's.)
fn job_value(id: &str, job: &Job) -> Value {
    let line = if primary::is_primary(id) { primary::ROLE_LINE.to_owned() } else { line_of(job) };
    json!({ "line": line, "details": job.details })
}

/// A job's line. One written on its page has none: it's the start of its text.
fn line_of(job: &Job) -> String {
    if job.line.is_empty() { job_from(&job.details).map(|job| job.line).unwrap_or_default() } else { job.line.clone() }
}

/// One kept before, as `job_value` has it now: Chief's had its role in it once.
fn kept_job_value(id: &str, kept: &Value) -> Value {
    let (line, details) = (kept["line"].as_str().unwrap_or_default(), kept["details"].as_str().unwrap_or_default());
    let details = if primary::is_primary(id) { primary::added(details) } else { details };
    job_value(id, &Job { line: line.to_owned(), details: details.to_owned() })
}

/// A job given whole. A short one is only its line, which Chief's own takes the place of.
fn whole(id: &str, mut job: Job) -> Job {
    if primary::is_primary(id) && job.details.is_empty() { job.details.clone_from(&job.line); }
    job
}

/// `job` with `add` after it, in its own lines' way.
fn with_added(id: &str, job: &Job, add: &str, line: Option<&str>) -> Result<Job, (u16, String)> {
    let had = if job.details.is_empty() && !primary::is_primary(id) { &job.line } else { &job.details };
    if had.contains(add) {
        return no(400, "Its job says that already. Nothing changed.");
    }
    if had.is_empty() {
        let mut first = job_from(add)?;
        if let Some(line) = line { first.line = line.to_owned(); }
        return Ok(whole(id, first));
    }
    let mark = had.lines().last().and_then(|last| ["- ", "* "].into_iter().find(|mark| last.starts_with(mark)));
    let details = match mark {
        Some(mark) if add.starts_with(mark) => format!("{had}\n{add}"),
        Some(mark) => format!("{had}\n{mark}{add}"),
        None => format!("{had}\n\n{add}"),
    };
    Ok(Job { line: line.map_or_else(|| line_of(job), str::to_owned), details })
}

/// `job` with the one place `passage` stands in it changed.
fn with_passage(job: &Job, passage: &str, replacement: &str, line: Option<&str>) -> Result<Job, (u16, String)> {
    let places = job.details.char_indices().filter(|(at, _)| job.details[*at..].starts_with(passage)).count();
    if places != 1 {
        return no(400, if places == 0 {
            "Those words aren't in the job, so nothing changed. Read it with bot_read and give the passage exactly as it stands there.".to_owned()
        } else {
            format!("Those words are in the job {places} times, so nothing changed. Give a longer passage, one that's there once.")
        });
    }
    let details = job.details.replacen(passage, replacement, 1);
    if trimmed(&details).is_empty() {
        return no(400, "That would leave no job. To clear it, use clear.");
    }
    // (Its line goes with its text where it only is the start of that.)
    let line = match line {
        Some(line) => line.to_owned(),
        None if job_from(&job.details).is_ok_and(|derived| derived.line == job.line) => job_from(&details)?.line,
        None => line_of(job),
    };
    Ok(Job { line, details })
}

/// The job as a bot keeps it: its line is the start of its text, never the agent's own summary.
fn job_from(details: &str) -> Result<Job, (u16, String)> {
    match typed_job(&json!({ "details": trimmed(details) })) {
        Ok(Some((job, _))) if !job.line.is_empty() => Ok(job),
        Ok(_) => no(400, "Say what it does."),
        Err(why) => no(400, why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_from_older_computers_compare_like_explicit_colors() {
        for color in bot_look::COLORS {
            let (base, paint) = bot_look::told(color);
            let mut listed = json!({"color":base,"face":"wink","shape":"gem"});
            if base != *color { listed["paint"] = json!(color); }
            let mut explicit = json!({"color":base,"face":"wink","shape":"gem","material":"flat"});
            if let Some(paint) = paint { explicit["paint"] = json!(paint); }
            assert_eq!(full_look(listed), explicit);
            assert_eq!(look_words(&explicit), format!("{color}, gem, wink, flat"));
        }
    }

    /// The app's Job page saves only the text of a job.
    #[test]
    fn a_job_without_a_line_is_added_to_and_put_back() {
        let job = Job { line: String::new(), details: "Watch the nightly builds.".into() };
        let value = json!({ "line": "Watch the nightly builds", "details": "Watch the nightly builds." });
        let added = with_added("bot_mira", &job, "Never on Fridays.", None).unwrap();
        assert_eq!((added.line.as_str(), added.details.as_str()), ("Watch the nightly builds", "Watch the nightly builds.\n\nNever on Fridays."));
        assert_eq!(with_passage(&added, "Fridays", "Mondays", None).unwrap().line, "Watch the nightly builds");
        let kept = json!({ "line": "", "details": "Watch the nightly builds." });
        assert_eq!((job_value("bot_mira", &job), kept_job_value("bot_mira", &kept)), (value.clone(), value.clone()));
        assert!(given_job(&value).is_ok());
        assert_eq!(kept_job_value("bot_mira", &json!({ "line": "", "details": "" })), json!({ "line": "", "details": "" }));
    }
}
