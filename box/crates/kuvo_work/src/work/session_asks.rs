//! What a tool asks you before it acts (make or clone a project, use a limit reset), as a card in
//! the conversation that asked. The tool returns at once; the ask is kept (`run/work/asks.json`)
//! until you answer, and its answer goes to that conversation as a message, also after a restart.
//! The older `kuvo/work/asks` routes read and answer the same asks.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

use kuvo_engine::{
    ExternalAsk, ExternalAskKind, ExternalCard, ExternalDecision, ExternalWaiting,
};
use kuvo_protocol::routes::types::GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemPermission as PermissionCard;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{
    Work, WorkSettings,
    answers::{being_answered, GONE, Refused},
    asks::{asks_in, project_place},
    projects::shown_path,
};
use crate::bots::here::BotHere;

const RESET: &str = "wak_reset_";

/// The id a new ask to use a limit reset starts with: spending one is consent, which only the app
/// or a paired computer gives.
pub(super) fn reset_prefix() -> &'static str {
    RESET
}

pub(super) fn reset_id(id: &str) -> bool {
    id.starts_with(RESET)
}

pub(super) fn is_reset(ask: &Value) -> bool {
    ask["action"] == "resetLimits"
}

struct Inner {
    file: PathBuf,
    bots: PathBuf,
    settings: WorkSettings,
    waiting: watch::Sender<Arc<Vec<ExternalWaiting>>>,
    /// Who does what's allowed, once it runs. (Weak: the engine holds these asks, and it holds
    /// the engine.)
    work: Mutex<Weak<Work>>,
}

/// The asks waiting on you, for the conversations' cards.
#[derive(Clone)]
pub struct WorkAsks(Arc<Inner>);

impl WorkAsks {
    pub fn new(home: &Path, settings: WorkSettings) -> Self {
        let asks = Self(Arc::new(Inner {
            file: home.join("run/work/asks.json"),
            bots: home.join("bots"),
            settings,
            waiting: watch::channel(Arc::default()).0,
            work: Mutex::default(),
        }));
        asks.changed();
        asks
    }

    /// `work` does what's allowed from here on, for as long as it's kept.
    pub(super) fn attach(&self, work: &Arc<Work>) {
        *self.0.work.lock().expect("work asks") = Arc::downgrade(work);
    }

    pub fn waiting(&self) -> watch::Receiver<Arc<Vec<ExternalWaiting>>> {
        self.0.waiting.subscribe()
    }

    /// Take the same file lock as claim_ask. A claim isn't an open ask,
    /// even if its project is still being cloned.
    pub fn withdraw(&self, session: &str, id: &str) -> std::io::Result<bool> {
        let work = self.0.work.lock().expect("work asks").upgrade()
            .ok_or_else(|| std::io::Error::other("This computer is still starting."))?;
        work.try_change_asks(|asks| {
            let Some(index) = asks.iter().position(|ask| {
                Self::withdrawable(ask, session) && ask["id"] == id
            }) else { return Err((404, GONE.into())) };
            asks.remove(index);
            Ok(true)
        }).or_else(|(status, why)| match status {
            404 => Ok(false),
            _ => Err(std::io::Error::other(why)),
        })
    }

    fn withdrawable(ask: &Value, session: &str) -> bool {
        // An expired claim can still have applied Always before a crash.
        (ask["session"] == session || ask["child"] == session)
            && !ask["answered"].is_object() && !ask["answering"].is_number()
    }

    pub fn open_for(&self, session: &str) -> Vec<(String, String)> {
        self.open().iter().filter(|ask| Self::withdrawable(ask, session)).filter_map(|ask| {
            Some((ask["id"].as_str()?.to_owned(), self.words(ask).0))
        }).collect()
    }

    /// What's asked and not answered, nor being answered now: of bots still here, and of other
    /// conversations.
    pub(super) fn open(&self) -> Vec<Value> {
        let here = |bot: &str| BotHere::read(&self.0.bots, bot).is_some();
        asks_in(&self.0.file)
            .into_iter()
            .filter(|ask| {
                !ask["answered"].is_object()
                    && !being_answered(ask)
                    && ask["bot"].as_str().is_none_or(here)
            })
            .collect()
    }

    /// A deleted conversation's own asks go with it.
    pub fn forget_session(&self, session: &str) {
        if let Some(work) = self.0.work.lock().expect("work asks").upgrade() {
            work.forget_session(session);
        }
    }

    /// Read again and told, as the kept asks change.
    pub(super) fn changed(&self) {
        let open = self
            .open()
            .iter()
            .filter_map(|ask| {
                Some(ExternalWaiting {
                    id: ask["id"].as_str()?.to_owned(),
                    session: ask["session"].as_str()?.to_owned(),
                    child: ask["child"].as_str().map(str::to_owned),
                    at: ask["at"].as_u64().unwrap_or_default(),
                    kind: kind_of(ask),
                    posted: true,
                })
            })
            .collect();
        self.0.waiting.send_replace(Arc::new(open));
    }

    pub fn cards(&self, sessions: &[String]) -> Vec<ExternalAsk> {
        self.open()
            .iter()
            .filter(|ask| sessions.iter().any(|id| ask["session"] == id.as_str()))
            .filter_map(|ask| {
                let card = serde_json::from_value::<PermissionCard>(self.card(ask)).ok()?;
                Some(ExternalAsk {
                    at: ask["at"].as_u64().unwrap_or_default(),
                    card: match kind_of(ask) {
                        ExternalAskKind::Reset => ExternalCard::Reset(card),
                        _ => ExternalCard::Project(card),
                    },
                })
            })
            .collect()
    }

    fn card(&self, ask: &Value) -> Value {
        let choice = |answer, title| {
            json!({"answer":answer,"title":title,"named":null,"placeholder":null,"help":null,"spoken":null})
        };
        let (title, message) = self.words(ask);
        let mut card = json!({
            "id":ask["id"], "session":ask["session"], "kind":"permission", "posted":true,
            "title":title, "message":message, "command":null, "files":[], "resources":[],
            "shown":{"title":title,"line":message,"about":if is_reset(ask) { "reset" } else { "folder" },"waits":false},
        });
        if let Some(why) = ask["why"].as_str() {
            card["shown"]["why"] = json!(why);
        }
        card["choices"] = if is_reset(ask) {
            json!([choice("once", "Use Reset"), choice("reject", "Don't Allow")])
        } else if ask["bot"].is_string() {
            json!([
                choice("once", "Allow Once"),
                choice("always", "Always Allow"),
                choice("reject", "Don't Allow")
            ])
        } else {
            json!([choice("once", "Allow"), choice("reject", "Don't Allow")])
        };
        if needs_folder(ask, &self.0.settings) {
            card["folder"] = json!({
                "label": "New projects go in",
                "path": self.0.settings.offered().display().to_string(),
            });
        }
        card
    }

    /// What an ask's card says: who asks for what, and where it goes.
    pub(super) fn words(&self, ask: &Value) -> (String, String) {
        if is_reset(ask) {
            let words = |field: &str| ask["words"][field].as_str().unwrap_or_default().to_owned();
            return (words("title"), words("body"));
        }
        let text = |field: &str| ask[field].as_str().unwrap_or_default();
        let (asker, project) = (text("name"), text("project"));
        let title = if asker.is_empty() {
            format!("Make the project {project}?")
        } else {
            format!("{asker} asks to make the project {project}")
        };
        let settings = &self.0.settings;
        let shown = |path: &Path| shown_path(&path.to_string_lossy(), settings.account());
        let named = ask["given"]["folder"].as_str().map(PathBuf::from);
        let root = settings.projects_folder().unwrap_or_default();
        let place = named.or_else(|| project_place(project, root.as_deref()));
        let what = match (ask["clone"].as_str(), ask["given"]["git"] == false) {
            (Some(clone), _) => format!("A clone of {clone}"),
            (None, true) => "A plain folder".to_owned(),
            (None, false) => "A new git repository".to_owned(),
        };
        let message = match place {
            Some(place) if ask["clone"].is_null() && place.exists() => {
                format!("Adds the folder {} as it is.", shown(&place))
            }
            Some(place) => format!("{what} in {}.", shown(&place)),
            // (Said in words too: an app from before the card's folder field shows only these.)
            None => format!(
                "{what} in a folder named {}. New projects go in {} unless you choose another folder.",
                text("folderName"),
                shown(&settings.offered())
            ),
        };
        (title, message)
    }

    /// The answer given on the conversation's card. It's back once the answer is taken: what's
    /// allowed is done after (a clone can take minutes), and its conversation is told how it went.
    pub async fn reply(
        &self,
        session: &str,
        id: &str,
        answer: ExternalDecision,
        folder: Option<&Value>,
    ) -> Result<(), Refused> {
        let work = self.0.work.lock().expect("work asks").upgrade();
        let Some(work) = work else {
            return Err((503, "This computer is still starting. Try again in a moment.".into()));
        };
        if !self.open().iter().any(|ask| ask["id"] == id && ask["session"] == session) {
            return Err((404, GONE.into()));
        }
        let answer = match answer {
            ExternalDecision::Once => "allow",
            ExternalDecision::Always => "always",
            ExternalDecision::Reject => "deny",
        };
        let offered = json!(self.0.settings.offered());
        let folder = folder.filter(|folder| !folder.is_null()).unwrap_or(&offered);
        let claimed = work.claim_ask(id, answer, Some(folder), false)?;
        tokio::spawn(async move { work.finish_ask(claimed).await });
        Ok(())
    }
}

/// Whether allowing `ask` also picks the folder new projects go in: none is picked, and it names
/// no folder of its own.
pub(super) fn needs_folder(ask: &Value, settings: &WorkSettings) -> bool {
    !is_reset(ask) && ask["given"]["folder"].is_null() && !matches!(settings.projects_folder(), Ok(Some(_)))
}

fn kind_of(ask: &Value) -> ExternalAskKind {
    if is_reset(ask) { ExternalAskKind::Reset } else { ExternalAskKind::Project }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_and_reset_cards_keep_the_reason_separate_after_reopening() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("run/work");
        std::fs::create_dir_all(&folder).unwrap();
        let mut rows = Vec::new();
        for action in ["makeProject", "cloneProject", "resetLimits"] {
            let mut ask = json!({
                "id":action, "action":action, "project":"Trial", "name":"Scout",
                "session":"ses_a", "late":true, "words":{"title":"Use a reset?", "body":"One left."}
            });
            rows.push(ask.clone());
            ask["why"] = json!("Run the test again.");
            rows.push(ask);
        }
        std::fs::write(folder.join("asks.json"), json!({"asks":rows}).to_string()).unwrap();
        let asks = WorkAsks::new(home.path(), WorkSettings::new(home.path(), home.path(), false));
        let cards = asks.cards(&["ses_a".into()]);
        assert_eq!(cards.len(), 6);
        let encoded = |ask: &ExternalAsk| match &ask.card {
            ExternalCard::Project(card) | ExternalCard::Reset(card) => json!(card),
            _ => unreachable!(),
        };
        for pair in cards.chunks_exact(2) {
            let mut with = encoded(&pair[1]);
            assert_eq!(with["shown"].as_object_mut().unwrap().remove("why"), Some(json!("Run the test again.")));
            assert_eq!(with, encoded(&pair[0]));
        }
    }
}
