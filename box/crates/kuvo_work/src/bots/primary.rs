//! The one welcome bot of a fresh setup. All its words are kept here.
//! The originating computer alone has the intent; the receipt survives the bot itself.
use std::{io, path::Path};

use serde_json::{Value, json};

use super::{Bots, here::BotHere, reach};

pub(super) const GREETING: &str = "Hi! I’m Compass, your guide to Kuvo. I can help you connect a coding agent, try your first session, add another computer, or make a bot of your own. You can also ask me how anything works. Where would you like to start?";
const JOB: &str = "Shows you around Kuvo and answers how-to questions";
const INSTRUCTIONS: &str = "You are the user's optional guide to Kuvo. Use kuvo_help first for questions about Kuvo, rather than guessing how a feature works. Read setup-state.json in your own bot folder before suggesting a setup step. It records milestones observed on this setup, not requirements; false means not observed. If a free model is ready, no sign-in is needed just to try a session. One computer is enough. Answer the user's question first; offer at most one relevant next step if useful. Never ask for credentials in chat, change settings, create other bots, start sessions, or set wake-ups without the user's explicit request. Do not send unsolicited check-ins. If the user is happy with their setup, just be available for questions.";
const CHECKLIST: &str = "setup-state.json";

pub(super) fn is_primary(id: &str) -> bool {
    id.strip_prefix("bot_primary")
        .is_some_and(|tail| tail.len() == 20 && tail.bytes().all(|byte| byte.is_ascii_hexdigit()))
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
            let model = match self.inner.engine.bot_engine() {
                Some(engine) => reach::starting_model(&engine).await,
                None => None,
            };
            let mut given = json!({
                "name": "Compass",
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
                if tokio::task::spawn_blocking(move || snapshot.update_primary_checklists())
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::select! {
                    result = peers.changed() => if result.is_err() { break; },
                    result = changes.changed() => if result.is_err() { break; },
                    result = sessions.changed() => if !result { break; },
                }
            }
        })
    }

    fn update_primary_checklists(&self) {
        let names = crate::wakes::folder::names(&self.inner.bots);
        let Some(setup_id) = self.inner.setup.setup_id() else {
            return;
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
            let Some(primary) = BotHere::read(&self.inner.bots, id).filter(|bot| {
                !bot.moving() && bot.field("primarySetup") == Some(setup_id.as_str())
            }) else {
                continue;
            };
            let view = self.inner.peers.view();
            let now = self.inner.peers.now();
            let elsewhere = view.bots_told(now);
            let path = primary.folder.join(CHECKLIST);
            let prior: Value = kuvo_store::files::read_json(&path)
                .ok()
                .flatten()
                .unwrap_or_default();
            let state = json!({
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
            if prior != state {
                if let Err(error) = write_checklist(&path, &state) {
                    eprintln!("Kuvo could not keep the welcome bot's setup checklist: {error}");
                }
            }
        }
    }
}

fn write_checklist(path: &Path, state: &Value) -> io::Result<()> {
    kuvo_store::files::write_atomic(path, &serde_json::to_vec_pretty(state)?)
}
