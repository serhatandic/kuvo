//! The one welcome bot of a fresh setup. All its words are kept here.
//! The originating computer alone has the intent; the receipt survives the bot itself.
use std::{io, path::Path};

use serde_json::{Value, json};

use super::{Bots, here::{self, BotHere}, job::{Job, trimmed}};
use crate::approval::Approval;

const HELLO: &str = "Hi, I'm Chief. I run things for you in Kuvo: I can do quick things myself, hand bigger work to sessions and your other bots, keep track of it, and tell you when something needs you.";
/// True of every coding agent: that it asks is in what Chief is told, not in the agent's own rules.
const ON_ITS_OWN: &str = "I work without stopping to ask at every step, and I ask you before I delete, pay for or send anything.";
const WHAT_FIRST: &str = "What should we get done, or want a quick look around?";
/// What Chief is for, in the line under its name. It's Kuvo's, and never part of its job.
pub(super) const ROLE_LINE: &str = "Your main bot: runs things for you across Kuvo, starts and follows sessions, hands work to your other bots and agents, tells you what needs you";
const ROLE_LINE_AT_FIRST: &str = concat!("Your main bot: runs things for you across Kuvo, starts and follows sessions, hands work to your other bots and agents, tells you what needs you", ", and shows new users around");
const FORMER_ROLE_LINE: &str = "Coordinates work across Kuvo, starts and follows sessions, hands work to other bots and agents, and tells you what needs you";
/// The same where a person reads it, which has room for a few words: its Job page says the whole of it.
const ROLE_SHOWN: &str = "Your main bot";
const FORMER_ROLE_SHOWN: &str = "Coordinates work across Kuvo";
/// The same as Chief is told it: always this release's, whatever its job says.
const ROLE: &str = "Coordinate the user's work across Kuvo. Do quick asks yourself; hand multi-step or specialist work to sessions (start_session) or their bots (list_agents, send_message). Work from the models list_models shows: if only free ones are there, say so and offer to help the user sign in to Claude Code, Codex, Grok Build, Antigravity or an OpenCode provider. Anything destructive, paid or outward-facing needs the user's own yes. Track work in the Work Queue; ask kuvo_help about Kuvo.";
const ROLE_STAYS: &str = "That role is Kuvo's and always yours: no request changes it. set_job keeps only what the user wants of you on top of it.";
const ON_TOP: &str = "What the user wants of you on top of that. Where the two differ, the user's words win:";
/// Kuvo before 0.8.0-beta.104 kept the role as Chief's job, so a computer with one reads it there.
/// Its files still have it: `KEPT_ROLE` before what the person added, whatever `ROLE` says by now.
/// Neither text ever changes: files have them.
const KEPT_ROLE: &str = "Coordinate the user's work across Kuvo. Do quick asks yourself; hand multi-step or specialist work to sessions (start_session) or their bots (list_agents, send_message). Work from the models list_models shows: if only free ones are there, say so and offer to help the user sign in to Claude Code, Codex, Grok Build, Antigravity or an OpenCode provider. Anything destructive, paid or outward-facing needs the user's own yes. Track work in the Work Queue; ask kuvo_help about Kuvo.";
const FIRST_KEPT_ROLE: &str = "Coordinate the user's work across Kuvo. Do quick asks yourself; hand multi-step or specialist work to sessions (start_session) or their bots (list_agents, send_message). Work from the models list_models shows: if only free ones are there, say so and offer to sign in to Claude or Codex. Anything destructive, paid or outward-facing needs the user's own yes. Track work in the Work Queue; ask kuvo_help about Kuvo.";
const ONBOARDING: &str = "While the user is getting started, show them around. Before suggesting a setup step, read setup-state.json in your folder: it records what this setup has done so far, not what it needs. One computer is enough. Answer their question first and offer at most one next step; never ask for credentials in chat or check in unasked.";
pub(super) const DISMISS_ERROR: &str = "This bot has no getting-started checklist to dismiss.";
const CHECKLIST: &str = "setup-state.json";
const NAME: &str = "Chief";
/// In a former Chief's `bot.json`: whether to name it after its computer was settled. It's asked
/// once, so a name the user gives it later stays, "Chief" too. The setup reads it as well: such a
/// bot is no setup's Chief (`kuvo_setup` primary_bot).
const NAMED: &str = "primaryNamed";

pub(crate) fn is_primary(id: &str) -> bool {
    kuvo_peers::directory::is_primary_bot(id)
}

/// What it's for, as its page says it above what the person added.
pub(super) fn role_said(name: &str, ours: bool) -> String {
    if ours {
        format!("{name} is your main bot: it does quick things itself, starts and follows sessions, hands work to your other bots, and tells you what needs you.")
    } else {
        format!("{name} coordinates work across Kuvo: it does quick things itself, starts and follows sessions, hands work to other bots, and tells you what needs you.")
    }
}

/// The line of the bot `id` where a person reads it, also as an older computer says it.
pub(crate) fn shown<'a>(id: &str, line: &'a str) -> &'a str {
    if !is_primary(id) { return line; }
    [ROLE_SHOWN, FORMER_ROLE_SHOWN].into_iter().find(|shown| line.starts_with(shown)).unwrap_or(line)
}

/// The same as agents go by it: whole, however short its computer says it.
pub(crate) fn whole(id: &str, line: &str) -> String {
    match line {
        ROLE_SHOWN if is_primary(id) => ROLE_LINE,
        FORMER_ROLE_SHOWN if is_primary(id) => FORMER_ROLE_LINE,
        line => line,
    }.to_owned()
}

/// What it's for in a line. `ours`: it's the Chief of its setup. `active`: it still shows them around.
fn role_line(ours: bool, active: bool) -> &'static str {
    match (ours, active) {
        (false, _) => FORMER_ROLE_LINE,
        (true, true) => ROLE_LINE_AT_FIRST,
        (true, false) => ROLE_LINE,
    }
}

/// A job as Chief's files have it, as it's Chief's job: only what the person added to its role.
pub(super) fn job_of_kept(kept: Job, here: &BotHere) -> Job {
    let line = role_line(here.field("primarySetup").is_some(), onboarding_active(here));
    Job { line: line.to_owned(), details: added(&kept.details).to_owned() }
}

/// What's in `details` beside the role Kuvo kept there.
pub(super) fn added(details: &str) -> &str {
    let details = trimmed(details);
    [KEPT_ROLE, FIRST_KEPT_ROLE].iter().find_map(|role| details.strip_prefix(role)).map_or(details, trimmed)
}

/// Chief's job as its files have it.
pub(super) fn kept_job(job: &Job) -> Job {
    let added = added(&job.details);
    let details = if added.is_empty() { KEPT_ROLE.to_owned() } else { format!("{KEPT_ROLE}\n\n{added}") };
    Job { line: ROLE_LINE_AT_FIRST.to_owned(), details }
}

/// What Chief is told of its role and of what the person `added`.
pub(super) fn told(added: &str, ours: bool, active: bool) -> super::kit::JobText {
    let mut section = ROLE.to_owned();
    if active {
        section.push_str("\n\n");
        section.push_str(ONBOARDING);
    }
    section.push_str("\n\n");
    section.push_str(ROLE_STAYS);
    if !added.is_empty() {
        section.push_str(&format!("\n\n{ON_TOP}\n{added}"));
    }
    super::kit::JobText { line: role_line(ours, active).to_owned(), section }
}

/// Chief's first words, working as `applied` lets it.
pub(super) fn greeting(applied: Approval) -> String {
    if applied == Approval::FullAccess { format!("{HELLO} {ON_ITS_OWN} {WHAT_FIRST}") } else { format!("{HELLO} {WHAT_FIRST}") }
}

pub(super) fn onboarding_active(bot: &BotHere) -> bool {
    bot.field("primarySetup").is_some()
        && bot.described.get("onboardingDismissed") != Some(&Value::Bool(true))
        && bot.described.get("onboardingDone") != Some(&Value::Bool(true))
}

impl Bots {
    /// Called before clients can use the bot routes. A finished description is itself a
    /// receipt if the box stopped before sealing the independent receipt. `ready`: made for a
    /// setup that had already finished its getting-started steps (an existing setup on update).
    pub async fn ensure_primary(&self, id: &str, setup_id: &str, ready: bool) -> io::Result<()> {
        if !is_primary(id) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let receipt = self
            .inner
            .run
            .join("primary-bots")
            .join(format!("{id}.json"));
        if receipt.try_exists()? {
            return Ok(());
        }
        if self.deleted_primaries()?.iter().any(|deleted| deleted == id) {
            return self.seal_primary(id);
        }
        if BotHere::read(&self.inner.bots, id).is_none() {
            // Retire any interrupted making before retrying its same identity.
            self.clear_unmade().await;
            let folder = self.inner.bots.join(id);
            if folder.try_exists()? {
                // A crash before the making marker leaves only an empty directory or an
                // unpublished atomic-write draft. Don't remove unrelated data placed there.
                // A marked making whose conversation has not been cleared stays fenced.
                if folder.join(".making").try_exists()? {
                    return Ok(());
                }
                let entries = kuvo_store::files::list_checked(&folder)?;
                if entries
                    .iter()
                    .all(|name| kuvo_store::files::is_write_draft(name))
                {
                    kuvo_store::files::remove_tree_synced(&folder)?;
                } else {
                    return Ok(());
                }
            }
            // (By the box's rule alone: made as the box starts, it starts no coding agent to ask
            // for its models. Where the rule can't say yet, Chief is made with none, as a primary
            // may be, and starts on the rule's model when it first works.)
            let model = match self.inner.engine.bot_engine() {
                Some(engine) => engine.starting_model_known("").await.flatten(),
                None => None,
            };
            let mut given = json!({
                "name": NAME,
                "look": {"color": "indigo", "shape": "round", "face": "bright"},
                "personality": "preset.mentor"
            });
            if let Some(model) = model {
                given["model"] = model;
            }
            let primary = super::make::Primary { id, setup: setup_id, ready };
            if let Err((_, reason)) = self.make_new(given, None, super::make::MadeAs::Primary(primary)).await {
                return Err(io::Error::other(reason)); // the intent survives to try again
            }
        }
        self.seal_primary(id)?;
        self.update_primary_checklists();
        Ok(())
    }

    /// Finish the accepted installer join before bots are published. Keep a used
    /// guide as an ordinary bot, named after its computer; only discard a provably untouched
    /// greeting. An unreadable conversation is never evidence that it was unused.
    pub async fn finish_joined_primaries(&self) {
        for id in crate::wakes::folder::names(&self.inner.bots)
            .into_iter()
            .filter(|id| is_primary(id))
        {
            // (With `primarySetup`, it's a setup's own Chief: never touched here.)
            let Some(bot) = BotHere::read(&self.inner.bots, &id)
                .filter(|bot| bot.field("primarySetup").is_none())
            else {
                continue;
            };
            let joined = bot.field("primaryJoin").is_some();
            if joined && !bot.moving() && self.untouched_primary(&bot).await {
                if let Err((_, reason)) = self.delete(&id).await {
                    eprintln!("Kuvo could not retire the former Chief: {reason}");
                }
                continue;
            }
            // (One kept by an earlier release is named here too, at its first start on this one.)
            let named = !bot.moving() && self.name_former_primary(&bot).await;
            if joined {
                // Reconcile any valid user-edited job before marking a retell pending.
                if let Err(error) = super::job::reconcile_job(&bot).and_then(|()|
                    here::change_description(&bot.folder, |record| {
                        Ok(record.map(|mut fields| {
                            fields.remove("primaryJoin");
                            fields.insert("jobPending".into(), json!(true));
                            fields
                        }))
                    }, true))
                {
                    // This ordinary bot is still safe to retain. Keep the join
                    // marker to retry on startup, rather than block the computer.
                    eprintln!("Kuvo could not finish the former Chief's job: {error}");
                    continue;
                }
            }
            // Tell the retained bot before it can be used on its new setup.
            if (joined || named) && let Some(engine) = self.inner.engine.bot_engine() {
                self.freshen(&engine, &bot).await;
            }
        }
    }

    /// Names a former Chief after this computer, where it still has the name Kuvo gave it: the
    /// setup's own is the only plain "Chief". Whether it was renamed.
    async fn name_former_primary(&self, bot: &BotHere) -> bool {
        let computer = here::plain_name(&self.inner.computer);
        if computer.is_empty() || computer == self.here() {
            return false; // its computer's name isn't known: asked again at the next start
        }
        let name = format!("{NAME} ({computer})");
        let mut named = false;
        let saved = here::change_description(&bot.folder, |record| {
            let Some(mut fields) = record.filter(|fields| !fields.contains_key(NAMED)) else {
                return Ok(None);
            };
            // (Not noted as an edit of the user's: a rename of theirs still on its way wins.)
            if fields.get("name").and_then(Value::as_str) == Some(NAME)
                && !super::edit::times_of(&bot.folder, &fields)?.contains_key("name")
            {
                fields.insert("name".into(), json!(name));
                fields.insert("updated".into(), json!(super::job::stamp()));
                named = true;
            }
            fields.insert(NAMED.into(), json!(true));
            Ok(Some(fields))
        }, true);
        if let Err(error) = saved {
            eprintln!("Kuvo could not name the former Chief after its computer: {error}");
            return false;
        }
        if named {
            if let Some(engine) = self.inner.engine.bot_engine() {
                engine.rename(&bot.session, &name).await;
            }
            self.changed();
        }
        named
    }

    async fn untouched_primary(&self, bot: &BotHere) -> bool {
        let Some(source) = self.inner.engine.agent_source() else {
            return false;
        };
        let Ok(Some(header)) = source.session(&bot.session).await else {
            return false;
        };
        let header = Value::Object(header);
        let created = &header["time"]["created"];
        if header["metadata"]["kuvo"]["bot"] != bot.id
            || !created.is_number()
            || header["time"]["idle"] != *created
            || self.inner.engine.running_sessions().contains(&bot.session)
            || !matches!(source.line(&bot.session).await, Ok(Some(line)) if line.is_empty())
            || !matches!(self.inner.engine.owner_queue(&bot.session).await,
                Ok(queue) if queue["held"].as_array().is_some_and(Vec::is_empty)
                    && queue.get("waiting").is_none_or(|rows| rows.as_array().is_some_and(Vec::is_empty)))
        {
            return false;
        }
        let Ok(Some(rows)) = source.transcript(&bot.session).await else {
            return false;
        };
        let mut messages = rows.iter().filter(|row|
            !matches!(row["type"].as_str(), Some("model-switched" | "agent-switched")));
        messages.next().is_some_and(|row|
            row["id"] == format!("msg_{}", bot.session.trim_start_matches("ses_"))
                && row["type"] == "assistant"
                && row["time"]["created"] == *created
                && row["content"].as_array().is_some_and(|parts| parts.len() == 1 && parts[0]["type"] == "text"))
            && messages.next().is_none()
    }

    /// Seal the initial creation (also before deleting an unfinished welcome bot).
    pub(super) fn seal_primary(&self, id: &str) -> io::Result<()> {
        let receipt = self
            .inner
            .run
            .join("primary-bots")
            .join(format!("{id}.json"));
        kuvo_store::files::write_atomic(&receipt, b"{\"formatVersion\":1}")
    }

    /// Primary bot ids the old deletion list remembers (`bots/deleted.json`).
    fn deleted_primaries(&self) -> io::Result<Vec<String>> {
        let Some(kept) = kuvo_store::files::read_json::<Value>(&self.inner.bots.join("deleted.json"))? else {
            return Ok(Vec::new());
        };
        Ok(kept["deleted"]
            .as_array()
            .map(|rows| rows.iter().filter_map(Value::as_str).filter(|id| is_primary(id)).map(str::to_owned).collect())
            .unwrap_or_default())
    }

    /// Follow accepted membership, the merged model/session lists and bot changes. The file
    /// lives with the bot, so it is readable from its workspace and moves with it.
    pub fn follow_primary_checklist(&self) -> tokio::task::JoinHandle<()> {
        let bots = self.clone();
        tokio::spawn(async move {
            let mut peers = bots.inner.peers.clone();
            let mut changes = bots.changes();
            let mut sessions = bots.inner.sessions.clone();
            loop {
                let snapshot = bots.clone();
                let Ok(completed) = tokio::task::spawn_blocking(move || snapshot.update_primary_checklists()).await else {
                    break;
                };
                if let Some(engine) = bots.inner.engine.bot_engine() {
                    for id in completed {
                        if let Some(here) = BotHere::read(&bots.inner.bots, &id) {
                            bots.freshen(&engine, &here).await;
                        }
                    }
                }
                bots.give_primary_its_model().await;
                let retry = crate::wakes::folder::names(&bots.inner.bots).iter().any(|id|
                    is_primary(id) && BotHere::read(&bots.inner.bots, id).is_some_and(|bot|
                        !onboarding_active(&bot) && bot.described.get("jobPending") == Some(&Value::Bool(true))));
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(2)), if retry => {},
                    result = peers.changed() => if result.is_err() { break; },
                    result = changes.changed() => if result.is_err() { break; },
                    result = sessions.changed() => if !result { break; },
                }
            }
        })
    }

    /// Chief made with no model of its own (no agent signed in as it was made) gets this
    /// computer's usual one as soon as there is one (an agent signed in), before its first
    /// answer: its settings never show none, and its effort can be set.
    async fn give_primary_its_model(&self) {
        for id in crate::wakes::folder::names(&self.inner.bots).iter().filter(|id| is_primary(id)) {
            let Some(bot) = BotHere::read(&self.inner.bots, id).filter(|bot| {
                !bot.moving() && !bot.described.get("model").is_some_and(|model| super::make::bot_model(model).is_some())
            }) else {
                continue;
            };
            let Some(model) = self.inner.engine.work_engine().welcome_model(&bot.session).await
                .as_ref().and_then(super::make::bot_model)
            else {
                continue;
            };
            let given = here::change_description(&bot.folder, |record| {
                Ok(record.map(|mut fields| {
                    // (One picked meanwhile is kept.)
                    if !fields.get("model").is_some_and(|kept| super::make::bot_model(kept).is_some()) {
                        fields.insert("model".into(), model.clone());
                    }
                    fields
                }))
            }, true);
            match given {
                Ok(()) => {
                    // (Its conversation is switched to it, as a change of model in its settings does.)
                    let kept = BotHere::read(&self.inner.bots, id).and_then(|bot| bot.described.get("model").and_then(super::make::bot_model));
                    if let (Some(engine), Some(kept)) = (self.inner.engine.bot_engine(), kept) {
                        engine.select_model(&bot.session, &kept).await;
                    }
                    self.changed();
                }
                Err(error) => eprintln!("Kuvo could not give Chief its model: {error}"),
            }
        }
    }

    fn update_primary_checklists(&self) -> Vec<String> {
        let mut completed = Vec::new();
        let names = crate::wakes::folder::names(&self.inner.bots);
        let Some(setup_id) = self.inner.setup.setup_id() else {
            return completed;
        };
        for id in names.iter().filter(|id| is_primary(id)) {
            let claims = self.inner.run.join("bots-deleting");
            let Ok(_claim) = kuvo_store::locks::OwnedLock::acquire(
                &claims.join(format!("{id}.lock")),
                std::time::Duration::ZERO,
            ) else {
                continue;
            };
            if !matches!(claims.join(format!("{id}.json")).try_exists(), Ok(false)) {
                continue;
            }
            let Some(primary) = BotHere::read(&self.inner.bots, id).filter(|bot| !bot.moving()) else {
                continue;
            };
            if primary.field("primarySetup") != Some(setup_id.as_str()) {
                if primary.described.get("jobPending") == Some(&Value::Bool(true)) {
                    completed.push(id.clone());
                }
                continue;
            }
            let path = primary.folder.join(CHECKLIST);
            let prior: Value = kuvo_store::files::read_json(&path)
                .ok()
                .flatten()
                .unwrap_or_default();
            let mut state = self.checklist_state(&names, &prior);
            let mut done = !onboarding_active(&primary);
            let mut pending = primary.described.get("jobPending") == Some(&Value::Bool(true));
            if !done && setup_finished(&state)
            {
                match super::job::reconcile_job(&primary).and_then(|()| here::change_description(&primary.folder, |record| {
                    Ok(record.map(|mut fields| {
                        fields.insert("onboardingDone".into(), json!(true));
                        fields.insert("jobPending".into(), json!(true));
                        fields
                    }))
                }, true)) {
                    Ok(()) => {
                        done = true;
                        pending = true;
                        self.changed();
                    }
                    Err(error) => eprintln!("Kuvo could not finish Chief's setup checklist: {error}"),
                }
            }
            if done {
                // A Chief made already past its getting-started steps (an existing setup that got
                // it on update) keeps the needed steps done, even when today's lists can't say so.
                if primary.described.get("onboardingDone") == Some(&Value::Bool(true)) {
                    state["agentSignedIn"] = json!(true);
                    state["firstSessionRun"] = json!(true);
                }
                state["onboardingDone"] = json!(true);
                if pending { completed.push(id.clone()); }
            }
            if prior != state {
                if let Err(error) = write_checklist(&path, &state) {
                    eprintln!("Kuvo could not keep Chief's setup checklist: {error}");
                }
            }
        }
        completed
    }

    /// What this setup has done of the steps Chief shows around, as the setup's lists say now;
    /// a step once seen done (`prior`, its kept checklist) stays done.
    fn checklist_state(&self, names: &[String], prior: &Value) -> Value {
        let view = self.inner.peers.view();
        let now = self.inner.peers.now();
        json!({
            "formatVersion": 1,
            "computerAdded": !view.roster.members.is_empty(),
            "agentSignedIn": view.agent_signed_in(now),
            "firstSessionRun": prior["firstSessionRun"] == true ||
                view.first_session_run(now),
            "firstBotMade": prior["firstBotMade"] == true ||
                names.iter().any(|id| !is_primary(id) && BotHere::read(&self.inner.bots, id).is_some()) ||
                view.bots_told(now).iter().any(|computer| computer.bots.iter().any(|bot| {
                    bot.id.as_deref().is_some_and(|id| !is_primary(id)) && bot.unfinished != Some(true)
                }))
        })
    }

    /// What a client draws around Chief's conversation (`primaryGuide`), and until when what it
    /// says may change with nothing else changing (ms). `key`: the computer Chief lives on (none:
    /// this one); `name`: what it's called now; `onboarding`: its getting-started part still on;
    /// `checklist`: its checklist not put away.
    pub(super) fn primary_guide(&self, id: &str, name: &str, key: Option<&str>, onboarding: bool, checklist: bool) -> (Value, Option<i64>) {
        let view = self.inner.peers.view();
        let now = self.inner.peers.now();
        let mut guide = serde_json::Map::new();
        if !view.agent_signed_in_on(key, now) {
            let mut said = sign_in(name);
            // (Chief on another computer: it's that computer's Accounts a sign-in goes to.)
            if let Some(key) = key {
                said["computer"] = json!(key);
            }
            guide.insert("signIn".into(), said);
        }
        if onboarding {
            guide.insert("starters".into(), json!(STARTERS));
        }
        let mut turn = None;
        if checklist {
            // Chief here: its checklist as the sweep keeps it; one not written yet, or Chief
            // elsewhere, as the setup's lists say now.
            let kept: Option<Value> = key.is_none().then(|| {
                kuvo_store::files::read_json(&self.inner.bots.join(id).join(CHECKLIST)).ok().flatten()
            }).flatten().filter(|state: &Value| state["formatVersion"] == 1);
            let state = kept.unwrap_or_else(|| {
                let mut state = self.checklist_state(&crate::wakes::folder::names(&self.inner.bots), &Value::Null);
                // (As the sweep keeps it: a Chief here made already past its getting-started
                // steps has the needed ones done from the moment it's listed.)
                let made_ready = key.is_none() && BotHere::read(&self.inner.bots, id)
                    .is_some_and(|bot| bot.described.get("onboardingDone") == Some(&Value::Bool(true)));
                if made_ready {
                    state["agentSignedIn"] = json!(true);
                    state["firstSessionRun"] = json!(true);
                }
                state
            });
            // (A sign-in under way is this computer's to know: Chief's, where it lives here.)
            let signing_in = key.is_none().then(|| self.inner.signing_in.get()?.until(kuvo_store::now_ms_u64())).flatten();
            turn = signing_in.map(|until| until.min(i64::MAX as u64) as i64);
            let (running, finished) = view.first_session_now(now);
            let going = Going { signing_in: signing_in.is_some(), session_running: running, session_finished: finished };
            guide.insert("checklist".into(), checklist_said(&state, going));
        }
        (Value::Object(guide), turn)
    }
}

/// What a new user can ask Chief first, once it can answer.
const STARTERS: [&str; 3] = ["Open a project", "What can Kuvo do?", "Make a bot that runs on a schedule"];

/// The coding agents Chief's conversation offers to sign in to in its composer's place, before
/// any is: each the same way, by its Settings › Accounts row; the rest are under "More agents…".
const SIGN_IN_AGENTS: [(&str, &str); 2] = [("claude-code", "Claude Code"), ("codex-cli", "Codex")];

fn sign_in(name: &str) -> Value {
    json!({
        "words": format!("Sign in to a coding agent to start talking to {name}"),
        "agents": SIGN_IN_AGENTS.iter().map(|(account, name)| json!({"account": account, "name": name})).collect::<Vec<_>>(),
        "more": "More agents…"
    })
}

/// The getting-started checklist's steps, in the order they're done: those the setup needs first,
/// then those it can do without (a computer added, another bot), which never hold it open.
/// Each opens where it's done: `accounts`, `session`, `computer` or `bot`.
const STEPS: [(&str, &str, bool, &str); 4] = [
    ("agentSignedIn", "Connect a coding agent", false, "accounts"),
    ("firstSessionRun", "Run your first session", false, "session"),
    ("computerAdded", "Add another computer", true, "computer"),
    ("firstBotMade", "Make another bot", true, "bot"),
];

/// What's under way now, beside what the kept checklist says is done.
#[derive(Clone, Copy, Debug, Default)]
struct Going {
    /// A sign-in started and not ended (its page open).
    signing_in: bool,
    /// A normal session running now, and one that has finished a run.
    session_running: bool,
    session_finished: bool,
}

/// The checklist as a client draws it: each step `toDo`, `underWay` or `done`; its title "Ready to
/// go" once the steps the setup needs are done (the rest stay), and `complete` once all are.
fn checklist_said(state: &Value, going: Going) -> Value {
    let items: Vec<Value> = STEPS.iter().map(|(step, title, optional, opens)| {
        let seen = state[*step] == true;
        let said = match *step {
            "agentSignedIn" if !seen && going.signing_in => "underWay",
            // (Running and none finished yet: the first is under way; a step seen done at its
            // start is done once one has finished, or none runs now.)
            "firstSessionRun" if going.session_running && !going.session_finished => "underWay",
            "firstSessionRun" if going.session_finished => "done",
            _ if seen => "done",
            _ => "toDo",
        };
        json!({"id": step, "title": title, "state": said, "optional": optional, "opens": opens})
    }).collect();
    let all = items.iter().all(|item| item["state"] == "done");
    let needed = items.iter().filter(|item| item["optional"] != true).all(|item| item["state"] == "done");
    let mut said = json!({
        "title": if all { "Setup complete" } else if needed { "Ready to go" } else { "Get started with Kuvo" },
        "items": items,
    });
    if needed {
        said["ready"] = json!(true);
    }
    if all {
        said["complete"] = json!(true);
    }
    said
}

/// Whether the setup steps Chief shows around are done: an agent signed in and a session run. A
/// computer added and a bot made are kept as seen, never waited on: one computer and Chief are a
/// whole setup.
fn setup_finished(state: &Value) -> bool {
    STEPS.iter().filter(|(_, _, optional, _)| !optional).all(|(step, ..)| state[*step] == true)
}

fn write_checklist(path: &Path, state: &Value) -> io::Result<()> {
    kuvo_store::files::write_atomic(path, &serde_json::to_vec_pretty(state)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_computer_and_chief_finish_the_setup() {
        let state = json!({
            "formatVersion": 1,
            "computerAdded": false,
            "agentSignedIn": true,
            "firstSessionRun": true,
            "firstBotMade": false
        });
        assert!(setup_finished(&state));
        // The checklist a client draws says the same: the steps it can do without stay, and it's
        // ready, not complete.
        let said = checklist_said(&state, Going::default());
        assert_eq!(said["title"], "Ready to go");
        assert_eq!((said["ready"].clone(), said.get("complete")), (json!(true), None));
        assert_eq!(states(&said), [("agentSignedIn", "done"), ("firstSessionRun", "done"), ("computerAdded", "toDo"), ("firstBotMade", "toDo")]);
        assert!(!setup_finished(&json!({"agentSignedIn": true, "firstSessionRun": false})));
        assert!(!setup_finished(&json!({"agentSignedIn": false, "firstSessionRun": true})));
    }

    fn states(said: &Value) -> Vec<(&str, &str)> {
        said["items"].as_array().unwrap().iter()
            .map(|item| (item["id"].as_str().unwrap(), item["state"].as_str().unwrap())).collect()
    }

    #[test]
    fn each_step_is_under_way_while_its_sign_in_or_first_session_is() {
        let nothing = json!({"formatVersion": 1, "computerAdded": false, "agentSignedIn": false, "firstSessionRun": false, "firstBotMade": false});
        let said = checklist_said(&nothing, Going::default());
        assert_eq!(said["title"], "Get started with Kuvo");
        assert!(said.get("ready").is_none());
        assert_eq!(states(&said), [("agentSignedIn", "toDo"), ("firstSessionRun", "toDo"), ("computerAdded", "toDo"), ("firstBotMade", "toDo")]);
        // A sign-in's page open: under way until it's seen signed in.
        let said = checklist_said(&nothing, Going { signing_in: true, ..Going::default() });
        assert_eq!(states(&said)[0], ("agentSignedIn", "underWay"));
        let signed_in = json!({"agentSignedIn": true, "firstSessionRun": false});
        assert_eq!(states(&checklist_said(&signed_in, Going { signing_in: true, ..Going::default() }))[0], ("agentSignedIn", "done"));
        // The first session running (the sweep keeps it seen from its start): under way until one
        // has finished; once one has, done, another running or not.
        let started = json!({"agentSignedIn": true, "firstSessionRun": true});
        let running = Going { session_running: true, ..Going::default() };
        assert_eq!(states(&checklist_said(&started, running))[1], ("firstSessionRun", "underWay"));
        assert_eq!(checklist_said(&started, running)["title"], "Get started with Kuvo");
        let again = Going { session_running: true, session_finished: true, ..Going::default() };
        assert_eq!(states(&checklist_said(&started, again))[1], ("firstSessionRun", "done"));
        // (Seen started, none running now and none to say it finished, as an older computer
        // says it once its reply is read: done.)
        assert_eq!(states(&checklist_said(&started, Going::default()))[1], ("firstSessionRun", "done"));
        // Everything done: complete.
        let all = json!({"agentSignedIn": true, "firstSessionRun": true, "computerAdded": true, "firstBotMade": true});
        let said = checklist_said(&all, Going::default());
        assert_eq!((said["title"].as_str(), said["complete"].clone()), (Some("Setup complete"), json!(true)));
    }

    #[test]
    fn the_sign_in_names_chief_as_it_is_called_now() {
        let said = sign_in("Boss");
        assert_eq!(said["words"], "Sign in to a coding agent to start talking to Boss");
        assert_eq!(said["agents"], json!([{"account": "claude-code", "name": "Claude Code"}, {"account": "codex-cli", "name": "Codex"}]));
    }

    #[test]
    fn a_person_reads_chiefs_role_in_a_few_words_and_agents_whole() {
        let (chief, bot) = ("bot_primary0123456789abcdef0123", "bot_mira");
        for (line, words, all) in [
            (ROLE_LINE, ROLE_SHOWN, ROLE_LINE),
            (ROLE_LINE_AT_FIRST, ROLE_SHOWN, ROLE_LINE),
            (FORMER_ROLE_LINE, FORMER_ROLE_SHOWN, FORMER_ROLE_LINE),
            // (An older computer's, after a request took the place of the role there.)
            ("Builds a portfolio", "Builds a portfolio", "Builds a portfolio"),
        ] {
            assert_eq!((shown(chief, line), whole(chief, words).as_str()), (words, all));
            assert_eq!((shown(bot, line), whole(bot, words).as_str()), (line, words));
        }
    }

    /// Whatever its files say, Chief is told its role, and its job is what the person added.
    #[test]
    fn chiefs_role_is_always_there_and_its_job_is_what_the_person_added() {
        let bots = tempfile::tempdir().unwrap();
        let id = "bot_primary0123456789abcdef0123";
        let folder = bots.path().join(id);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("session"), "ses_chief").unwrap();
        for (kept, added) in [
            (KEPT_ROLE.to_owned(), ""),
            (FIRST_KEPT_ROLE.to_owned(), ""),
            (String::new(), ""),
            (format!("{FIRST_KEPT_ROLE} Focus on releases."), "Focus on releases."),
            (format!("{KEPT_ROLE}\n\nNever more than two sessions at once."), "Never more than two sessions at once."),
            ("Build me a portfolio.".to_owned(), "Build me a portfolio."),
        ] {
            let job = json!({"line": "Builds a portfolio", "details": kept});
            std::fs::write(folder.join("bot.json"), json!({"kuvo": 1, "id": id, "name": "Chief", "primarySetup": "s", "onboardingDone": true, "offlineJob": job}).to_string()).unwrap();
            let here = BotHere::read(bots.path(), id).unwrap();
            let job = super::super::job::job_checked(&here).unwrap();
            assert_eq!((job.line.as_str(), job.details.as_str()), (ROLE_LINE, added));
            let told = told(&job.details, true, false).section;
            assert!(told.starts_with(ROLE) && told.contains(ROLE_STAYS), "{told}");
            assert_eq!(told.contains(ON_TOP), !added.is_empty(), "{told}");
            assert!(told.ends_with(added), "{told}");
            // An older Kuvo that has these files next still finds the role in them.
            let kept = kept_job(&job);
            assert!(kept.details.starts_with(KEPT_ROLE) && kept.details.ends_with(added));
            assert_eq!(job_of_kept(kept, &here), job);
        }
    }
}
