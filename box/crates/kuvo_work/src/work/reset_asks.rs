//! COMPAT(2027-03-11): Short-lived, single-use approvals for spending a plan reset. The session card and the
//! legacy work ask routes read the same pending request; neither can spend it twice.
//! Goes when all supported peers, clients and rollback releases use the replacement.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use kuvo_engine::{ExternalAsk, ExternalAskKind, ExternalCard, ExternalDecision, ExternalWaiting};
use kuvo_protocol::routes::types::GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemPermission as PermissionCard;
use kuvo_services::usage::resets::Resets;
use serde_json::{Value, json};
use tokio::{
    sync::{oneshot, watch},
    time::Instant,
};

use tokio_util::sync::CancellationToken;

type Outcome = (String, bool);
type Refused = (u16, String);

const PREFIX: &str = "wak_reset_";

pub(super) fn reset_id(id: &str) -> bool {
    id.starts_with(PREFIX)
}

struct Pending {
    row: Value,
    until: Instant,
    cancel: CancellationToken,
    answer: oneshot::Sender<Outcome>,
}

impl Pending {
    fn live(&self) -> bool {
        self.until > Instant::now() && !self.cancel.is_cancelled()
    }
}

struct Inner {
    pending: Mutex<BTreeMap<String, Pending>>,
    waiting: watch::Sender<Arc<Vec<ExternalWaiting>>>,
    resets: OnceLock<Resets>,
}

#[derive(Clone)]
pub struct ResetAsks(Arc<Inner>);

impl Default for ResetAsks {
    fn default() -> Self {
        Self(Arc::new(Inner {
            pending: Mutex::default(),
            waiting: watch::channel(Arc::new(Vec::new())).0,
            resets: OnceLock::new(),
        }))
    }
}

// If the tool stops waiting (including a cancelled turn), its old card is no longer actionable.
struct WithdrawOnDrop(ResetAsks, String);

impl Drop for WithdrawOnDrop {
    fn drop(&mut self) {
        self.0.take(&self.1, None);
    }
}

impl ResetAsks {
    pub fn attach(&self, resets: Resets) {
        let _ = self.0.resets.set(resets);
    }

    pub fn waiting(&self) -> watch::Receiver<Arc<Vec<ExternalWaiting>>> {
        self.0.waiting.subscribe()
    }

    fn changed(&self, pending: &BTreeMap<String, Pending>) {
        self.0.waiting.send_replace(Arc::new(
            pending
                .values()
                .filter(|p| p.live())
                .map(|p| ExternalWaiting {
                    id: p.row["id"].as_str().unwrap_or_default().into(),
                    session: p.row["session"].as_str().unwrap_or_default().into(),
                    at: p.row["at"].as_u64().unwrap_or_default(),
                    kind: ExternalAskKind::Reset,
                    posted: false,
                })
                .collect(),
        ));
    }

    fn take(&self, id: &str, session: Option<&str>) -> Option<Pending> {
        let mut pending = self.0.pending.lock().expect("reset asks");
        if session.is_some_and(|s| pending.get(id).is_none_or(|p| p.row["session"] != s)) {
            return None;
        }
        let taken = pending.remove(id);
        if taken.is_some() {
            self.changed(&pending);
        }
        taken
    }

    pub fn rows(&self) -> Vec<Value> {
        self.0
            .pending
            .lock()
            .expect("reset asks")
            .values()
            .filter(|p| p.live())
            .map(|p| p.row.clone())
            .collect()
    }

    pub fn cards(&self, sessions: &[String]) -> Vec<ExternalAsk> {
        self.rows().into_iter().filter_map(|row| {
            let session = row["session"].as_str()?;
            if !sessions.iter().any(|id| id == session) { return None; }
            let choice = |answer, title| json!({"answer":answer,"title":title,"named":null,"placeholder":null,"help":null,"spoken":null});
            let card: PermissionCard = serde_json::from_value(json!({
                "id":row["id"], "session":session, "kind":"permission",
                "title":row["words"]["title"], "message":row["words"]["body"],
                "command":null, "files":[], "resources":[],
                "choices":[choice("once","Use Reset"),choice("reject","Don't Allow")]
            })).expect("reset card");
            Some(ExternalAsk {
                at: row["at"].as_u64()?,
                card: ExternalCard::Reset(card),
            })
        }).collect()
    }

    pub(super) async fn ask(
        &self,
        session: &str,
        name: &str,
        bot: Option<&str>,
        reset: Value,
        wait: Duration,
        cancel: &CancellationToken,
    ) -> Outcome {
        if cancel.is_cancelled() {
            return ("The reset ask was withdrawn.".into(), true);
        }
        let mut bytes = [0u8; 12];
        if getrandom::fill(&mut bytes).is_err() {
            return ("Couldn't ask the user for a reset.".into(), true);
        }
        let id = format!("{PREFIX}{}", hex::encode(bytes));
        let at = kuvo_store::now_ms();
        let until = Instant::now() + wait;
        let account = reset["account"].as_str().unwrap_or_default();
        let mut row = json!({
            "id":id, "action":"resetLimits", "session":session, "name":name, "project":account,
            "folderName":"", "folder":null, "reset":reset, "at":at,
            "words":{"title":format!("{name} asks to use a reset"),"body":format!("Use 1 of {}'s {} available rate-limit resets.", account, reset["count"])}
        });
        if let Some(bot) = bot {
            row["bot"] = json!(bot);
        }
        let (answer, mut heard) = oneshot::channel();
        {
            let mut pending = self.0.pending.lock().expect("reset asks");
            if pending.values().any(|p| {
                p.live()
                    && p.row["session"] == session
                    && p.row["reset"]["row"] == row["reset"]["row"]
            }) {
                return ("That reset is already asked for.".into(), true);
            }
            pending.insert(
                id.clone(),
                Pending {
                    row,
                    until,
                    cancel: cancel.clone(),
                    answer,
                },
            );
            self.changed(&pending);
        }
        let _withdraw = WithdrawOnDrop(self.clone(), id.clone());
        let gone = || ("The reset ask was withdrawn.".into(), true);
        tokio::select! {
            result = &mut heard => result.unwrap_or_else(|_| gone()),
            () = cancel.cancelled() => {
                if self.take(&id, None).is_some() {
                    gone()
                } else {
                    heard.await.unwrap_or_else(|_| gone())
                }
            },
            () = tokio::time::sleep_until(until) => {
                if self.take(&id, None).is_some() {
                    (format!("The user didn't answer in {} minutes, so the reset ask expired. No reset was used.", wait.as_secs().div_ceil(60)), true)
                } else {
                    // The user answered just before expiry. Once claimed, the answer owns it.
                    heard.await.unwrap_or_else(|_| gone())
                }
            }
        }
    }

    pub(super) fn withdraw(&self, session: &str, account: &str) -> bool {
        let mut pending = self.0.pending.lock().expect("reset asks");
        let before = pending.len();
        pending.retain(|_, p| {
            !(p.row["session"] == session
                && (p.row["reset"]["row"] == account
                    || p.row["reset"]["account"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(account))))
        });
        if before == pending.len() {
            return false;
        }
        self.changed(&pending);
        true
    }

    pub async fn reply(
        &self,
        session: &str,
        id: &str,
        answer: ExternalDecision,
    ) -> Result<(), Refused> {
        let answer = match answer {
            ExternalDecision::Once => "allow",
            ExternalDecision::Reject => "deny",
            ExternalDecision::Always => return Err((400, "Answer once or reject.".into())),
        };
        self.answer(id, Some(session), answer).await.map(drop)
    }

    pub(super) async fn answer(
        &self,
        id: &str,
        session: Option<&str>,
        answer: &str,
    ) -> Result<Value, Refused> {
        if !matches!(answer, "allow" | "always" | "deny") {
            return Err((400, "Answer allow, always or deny.".into()));
        }
        let gone = || (404, "That reset isn't asked any more.".into());
        let pending = self.take(id, session).ok_or_else(gone)?;
        if !pending.live() {
            let text = if pending.cancel.is_cancelled() {
                "The reset ask was withdrawn."
            } else {
                "The reset ask expired. No reset was used."
            };
            let _ = pending.answer.send((text.into(), true));
            return Err(gone());
        }
        let resets = self.0.resets.get().cloned();
        let answer = answer.to_owned();
        // Once claimed, the spend and tool answer finish even if the answering client disconnects.
        tokio::spawn(async move {
            let named = pending.row["project"].as_str().unwrap_or_default();
            let (text, is_error) = if answer == "deny" {
                (
                    format!(
                        "The user said no to using one of {named}'s resets. Don't ask again for it."
                    ),
                    true,
                )
            } else if let Some(resets) = resets {
                resets
                    .spend_for(
                        pending.row["reset"]["row"].as_str().unwrap_or_default(),
                        pending.row["name"].as_str().unwrap_or_default(),
                        answer == "always",
                        false,
                    )
                    .await
            } else {
                (
                    "The coding agents aren't running here, so the reset wasn't used.".into(),
                    true,
                )
            };
            let _ = pending.answer.send((text.clone(), is_error));
            json!({"answer":answer,"text":text,"isError":is_error})
        })
        .await
        .map_err(|error| (500, error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_cancelled_tool_cannot_be_answered_before_its_waiter_wakes() {
        let asks = ResetAsks::default();
        let cancelled = CancellationToken::new();
        let call = asks.ask(
            "ses_bot",
            "Bot",
            Some("bot_reset"),
            json!({"row":"codex","account":"Codex","service":"codex","count":1}),
            Duration::from_secs(60),
            &cancelled,
        );
        tokio::pin!(call);
        // Publish the ask but don't poll its waiting future again until the client answers.
        assert!(futures_util::poll!(&mut call).is_pending());
        let card = asks.rows().pop().unwrap();
        let id = card["id"].as_str().unwrap();
        cancelled.cancel();
        assert!(asks.rows().is_empty());
        assert_eq!(
            asks.reply("ses_bot", id, ExternalDecision::Once)
                .await
                .unwrap_err()
                .0,
            404
        );
        assert_eq!(
            call.await,
            ("The reset ask was withdrawn.".to_owned(), true)
        );
    }
}
