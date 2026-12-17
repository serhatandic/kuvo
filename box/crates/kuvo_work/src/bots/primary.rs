//! The one welcome bot of a fresh setup. All its words are kept here.
//! The originating computer alone has the intent; the receipt survives the bot itself.
use std::{io, path::Path};

use serde_json::{Value, json};

use super::{Bots, here::{self, BotHere}};

pub(super) const GREETING: &str = "Hi, I'm Chief. I run things for you in Kuvo: I can do quick things myself, hand bigger work to sessions and your other bots, keep track of it, and tell you when something needs you. What should we get done, or want a quick look around?";
const MAIN_JOB: &str = "Your main bot: runs things for you across Kuvo, starts and follows sessions, hands work to your other bots and agents, tells you what needs you";
const JOB: &str = concat!("Your main bot: runs things for you across Kuvo, starts and follows sessions, hands work to your other bots and agents, tells you what needs you", ", and shows new users around");
const ORIGINAL_INSTRUCTIONS: &str = "Coordinate the user's work across Kuvo. Do quick asks yourself; hand multi-step or specialist work to sessions (start_session) or their bots (list_agents, send_message). Work from the models list_models shows: if only free ones are there, say so and offer to sign in to Claude or Codex. Anything destructive, paid or outward-facing needs the user's own yes. Track work in the Work Queue; ask kuvo_help about Kuvo.";
const INSTRUCTIONS: &str = "Coordinate the user's work across Kuvo. Do quick asks yourself; hand multi-step or specialist work to sessions (start_session) or their bots (list_agents, send_message). Work from the models list_models shows: if only free ones are there, say so and offer to help the user sign in to Claude Code, Codex, Cursor, Grok, Antigravity or an OpenCode provider. Anything destructive, paid or outward-facing needs the user's own yes. Track work in the Work Queue; ask kuvo_help about Kuvo.";
const ONBOARDING: &str = "While the user is getting started, show them around. Before suggesting a setup step, read setup-state.json in your folder: it records what this setup has done so far, not what it needs. One computer is enough. Answer their question first and offer at most one next step; never ask for credentials in chat or check in unasked.";
pub(super) const DISMISS_ERROR: &str = "This bot has no getting-started checklist to dismiss.";
const CHECKLIST: &str = "setup-state.json";

pub(crate) fn is_primary(id: &str) -> bool {
    kuvo_peers::directory::is_primary_bot(id)
}

/// The setup-only paragraph is not part of the user's editable job. It can
/// disappear without overwriting a job they have changed.
pub(super) fn job_line(line: String, primary: bool, active: bool) -> String {
    if line == JOB && !primary {
        "Coordinates work across Kuvo, starts and follows sessions, hands work to other bots and agents, and tells you what needs you".to_owned()
    } else if line == JOB && !active {
        MAIN_JOB.to_owned()
    } else {
        line
    }
}

pub(super) fn instruction_job(mut job: super::kit::JobText, primary: bool, active: bool) -> super::kit::JobText {
    // Refresh only the original welcome job in the prompt. Leave the saved job alone.
    if job.section == ORIGINAL_INSTRUCTIONS {
        job.section = INSTRUCTIONS.to_owned();
    }
    job.line = job_line(job.line, primary, active);
    if active {
        job.section.push_str("\n\n");
        job.section.push_str(ONBOARDING);
    }
    job
}

pub(super) fn onboarding_active(bot: &BotHere) -> bool {
    bot.field("primarySetup").is_some()
        && bot.described.get("onboardingDismissed") != Some(&Value::Bool(true))
        && bot.described.get("onboardingDone") != Some(&Value::Bool(true))
}

impl Bots {
    /// Called before clients can use the bot routes. A finished description is itself a
    /// receipt if the box stopped before sealing the independent receipt.
    pub async fn ensure_primary(&self, id: &str, setup_id: &str) -> io::Result<()> {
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
                "name": "Chief",
                "look": {"color": "indigo", "shape": "round", "face": "bright"},
                "personality": "preset.mentor",
                "job": {"line": JOB, "details": INSTRUCTIONS}
            });
            if let Some(model) = model {
                given["model"] = model;
            }
            if let Err((_, reason)) = self.make_new(given, None, Some((id, setup_id))).await {
                eprintln!("Kuvo could not make its welcome bot: {reason}");
                return Ok(()); // the intent survives to retry at next startup
            }
        }
        self.seal_primary(id)?;
        self.update_primary_checklists();
        Ok(())
    }

    /// Finish the accepted installer join before bots are published. Keep a used
    /// guide as an ordinary bot; only discard a provably untouched greeting.
    /// An unreadable conversation is never evidence that it was unused.
    pub async fn finish_joined_primaries(&self) {
        for id in crate::wakes::folder::names(&self.inner.bots)
            .into_iter()
            .filter(|id| is_primary(id))
        {
            let Some(bot) = BotHere::read(&self.inner.bots, &id)
                .filter(|bot| bot.field("primaryJoin").is_some())
            else {
                continue;
            };
            if !bot.moving() && self.untouched_primary(&bot).await {
                if let Err((_, reason)) = self.delete(&id).await {
                    eprintln!("Kuvo could not retire the former Chief: {reason}");
                }
            } else {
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
                // Tell the retained bot before it can be used on its new setup.
                if let Some(engine) = self.inner.engine.bot_engine() {
                    self.freshen(&engine, &bot).await;
                }
            }
        }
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
            let view = self.inner.peers.view();
            let now = self.inner.peers.now();
            let elsewhere = view.bots_told(now);
            let path = primary.folder.join(CHECKLIST);
            let prior: Value = kuvo_store::files::read_json(&path)
                .ok()
                .flatten()
                .unwrap_or_default();
            let mut state = json!({
                "formatVersion": 1,
                "computerAdded": !view.roster.members.is_empty(),
                "agentSignedIn": view.agent_signed_in(now),
                "firstSessionRun": prior["firstSessionRun"] == true ||
                    view.first_session_run(now),
                "firstBotMade": prior["firstBotMade"] == true ||
                    names.iter().any(|id| !is_primary(id) && BotHere::read(&self.inner.bots, id).is_some()) ||
                    elsewhere.iter().any(|computer| computer.bots.iter().any(|bot| {
                        bot.id.as_deref().is_some_and(|id| !is_primary(id)) && bot.unfinished != Some(true)
                    }))
            });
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
}

/// Whether the setup steps Chief shows around are done: an agent signed in and a session run. A
/// computer added and a bot made are kept as seen, never waited on: one computer and Chief are a
/// whole setup.
fn setup_finished(state: &Value) -> bool {
    ["agentSignedIn", "firstSessionRun"].iter().all(|step| state[*step] == true)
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
        assert!(!setup_finished(&json!({"agentSignedIn": true, "firstSessionRun": false})));
        assert!(!setup_finished(&json!({"agentSignedIn": false, "firstSessionRun": true})));
    }

    #[test]
    fn only_an_unchanged_welcome_job_gets_current_sign_in_options() {
        let prompt = |section: &str| {
            let job = super::super::kit::JobText { line: JOB.into(), section: section.into() };
            instruction_job(job, true, false).section
        };
        let current = prompt(ORIGINAL_INSTRUCTIONS);
        for name in ["Claude Code", "Codex", "Cursor", "Grok", "Antigravity", "OpenCode"] {
            assert!(current.contains(name));
        }
        let edited = format!("{ORIGINAL_INSTRUCTIONS} Focus on releases.");
        assert_eq!(prompt(&edited), edited);
    }
}
