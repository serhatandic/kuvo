//! The bots here as agents' tools reach them (`bot_read`, `bot_propose`, `bot_change`,
//! `bot_delete`), from this computer or another (`kuvo_peers::calls::Tool::Bots`): one read, a new
//! one planned and later made, one changed at once and changed back. Nothing here is an agent's to
//! call by itself: making and deleting come only from the person's answer on a card
//! (`work::agent_tools::bots`).

use kuvo_engine::folded;
use kuvo_protocol::bot_words;
use serde_json::{Map, Value, json};

use super::{
    BOT_GONE, Bots, edit,
    here::{BotHere, MOVING, bot_id, plain_name_of},
    import::words::schedule,
    job::{Job, first_message_of, trimmed},
    make::{MadeAs, Setup, box_projects, new_id, pick, typed_job},
    reach,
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

impl Bots {
    /// What one of the tools does here (`do`), for an agent on any of the person's computers.
    pub(crate) async fn for_agent(&self, args: &Map<String, Value>) -> Told {
        match text(args, "do") {
            Some("read") => self.read_for_agent(text(args, "bot").unwrap_or_default()).await,
            Some("plan") => self.plan(args).await,
            Some("make") => self.make_planned(&args["plan"]).await,
            Some("change") => self.change_by_agent(text(args, "bot").unwrap_or_default(), args).await,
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
        fields.insert("job".into(), json!({ "line": job.line, "details": job.details }));
        fields.insert("personality".into(), here.described.get("personality").cloned().unwrap_or_default());
        fields.insert("model".into(), here.described.get("model").cloned().unwrap_or_default());
        fields.insert("paused".into(), json!(self.inner.wakes.listing(id, Detail::Line).ok_or((503, UNREAD.to_owned()))?.paused));
        Ok(State { here, fields })
    }

    /// One of a bot's fields as an agent's change to it is kept, for whether its Undo still holds.
    pub(crate) fn field_for_agent(&self, id: &str, field: &str) -> Option<Value> {
        self.state_of(id).ok()?.fields.remove(field)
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
        reach::usable_agent_models(&self.inner.engine.work_engine()).await
    }

    /// `provider/model` and an effort as a bot keeps them, where they run here.
    async fn model_given(&self, wanted: &str, effort: Option<&str>) -> Told {
        let models = self.models().await;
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
        told.push_str(&format!("\njob: {}", if details.is_empty() { line } else { details }));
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
        plan["look"] = match args.get("look").filter(|look| kit.looks.fits(Some(look))) {
            Some(look) => look.clone(),
            None => json!({ "color": pick(&kit.looks.colors), "shape": pick(&kit.looks.shapes), "face": pick(&kit.looks.faces) }),
        };
        if let Some(wanted) = text(args, "personality") {
            let (id, name) = self.personality_named(wanted)?;
            plan["personality"] = json!(id);
            plan["personalityWords"] = json!(name);
        }
        if let Some(wanted) = text(args, "project") {
            let projects = box_projects(&self.inner.home);
            let Some((directory, name)) = projects.iter().find(|(directory, name)| directory == wanted || folded(name) == folded(wanted)) else {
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
        self.group_zone().and_then(|zone| jiff::tz::TimeZone::get(&zone).ok()).unwrap_or_else(jiff::tz::TimeZone::system)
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
        kuvo_store::files::write_atomic_through(&made, b"", &self.inner.home)
            .map_err(|error| (503, format!("It’s made, but that couldn’t be written down: {error}. Try again.")))?;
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
    async fn change_by_agent(&self, id: &str, args: &Map<String, Value>) -> Told {
        let session = self.state_of(id)?.here.session;
        let _one = self.one_at_a_time(&session).await;
        let before = self.state_of(id)?;
        let mut patch = Map::new();
        if let Some(name) = text(args, "name") {
            patch.insert("name".into(), json!(name));
        }
        if let Some(job) = args.get("job").filter(|job| job.is_object()) {
            // set_job supplies both fields, including the explicit empty pair for clearing.
            // change_locked checks them with the same rules as Edit Bot.
            patch.insert("job".into(), job.clone());
        } else if let Some(passage) = args.get("passage").and_then(Value::as_str).filter(|passage| !passage.trim().is_empty()) {
            if args.contains_key("job") {
                return no(400, "Give either a passage and its replacement, or the whole job.");
            }
            let Some(replacement) = args.get("replacement").and_then(Value::as_str) else {
                return no(400, "Give the replacement too: what stands there instead, or empty words to take the passage out.");
            };
            let job = with_passage(&super::job::job_of(&before.here, false), passage, replacement, text(args, "summary"))?;
            patch.insert("job".into(), json!({ "line": job.line, "details": job.details }));
        } else if let Some(job) = text(args, "job") {
            let job = job_from(job)?;
            patch.insert("job".into(), json!({ "line": job.line, "details": job.details }));
        }
        if let Some(wanted) = text(args, "personality") {
            let id = if folded(wanted) == "none" { Value::Null } else { json!(self.personality_named(wanted)?.0) };
            patch.insert("personality".into(), id);
        }
        let effort = text(args, "effort");
        if let Some(wanted) = text(args, "model") {
            patch.insert("model".into(), self.model_given(wanted, effort).await?);
        } else if let Some(effort) = effort {
            patch.insert("effort".into(), json!(effort));
        }
        let paused = args.get("paused").and_then(Value::as_bool);
        if patch.is_empty() && paused.is_none() {
            return no(400, "Say what changes: name, job (or a passage of it), personality, model, effort or paused.");
        }
        let mine: Vec<String> = patch.keys().map(|field| if field == "effort" { "model" } else { field.as_str() })
            .chain(paused.map(|_| "paused")).map(str::to_owned).collect();
        // (Stopped partway, what was changed is still said, with its Undo.)
        let stopped = self.change_and_pause(&before.here, patch, paused, text(args, "by")).await.err();
        let after = self.state_of(id)?;
        let (mut was, mut now, mut changes) = (Map::new(), Map::new(), Vec::new());
        for (field, then) in &before.fields {
            let value = &after.fields[field];
            if value == then || !mine.contains(field) {
                continue;
            }
            was.insert(field.clone(), then.clone());
            now.insert(field.clone(), value.clone());
            let (title, style) = match field.as_str() {
                "name" => ("Name", "line"),
                "job" => ("Job", "markdown"),
                "personality" => ("Personality", "line"),
                "model" => ("Model", "line"),
                _ => ("Schedule", "line"),
            };
            changes.push(json!({ "key": field, "title": title, "style": style,
                "was": self.said_value(field, then).await, "now": self.said_value(field, value).await }));
        }
        let name = after.here.listed_name();
        if let Some(stopped) = stopped.clone().filter(|_| changes.is_empty()) {
            return Err(stopped);
        }
        if changes.is_empty() {
            return no(400, format!("{name} is that way already. Nothing changed."));
        }
        Ok(json!({ "name": name, "changes": changes, "was": was, "now": now, "stopped": stopped.map(|(_, why)| why) }))
    }

    async fn said_value(&self, field: &str, value: &Value) -> String {
        match field {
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
    async fn change_and_pause(&self, here: &BotHere, patch: Map<String, Value>, paused: Option<bool>, by: Option<&str>) -> Result<(), (u16, String)> {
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
        if was.iter().any(|(field, was)| state.fields.get(field).is_none_or(|is| is != was && is != &now[field])) {
            return no(409, format!("{name} has been changed since, so this can’t be undone. Change it on its page."));
        }
        let mut patch = was.clone();
        let paused = patch.remove("paused").and_then(|paused| paused.as_bool());
        // (One that had no model can't be given none.)
        patch.retain(|field, value| field != "model" || !value.is_null());
        self.change_and_pause(&state.here, patch, paused, None).await?;
        Ok(json!({ "name": self.state_of(&state.here.id)?.here.listed_name() }))
    }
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
        None => job.line.clone(),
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
