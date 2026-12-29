//! New bots made here (`POST kuvo/bots`), as New Bot makes them: the bot's folder, its
//! conversation marked as its and kept with a new bot's approval, what it's told, and
//! its first turn on the job you entered, or its greeting when there's no job.
//!
//! New Bot sent again with the same `request` (a phone's connection dropped and it tried again)
//! is answered as the first was, while it's being made and for an hour after, rather than made
//! twice. Making goes on whatever becomes of the request that asked.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use kuvo_engine::{BotEngine, NoteEdits};
use kuvo_peers::directory::FLAT;
use kuvo_protocol::bot_look::{STAND_IN, told};
use kuvo_services::marketplace::{catalog::CatalogStore, routes::MarketplaceService};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, watch};

use super::{
    AGENTS_DOWN, Bots,
    here::{DESCRIPTION, js_string, plain_name, plain_name_of},
    job::{Job, first_message_of, job_line, stamp, trimmed},
    kit::{JobText, NO_KIT},
    reach,
    tell::{digest, note_told, permission},
};
use crate::approval::Rule;

const MADE_FOR: Duration = Duration::from_secs(3600);

/// What `POST kuvo/bots` answers: 201 and the bot made, or a status and why not.
pub type Made = Result<Value, (u16, String)>;

/// The answers New Bot's requests got, by their ids, while they're kept.
#[derive(Default)]
pub struct Requests {
    answers: HashMap<String, (watch::Receiver<Option<Made>>, Instant)>,
}

fn request_id(given: &Value) -> Option<String> {
    let id = given.get("request")?.as_str()?;
    ((8..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then(|| id.to_owned())
}

/// A model as a bot keeps it: its id, its provider, and its variant where that's text.
pub(crate) fn bot_model(model: &Value) -> Option<Value> {
    let id = model.get("id")?.as_str()?;
    let provider = model.get("providerID")?.as_str()?;
    let mut kept = json!({"id": id, "providerID": provider});
    if let Some(variant) = model.get("variant").and_then(Value::as_str) {
        kept["variant"] = json!(variant);
    }
    Some(kept)
}

/// A look as a bot keeps it: its own three fields, its color one every version knows.
pub fn bot_look(look: &Value) -> Value {
    let color = look["color"].as_str().map(|color| told(color).0);
    json!({"color": color, "shape": look["shape"], "face": look["face"]})
}

/// Keeps what `look` is made of and its paint beside a bot's look (`Look::kept`). One that says
/// neither, from an app before them, leaves them as they were: to it a white bot is graphite.
pub(super) fn keep_extras(described: &mut Map<String, Value>, look: &Value) {
    let word = |part: &str| look.get(part).and_then(Value::as_str);
    let color = word("color").unwrap_or_default();
    let paint = match word("paint") {
        Some(paint) if color == STAND_IN => Some(paint),
        // (Another color, or a newer one by its own name.)
        _ if color != STAND_IN => Some(told(color).1.unwrap_or(STAND_IN)),
        _ => None,
    };
    for (part, word, none) in [("material", word("material"), FLAT), ("paint", paint, STAND_IN)] {
        match word {
            None => {}
            Some(word) if word == none => drop(described.remove(part)),
            Some(word) => drop(described.insert(part.into(), json!(word))),
        }
    }
}

/// A new bot's id: `bot_` and ten letters and digits.
pub fn new_id() -> String {
    let mut bytes = [0u8; 10];
    getrandom::fill(&mut bytes).expect("randomness");
    let letters = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let tail: String = bytes
        .iter()
        .map(|byte| letters[usize::from(*byte) % 36] as char)
        .collect();
    format!("bot_{tail}")
}

pub(super) fn pick(list: &[String]) -> Value {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("randomness");
    let at = u32::from_le_bytes(bytes) as usize % list.len().max(1);
    list.get(at).map_or(Value::Null, |each| json!(each))
}

/// The directories of the box's projects, as New Bot offers them.
pub(crate) fn box_projects(home: &Path) -> Vec<(String, String)> {
    let kept = kuvo_store::projects::ProjectList::<Value>::read(&home.join("box/projects.json"))
        .inspect_err(|error| eprintln!("{error}")).ok().flatten().unwrap_or_default();
    kept.projects.iter()
        .filter(|each| each["removed"] != true)
        .filter_map(|each| {
            let directory = each["directory"].as_str()?;
            Path::new(directory).is_absolute().then_some(())?;
            let name = kuvo_store::projects::project_name(each["name"].as_str(), directory)
                .unwrap_or(directory).to_owned();
            Some((directory.to_owned(), name))
        })
        .collect()
}

impl Bots {
    /// `kuvo/bots/templates`: what New Bot offers here, the model a bot starts on here (by the
    /// box's rule) and the projects it can work in.
    pub(super) async fn templates(&self, catalog: &CatalogStore) -> Result<Value, kuvo_server::Refusal> {
        let Some(kit) = self.kit() else {
            return Err(kuvo_server::Refusal::new(
                http::StatusCode::CONFLICT,
                NO_KIT,
            ));
        };
        // (OpenCode's kept models stand in while it isn't running: opening New Bot starts nothing.)
        let starting = reach::starting_model(&self.inner.engine.work_engine()).await;
        let machine = self.inner.machine.as_deref();
        let projects: Vec<Value> = box_projects(&self.inner.home)
            .into_iter()
            .map(|(directory, name)| {
                let mut project = json!({"directory": directory, "name": name});
                if let Some(machine) = machine {
                    project["machine"] = json!(machine);
                }
                project
            })
            .collect();
        let library = self.inner.setup.personalities().ok_or_else(|| kuvo_server::Refusal::new(
            http::StatusCode::SERVICE_UNAVAILABLE,
            super::setup::PERSONALITIES_UNAVAILABLE,
        ))?;
        let templates: Vec<Value> = catalog
            .offered_agents()
            .iter()
            .map(|agent| agent.template())
            .collect();
        let personalities: Vec<Value> = kit
            .personalities(&library)
            .into_iter()
            .map(|each| {
                json!({"id": each.id, "name": each.name, "description": each.description, "custom": each.custom})
            })
            .collect();
        let place = if self.inner.is_mac {
            "mac"
        } else {
            machine.filter(|name| !name.is_empty()).unwrap_or("machine")
        };
        Ok(json!({
            "templates": templates, "personalities": personalities, "looks": kit.looks.value(),
            "startingModel": { place: starting }, "projects": projects,
        }))
    }

    /// `POST kuvo/bots` from New Bot: a catalog pick uses the same installation path as
    /// Add Agent, including its skills, scope and routines. Only scratch bots bypass it.
    pub(super) async fn make(&self, given: Value, marketplace: Option<&MarketplaceService>) -> Made {
        let Some(template) = given.get("template").filter(|v| !v.is_null()).cloned() else {
            return self.make_with(given, None).await;
        };
        let mut given = given;
        let fields = given.as_object_mut().ok_or((400, "That isn’t a bot to make.".to_owned()))?;
        // (Without a name of its own, it has the one it's offered by.)
        let unnamed = fields.get("name").is_none_or(Value::is_null);
        if !unnamed {
            self.validate_place(fields)?;
        }
        let marketplace = marketplace.ok_or((503, "Marketplace isn’t ready on this computer yet.".to_owned()))?;
        let agent = marketplace.catalog.offered_agents().into_iter()
            .find(|a| template.as_str() == Some(a.id.as_str()))
            .ok_or_else(|| (400, format!("There’s no template “{}”.", js_string(&template))))?;
        if unnamed {
            given["name"] = agent.template()["name"].clone();
            self.validate_place(given.as_object().expect("an object"))?;
        }
        // Released New Bot can omit a model and request ID, and its request IDs have a
        // wider length range than Add Agent's. Preserve their idempotency.
        if given.get("model").is_none_or(Value::is_null) {
            let starting = reach::starting_model(&self.inner.engine.work_engine()).await
                .ok_or_else(|| (422, format!("There’s no model to start it on here: sign in to an account on {} first.", self.here())))?;
            given["model"] = starting;
        }
        if let Some(request) = request_id(&given) {
            if !(22..=43).contains(&request.len()) {
                use sha2::{Digest, Sha256};
                given["request"] = json!(hex::encode(&Sha256::digest(request.as_bytes())[..16]));
            }
        } else {
            given.as_object_mut().expect("validated object").remove("request");
        }
        // Only an explicitly entered job can start. A null firstMessage then means
        // it was delivered, so don't turn it back into a draft.
        let start_job = given["startJob"] == true
            && given.get("job").is_some_and(|job| matches!(typed_job(job), Ok(Some(_))));
        let request = request_id(&given);
        let (status, mut value) = marketplace.add_template(&agent, given, start_job).await;
        if status != 201 {
            return Err((
                status,
                value["message"].as_str().unwrap_or("The bot couldn’t be made.").to_owned(),
            ));
        }
        // Marketplace also recognizes retries by the installed scope on disk.
        // Keep New Bot's original answer, including any undelivered first turn.
        if let Some(request) = request {
            let requests = self.inner.requests.lock().await;
            if let Some((answer, at)) = requests.answers.get(&format!("marketplace:{request}"))
                && at.elapsed() <= MADE_FOR
                && let Some(Ok(original)) = answer.borrow().as_ref()
                && original["bot"]["id"] == value["bot"]["id"]
            {
                value = original.clone();
            }
        }
        // The compatibility route fills the composer, unlike the Marketplace Add sheet.
        if !start_job && value["firstMessage"].is_null() {
            let message = first_message_of(
                value["bot"]["job"].as_str().unwrap_or_default(),
                value["bot"]["jobDetails"].as_str().unwrap_or_default(),
            );
            if !message.is_empty() {
                value["firstMessage"] = json!(message);
            }
        }
        Ok(value)
    }

    /// A bot made, with what another part of this box gives it (`setup`); the same `request`
    /// gets the same answer for an hour (one with a setup, its own).
    pub async fn make_with(&self, given: Value, setup: Option<Setup>) -> Made {
        let Some(request) = request_id(&given) else {
            return self.make_once(given, setup).await;
        };
        let request = if setup.is_some() {
            format!("marketplace:{request}")
        } else {
            request
        };
        let (answer, mut waiting) = watch::channel(None);
        {
            let mut requests = self.inner.requests.lock().await;
            requests
                .answers
                .retain(|_, (_, at)| at.elapsed() <= MADE_FOR);
            if let Some((before, _)) = requests.answers.get(&request) {
                waiting = before.clone();
            } else {
                requests
                    .answers
                    .insert(request.clone(), (waiting.clone(), Instant::now()));
                // (Made whatever becomes of the request that asked.)
                let bots = self.clone();
                tokio::spawn(async move {
                    let made = bots.make_once(given, setup).await;
                    let mut requests = bots.inner.requests.lock().await;
                    if made.is_ok() {
                        if let Some(kept) = requests.answers.get_mut(&request) {
                            kept.1 = Instant::now();
                        }
                    } else {
                        requests.answers.remove(&request);
                    }
                    let _ = answer.send(Some(made));
                });
            }
        }
        match waiting.wait_for(Option::is_some).await {
            Ok(made) => made.clone().expect("answered"),
            Err(_) => Err((503, "The bot couldn’t be made.".into())),
        }
    }

    async fn make_once(&self, given: Value, setup: Option<Setup>) -> Made {
        let made = self.make_new(given, setup, MadeAs::New).await;
        if made.is_ok() {
            kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed {
                feature: Some(kuvo_telemetry::catalog::Feature::BotCreated),
            });
        }
        made
    }

    fn validate_place(&self, given: &Map<String, Value>) -> Result<String, (u16, String)> {
        let name = plain_name_of(given.get("name"));
        if name.is_empty() {
            return Err((400, kuvo_protocol::bot_words::NEEDS_NAME.into()));
        }
        if self.inner.is_mac
            && given
                .get("machine")
                .is_some_and(|machine| !machine.is_null() && machine != "mac")
        {
            return Err((
                400,
                format!(
                    "This computer makes only bots that live on it. To make one on “{}”, pick it in Runs on.",
                    plain_name_of(given.get("machine"))
                ),
            ));
        }
        Ok(name)
    }

    pub(super) async fn make_new(&self, given: Value, setup: Option<Setup>, made_as: MadeAs<'_>) -> Made {
        let primary = made_as.primary();
        let no = |status: u16, message: &str| Err((status, message.to_owned()));
        let Some(kit) = self.kit() else {
            return no(409, NO_KIT);
        };
        let Some(given) = given.as_object().filter(|_| !given.is_null()) else {
            return no(400, "That isn’t a bot to make.");
        };
        // An explicitly supplied job is the edited field, even if it was emptied.
        let typed = match given.get("job").map(typed_job).transpose() {
            Ok(typed) => typed.flatten(),
            Err(message) => return no(400, message),
        };
        // New Bot sends the message itself separately, with its files. Only a short name comes here.
        let first_words = given.get("firstWords").and_then(Value::as_str);
        let provisional = made_as.is_new() && given.get("name").is_none_or(Value::is_null);
        let mut named = given.clone();
        let mut naming = None;
        if provisional {
            let name = self.name_for_now(typed.as_ref().map_or(first_words.unwrap_or_default(), |(job, _)| &job.details)).await;
            named.insert("name".into(), json!(name.name));
            naming = Some(name);
        }
        let name = self.validate_place(&named)?;
        let personality_id = given
            .get("personality")
            .cloned()
            .unwrap_or(Value::Null);
        let library = self.inner.setup.personalities();
        if library.is_none() && super::setup::custom_personality(Some(&personality_id)) {
            return no(503, super::setup::PERSONALITIES_UNAVAILABLE);
        }
        let personality = kit
            .personalities(library.as_deref().unwrap_or_default())
            .into_iter()
            .find(|each| personality_id.as_str() == Some(each.id.as_str()));
        if truthy(&personality_id) && personality.is_none() {
            return no(
                400,
                &format!("There’s no personality “{}”.", js_string(&personality_id)),
            );
        }
        let project = given.get("project").filter(|project| !project.is_null());
        let project = match project {
            Some(project) => {
                let known = project.as_str().filter(|project| {
                    box_projects(&self.inner.home)
                        .iter()
                        .any(|(directory, _)| directory == project)
                });
                match known {
                    Some(project) => Some(project.to_owned()),
                    None => return no(400, "That project isn’t in Kuvo."),
                }
            }
            None => None,
        };
        let look = if kit.looks.fits(given.get("look")) {
            given["look"].clone()
        } else {
            json!({
                "color": pick(&kit.looks.given_colors()),
                "shape": pick(&kit.looks.shapes),
                "face": pick(&kit.looks.faces),
            })
        };
        let mut given_model = given.get("model").and_then(bot_model);
        // The effort it's made at is one of its model's own, as Edit Bot's is, so its first
        // turn runs at it; none (or "") is the model's own.
        if let Some(model) = given_model.as_mut() {
            if let Some(variant) = model.as_object_mut().and_then(|model| model.remove("variant")) {
                if let Some(effort) = self.effort_of(model, &variant).await? {
                    model["variant"] = json!(effort);
                }
            }
        }
        // (Its conversation is the coding agents', which run in this box.)
        let engine = self.inner.engine.bot_engine();
        let model = match given_model {
            Some(model) => model,
            None if primary.is_some() || given.get("waits") == Some(&Value::Bool(true)) => Value::Null,
            None => match &engine {
                Some(engine) => match reach::starting_model(engine).await {
                    Some(model) => model,
                    None => {
                        return no(
                            422,
                            &format!(
                                "There’s no model to start it on here: sign in to an account on {} first.",
                                self.here()
                            ),
                        );
                    }
                },
                None => {
                    return no(
                        422,
                        &format!(
                            "There’s no model to start it on here: sign in to an account on {} first.",
                            self.here()
                        ),
                    );
                }
            },
        };
        let Some(engine) = engine else {
            return no(503, AGENTS_DOWN);
        };

        let id = made_as.id();
        let folder = self.inner.bots.join(&id);
        let directory = project
            .clone()
            .unwrap_or_else(|| folder.join("workspace").display().to_string());
        let mut session: Option<String> = None;
        let made_for = setup.is_some();
        let made = self
            .make_folder(
                &engine,
                &kit,
                Making {
                    id: &id,
                    name: &name,
                    folder: &folder,
                    directory: &directory,
                    project: project.as_deref(),
                    model: &model,
                    look: &look,
                    personality: personality
                        .as_ref()
                        .map(|each| (each.id.as_str(), each.instruction.as_str())),
                    job: typed.as_ref().map(|(job, _)| job),
                    setup,
                    primary: primary.map(|primary| primary.setup),
                    ready: primary.is_some_and(|primary| primary.ready),
                    planned: matches!(made_as, MadeAs::Planned(_)),
                    provisional,
                },
                &mut session,
            )
            .await;
        if let Err(error) = made {
            if let Some(session) = &session {
                engine.delete_agent_session(session).await;
            }
            let _ = std::fs::remove_dir_all(&folder);
            return no(503, &format!("The bot couldn’t be made: {error}"));
        }
        drop(naming);
        let session = session.expect("made");
        if model.is_null() {
            self.inner.engine.wait_for_model(&session, None);
        }
        // COMPAT(2027-03-11): Without an explicit start, older clients still get the
        // template or entered job as a draft. Goes when all supported clients opt in.
        let start_job = primary.is_none() && typed.is_some()
            && given.get("startJob") == Some(&Value::Bool(true));
        let mut first = match typed {
            Some((job, _)) if start_job => Some(if job.details.is_empty() { job.line } else { job.details }),
            Some((_, first)) => Some(first),
            None => None,
        }
        .filter(|message| !message.is_empty());
        // Start after saving the job and applying this computer's rules. If delivery fails,
        // keep the unsent draft in the successful create response. Retrying that request
        // replays the answer without making a second bot or sending twice.
        if let Some(text) = &first {
            if start_job && engine.start_job(&session, text).await {
                first = None;
            }
        } else if !made_for && primary.is_none() && first_words.is_none() {
            // (Chief's conversation begins with its greeting.)
            kuvo_telemetry::origins::mark(&session, kuvo_telemetry::catalog::StartedBy::Bot);
            engine
                .agent_synthetic(&session, &kit.greeting, "A new bot's first message")
                .await;
        }
        // (Those it was made with; the round takes them in where this can't.)
        if let Err(error) = self.inner.wakes.take_carried() {
            eprintln!("Kuvo could not take in the wake-ups of {id} yet: {error}");
        }
        self.changed();
        let mut result = json!({ "bot": self.listed_one(&id), "firstMessage": first });
        if let Some(need) = self.inner.engine.model_needs(&model).await {
            result["needs"] = need;
        }
        Ok(result)
    }

    /// What a bot made without a name is called for now, as none of your other bots is, nor one
    /// being made at the same time.
    async fn name_for_now(&self, job: &str) -> NameForNow {
        let (wanted, bots) = (kuvo_protocol::new_bot::name_from(job), self.clone());
        let given = tokio::task::spawn_blocking(move || {
            // (Held while the bots are read: one made meanwhile is still in it, or read.)
            let mut naming = bots.inner.naming.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let (said, _) = bots.said();
            let listed = ["bots", "elsewhere"].iter().flat_map(|key| said[*key].as_array().into_iter().flatten()).filter_map(|row| row["name"].as_str());
            let name = kuvo_protocol::new_bot::free_name(&wanted, listed.chain(naming.iter().map(String::as_str)));
            naming.insert(name.clone());
            drop(naming);
            NameForNow { name, bots }
        });
        given.await.expect("the names are read")
    }

    async fn make_folder(
        &self,
        engine: &BotEngine,
        kit: &super::kit::Kit,
        making: Making<'_>,
        session: &mut Option<String>,
    ) -> Result<(), String> {
        let Making {
            id,
            name,
            folder,
            directory,
            project,
            model,
            look,
            personality,
            job,
            setup,
            primary,
            ready,
            planned,
            provisional,
        } = making;
        let fail = |error: std::io::Error| error.to_string();
        // (Marked before anything else is in it: never seen half-made without its marker.)
        std::fs::create_dir_all(folder).map_err(fail)?;
        mark_making(folder, None).map_err(fail)?;
        std::fs::create_dir_all(folder.join("workspace")).map_err(fail)?;
        // (The details of its memory, one file per subject, in its own folder whichever agent runs
        // it and wherever it works: it goes wherever the bot goes.)
        std::fs::create_dir_all(folder.join("memory")).map_err(fail)?;
        // (Made with one memory: nothing of Claude Code's to bring into it, now or later.)
        kuvo_store::files::write_atomic(&folder.join("memory-brought"), b"2\n").map_err(fail)?;
        kuvo_store::files::write_atomic(&folder.join("MEMORY.md"), kit.memory_for(if provisional { "this bot" } else { name }).as_bytes()).map_err(fail)?;
        let job = match setup {
            Some(Setup { job: default_job, prepare }) => {
                self.zone_files().write(folder).map_err(fail)?;
                prepare(folder, Path::new(directory)).map_err(fail)?;
                Some(job.cloned().unwrap_or(default_job))
            }
            // (Chief's files have its role from the start: an older Kuvo reads it there.)
            None => job.cloned().or_else(|| primary.is_some().then(Job::default)),
        };
        if let Some(job) = &job {
            super::job::project_job(folder, &super::job::as_kept(id, job)).map_err(fail)?;
        }
        let own = Rule::new(
            "external_directory",
            &folder.join("*").display().to_string(),
            "allow",
        );
        let rules = vec![own];
        let mut body = json!({
            "title": name,
            "location": {"directory": directory},
            "model": model,
            "permissions": rules,
            "metadata": {"kuvo": {"bot": id}},
        });
        if primary.is_none() && model.is_null() {
            body["metadata"]["kuvo"]["waitsForModel"] = true.into();
        }
        let approvals = &self.inner.approvals;
        let approval = approvals.for_new_bot().map_err(fail)?;
        let (applied, _) = approvals.effective(approval);
        let made = if primary.is_some() {
            // The creation marker names the conversation before any of its files are written.
            let id = format!("ses_{}", id.trim_start_matches("bot_"));
            mark_making(folder, Some(&id)).map_err(fail)?;
            *session = Some(id.clone());
            engine.agent_create_primary(&id, body, super::primary::GREETING).await
        } else {
            engine.agent_create(body).await
        }.map_err(|error| error.to_string())?;
        let made = made["id"]
            .as_str()
            .filter(|made| !made.is_empty())
            .ok_or("No conversation was made.")?
            .to_owned();
        *session = Some(made.clone());
        mark_making(folder, Some(&made)).map_err(fail)?;
        // Marked as a bot's, and kept with the approval a new one has, its rules made for what that
        // comes to here.
        let made_rules = approvals.rules(applied, &rules, &[]);
        let notes = [
            ("bot", json!(id)),
            ("approval", json!(approval.word())),
            ("applied", json!(applied.word())),
        ];
        engine
            .rewrite(&made, |_| {
                Some(NoteEdits {
                    kuvo: notes
                        .into_iter()
                        .map(|(key, value)| (key.to_owned(), Some(value)))
                        .collect(),
                    permissions: Some(made_rules.iter().map(permission).collect()),
                    ..NoteEdits::default()
                })
            })
            .await
            .map_err(|_| "The conversation it made went.".to_owned())?;
        let told = kit.instructions_for(
            name,
            &folder.display().to_string(),
            personality.map(|(_, instruction)| instruction),
            project,
            job.as_ref()
                .map(|job| {
                    if primary.is_some() { super::primary::told(&job.details, true, !ready) }
                    else { JobText { line: job.line.clone(), section: job.details.clone() } }
                })
                .as_ref(),
        ) + &kit.unnamed_note(provisional);
        if !reach::tell(engine, &made, &told).await {
            return Err("Its conversation wasn’t told what it is.".into());
        }
        kuvo_store::files::write_atomic(&folder.join("session"), made.as_bytes()).map_err(fail)?;
        note_told(
            folder,
            &[
                ("session", &made),
                ("instructions", &digest(&told)),
                ("rules", &folder.display().to_string()),
            ],
        );
        kuvo_store::files::write_atomic(&folder.join("directory"), directory.as_bytes()).map_err(fail)?;
        kuvo_store::files::write_atomic(&folder.join("via"), b"bridge").map_err(fail)?;
        // Its wake-ups go by your time zone.
        self.zone_files().write(folder).map_err(fail)?;
        let now = stamp();
        let mut described = Map::new();
        described.insert("created".into(), json!(now));
        described.insert("id".into(), json!(id));
        if primary.is_none() {
            // COMPAT(2027-03-11): no mark on existing bots. They keep their settled job.
            described.insert("startingJob".into(), json!(job.is_some()));
        }
        if planned {
            described.insert("firstWork".into(), json!({}));
        }
        described.insert(
            "job".into(),
            json!(job.as_ref().map_or("", |job| job.line.as_str())),
        );
        if let Some(job) = &job {
            super::job::set_job(&mut described, job);
            described.insert("jobProjected".into(), described["offlineJob"].clone());
        }
        described.insert("kuvo".into(), json!(DESCRIPTION));
        described.insert("look".into(), bot_look(look));
        keep_extras(&mut described, look);
        described.insert("model".into(), model.clone());
        described.insert("name".into(), json!(name));
        if provisional {
            described.insert(PROVISIONAL_NAME.into(), json!(name));
        }
        if let Some(setup) = primary {
            described.insert("primarySetup".into(), json!(setup));
            if ready {
                described.insert("onboardingDone".into(), json!(true));
            }
        }
        if let Some((personality, _)) = personality {
            described.insert("personality".into(), json!(personality));
        }
        if let Some(project) = project {
            described.insert("project".into(), json!(project));
        }
        described.insert("updated".into(), json!(now));
        let text = serde_json::to_string_pretty(&Value::Object(described)).expect("JSON");
        // The final description is the creation receipt. Seal the prepared
        // tree, including its empty workspace, before exposing it.
        kuvo_store::files::sync_tree(folder, folder.parent().expect("bot folder has a parent")).map_err(fail)?;
        kuvo_store::files::write_atomic(&folder.join("bot.json"), text.as_bytes()).map_err(fail)?;
        // (Whole now: a marker left behind is cleared as the box starts, the bot kept.)
        // The marker is recoverable bookkeeping after the description commit.
        if let Err(error) = kuvo_store::files::remove_file_synced(&folder.join(MAKING)) {
            eprintln!("Kuvo could not retire a finished bot creation marker: {error}");
        }
        Ok(())
    }
}

/// A name no other bot being made is given, until this one is listed under it (or wasn't made).
struct NameForNow {
    name: String,
    bots: Bots,
}

impl Drop for NameForNow {
    fn drop(&mut self) {
        self.bots.inner.naming.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.name);
    }
}

/// In a bot's description, the name it was made with where nobody gave it one: while it's still
/// called that, it's asked to name itself.
const PROVISIONAL_NAME: &str = "provisionalName";

pub(super) fn is_unnamed(described: &Map<String, Value>) -> bool {
    described.get(PROVISIONAL_NAME).is_some_and(|name| name.is_string() && Some(name) == described.get("name"))
}

/// A folder being made holds this until its description is written: the process making it, and
/// its conversation once it has one. What a box that stopped partway left is cleared as the next
/// one starts (`clear_unmade`), so a bot is made whole or not at all.
const MAKING: &str = ".making";

/// This box process, as its markers name it: random, so a later process given the same process
/// id never takes another's making for its own.
fn this_box() -> &'static str {
    static THIS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    THIS.get_or_init(new_id)
}

fn making_of(folder: &Path) -> Option<(String, Option<String>)> {
    let kept: Value = serde_json::from_str(&kuvo_store::files::text_of(&folder.join(MAKING))?).ok()?;
    Some((kept["by"].as_str()?.to_owned(), kept["session"].as_str().map(str::to_owned)))
}

fn mark_making(folder: &Path, session: Option<&str>) -> std::io::Result<()> {
    let kept = json!({"by": this_box(), "session": session});
    kuvo_store::files::write_atomic(&folder.join(MAKING), kept.to_string().as_bytes())
}

/// Whether this box is making the bot in `folder` now.
pub(super) fn being_made(folder: &Path) -> bool {
    making_of(folder).is_some_and(|(by, _)| by == this_box())
}

impl super::Bots {
    /// As the box starts: what a making cut short left (a box that stopped partway) is gone, its
    /// folder and its conversation; one whose description was written keeps all of it.
    pub(super) async fn clear_unmade(&self) {
        let mut cleared = false;
        for id in crate::wakes::folder::names(&self.inner.bots) {
            let folder = self.inner.bots.join(&id);
            if !matches!(self.inner.run.join("bots-deleting").join(format!("{id}.json")).try_exists(), Ok(false)) {
                continue;
            }
            let Some((by, session)) = making_of(&folder) else { continue };
            if by == this_box() {
                continue;
            }
            // (Kept only where its description reads whole: one cut short while written goes too.)
            if super::here::BotHere::read(&self.inner.bots, &id).is_none() {
                // (Its folder stays until its conversation is gone: tried again at the next start.)
                if let Some(session) = session
                    && !self.inner.engine.work_engine().delete_agent_session(&session).await
                {
                    continue;
                }
                match std::fs::remove_dir_all(&folder) {
                    Ok(()) => cleared = true,
                    Err(error) => eprintln!("Kuvo could not clear a bot whose making was cut short: {error}"),
                }
            } else {
                let _ = std::fs::remove_file(folder.join(MAKING));
            }
        }
        if cleared {
            self.changed();
        }
    }
}

/// The welcome bot being made: its id, its setup and whether it's made past the getting-started
/// steps (a setup that had finished them before it received Chief).
#[derive(Clone, Copy)]
pub(super) struct Primary<'a> {
    pub id: &'a str,
    pub setup: &'a str,
    pub ready: bool,
}

/// Which bot is being made: one of its own id, the one a card planned, or Chief.
#[derive(Clone, Copy)]
pub(super) enum MadeAs<'a> {
    New,
    Planned(&'a str),
    Primary(Primary<'a>),
}

impl<'a> MadeAs<'a> {
    fn primary(self) -> Option<Primary<'a>> {
        match self {
            Self::Primary(primary) => Some(primary),
            _ => None,
        }
    }

    fn is_new(self) -> bool {
        matches!(self, Self::New)
    }

    fn id(self) -> String {
        match self {
            Self::New => new_id(),
            Self::Planned(id) => id.to_owned(),
            Self::Primary(primary) => primary.id.to_owned(),
        }
    }
}

/// What a bot is made with, once it's checked.
struct Making<'a> {
    id: &'a str,
    name: &'a str,
    folder: &'a PathBuf,
    directory: &'a str,
    project: Option<&'a str>,
    model: &'a Value,
    look: &'a Value,
    personality: Option<(&'a str, &'a str)>,
    job: Option<&'a Job>,
    setup: Option<Setup>,
    primary: Option<&'a str>,
    ready: bool,
    /// A card asked for it, and says how its first work goes.
    planned: bool,
    /// Nobody named it: it's called `name` until it names itself.
    provisional: bool,
}

/// The entered job, kept as a short line plus the full details. Keep the previous composer
/// wording for callers supplying a line; a details-only input is sent without a generated label.
pub(super) fn typed_job(given: &Value) -> Result<Option<(Job, String)>, &'static str> {
    let (line, details) = if let Some(details) = given.as_str() {
        ("", details)
    } else {
        let line = given.get("line").and_then(Value::as_str);
        let details = given.get("details").and_then(Value::as_str);
        if line.is_none() && details.is_none() {
            return Ok(None);
        }
        (line.unwrap_or_default(), details.unwrap_or_default())
    };
    let first = first_message_of(line, details);
    let details = trimmed(details).to_owned();
    if details.chars().count() > 8_000 {
        return Err("That job is too long to keep: shorten its details.");
    }
    let line = if trimmed(line).is_empty() {
        let first_line = details
            .lines()
            .find(|line| !trimmed(line).is_empty())
            .unwrap_or_default();
        job_line(&plain_name(first_line))
            .chars()
            .take(200)
            .collect()
    } else {
        let line = job_line(&plain_name(line));
        if line.chars().count() > 200 {
            return Err("Say what it does in a few words: that line is too long.");
        }
        line
    };
    Ok(Some((Job { line, details }, first)))
}

/// Whether a value counts as given, as JavaScript tests it.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// What a bot made for another part of this box comes with (the Marketplace's Add Agent): its job,
/// and what's put in its folder before its conversation is made (`folder`, then the folder it
/// works in).
pub struct Setup {
    pub job: super::job::Job,
    pub prepare: kuvo_services::marketplace::bots::Prepare,
}

/// Requests' answers, shared by every copy of the bots.
pub type SharedRequests = Arc<Mutex<Requests>>;
