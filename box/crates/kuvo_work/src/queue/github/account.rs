//! Whether this computer is signed in to GitHub for Work Queue, as last known. GitHub CLI is asked
//! where somebody looks or the queue reads GitHub; what it answered is kept, so starting Kuvo and
//! telling the other computers ask nothing.

use super::command::{self, AccountRevision, Answered, Unread};
use crate::queue::store::{self, Store};
use kuvo_store::format::ObjectFormat;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::watch;

const FORMAT: ObjectFormat = ObjectFormat::additive("GitHub account");
const HOST: &str = "github.com";

#[derive(Clone)]
pub(in crate::queue) struct Account {
    file: Arc<PathBuf>,
    changed: watch::Sender<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    /// GitHub CLI's accounts as they were then: with others, the answer is about something else.
    account: AccountRevision,
    signed_in: bool,
}

impl Account {
    pub fn new(store: &Store) -> Self {
        Self { file: Arc::new(store.root.join("github-account.json")), changed: watch::channel(0).0 }
    }

    /// Told each time it's known to have changed.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// As GitHub CLI last answered. Where it hasn't for the accounts it has now (signed in or out in
    /// a terminal, say), as it lists them.
    pub fn known(&self) -> bool {
        self.kept(&command::account_revision()).unwrap_or_else(command::lists_account)
    }

    fn kept(&self, account: &AccountRevision) -> Option<bool> {
        let fields = store::read(&self.file, FORMAT).ok()??;
        let kept: Kept = serde_json::from_value(Value::Object(fields)).ok()?;
        (kept.account == *account).then_some(kept.signed_in)
    }

    /// GitHub CLI answered for the accounts it had as it was asked (`account`).
    pub(super) async fn found(&self, account: AccountRevision, signed_in: bool) {
        let this = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if account != command::account_revision() || this.kept(&account) == Some(signed_in) {
                return;
            }
            let before = this.known();
            if let Ok(Value::Object(fields)) = serde_json::to_value(Kept { account, signed_in })
                && let Err(error) = store::write(&this.file, FORMAT, fields)
            {
                eprintln!("keeping how GitHub for Work Queue is signed in: {error}");
            }
            if before != signed_in {
                this.changed.send_modify(|revision| *revision = revision.wrapping_add(1));
            }
        })
        .await;
    }

    /// Asks GitHub, whose answer says whether this computer is signed in too.
    pub(super) async fn ask(&self, host: &str, query: String) -> Result<Answered, Unread> {
        let account = command::account_revision();
        let answer = command::ask(host, query).await;
        let signed_in = match &answer {
            Ok(_) => Some(true),
            Err(Unread::SignedOut) => Some(false),
            Err(_) => None,
        };
        if let Some(signed_in) = signed_in.filter(|_| host == HOST) {
            self.found(account, signed_in).await;
        }
        answer
    }
}
