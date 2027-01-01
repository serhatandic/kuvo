//! The session's ask routes also carry cards owned by the resident's services.

use std::{future::Future, pin::Pin, sync::Arc};

use kuvo_protocol::routes::types::{
    GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemOther as ProposalCard,
    GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemPermission as PermissionCard,
    GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemBrowser as SignInCard,
    GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemVault as VaultCard,
};
use kuvo_server::{DispatchRequest, Refusal};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub type AskResult<'a, T> = Pin<Box<dyn Future<Output = Result<T, Refusal>> + Send + 'a>>;

pub enum ExternalCard {
    Vault(VaultCard),
    Reset(PermissionCard),
    Project(PermissionCard),
    Mac(PermissionCard),
    Browser(PermissionCard),
    SignIn(SignInCard),
    Proposal(ProposalCard),
}

impl ExternalCard {
    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Vault(card) => &card.id,
            Self::SignIn(card) => &card.id,
            Self::Proposal(card) => &card.id,
            Self::Reset(card) | Self::Project(card) | Self::Mac(card) | Self::Browser(card) => &card.id,
        }
    }

    pub(crate) fn session(&self) -> &str {
        match self {
            Self::Vault(card) => &card.session,
            Self::SignIn(card) => &card.session,
            Self::Proposal(card) => &card.session,
            Self::Reset(card) | Self::Project(card) | Self::Mac(card) | Self::Browser(card) => &card.session,
        }
    }

    pub(crate) fn encode(&self) -> serde_json::Value {
        match self {
            Self::Vault(card) => serde_json::json!(card),
            Self::SignIn(card) => serde_json::json!(card),
            Self::Proposal(card) => serde_json::json!(card),
            Self::Reset(card) | Self::Project(card) | Self::Mac(card) | Self::Browser(card) => serde_json::json!(card),
        }
    }
}

pub struct ExternalAsk {
    pub at: u64,
    pub card: ExternalCard,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExternalAskKind {
    Vault,
    Reset,
    Project,
    Mac,
    Browser,
    /// What an agent proposes for the person to approve (a skill, a setting).
    Proposal,
}

#[derive(Clone)]
pub struct ExternalWaiting {
    pub posted: bool,
    pub id: String,
    pub session: String,
    /// Local reminder recipient in addition to the conversation showing the card.
    pub child: Option<String>,
    pub at: u64,
    pub kind: ExternalAskKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExternalDecision {
    Once,
    Always,
    Reject,
}

/// The action on a step. Undo on an offer dismisses it, Restore takes back that dismissal.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProposalPress { Undo, Show, Restore }

pub struct ExternalReply<'a> {
    pub kind: ExternalAskKind,
    pub session: &'a str,
    pub id: &'a str,
    pub decision: ExternalDecision,
    pub sign_in: Option<&'a serde_json::Value>,
    pub item: Option<&'a str>,
    /// Where new projects go, picked on a project's card.
    pub folder: Option<&'a serde_json::Value>,
    /// The whole answer, for a proposal: the version it saw and the texts changed.
    pub given: &'a serde_json::Value,
    pub request: &'a DispatchRequest,
    pub cancel: &'a CancellationToken,
}

/// The owning service validates the live grant and consumes the ask together.
/// Vault proofs stay with the services that hold the asks.
pub trait ExternalAsks: Send + Sync {
    /// Only for a verified local tool call. Never use the client's list: it
    /// includes other sessions' cards and may contain private answer fields.
    fn open_for<'a>(&'a self, session: &'a str) -> crate::AgentCall<'a, Vec<(String, String)>>;
    fn withdraw<'a>(&'a self, session: &'a str, id: &'a str) -> crate::AgentCall<'a, bool>;
    fn list<'a>(
        &'a self,
        sessions: &'a [String],
        viewer: &'a DispatchRequest,
    ) -> AskResult<'a, Vec<ExternalAsk>>;
    fn reply<'a>(&'a self, answer: ExternalReply<'a>) -> AskResult<'a, ()>;
    fn waiting(&self) -> watch::Receiver<Arc<Vec<ExternalWaiting>>>;
    fn waiting_in(&self, session: &str) -> bool {
        self.waiting().borrow().iter().any(|ask| ask.session == session)
    }

    /// A Mac permission belongs to this computer, even when the conversation moves.
    fn withdraw_mac_request<'a>(&'a self, _session: &'a str) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(std::future::ready(()))
    }
    /// A proposal turned down, open again.
    fn reopen(&self, _session: &str, _id: &str) -> Result<(), Refusal> {
        Err(Refusal::new(http::StatusCode::NOT_FOUND, "It isn’t here any more."))
    }
    fn press<'a>(&'a self, _session: &'a str, _id: &'a str, _action: ProposalPress) -> AskResult<'a, ()> {
        Box::pin(async { Err(Refusal::new(http::StatusCode::NOT_FOUND, "It isn’t here any more.")) })
    }
    /// What an agent did at once in `session` that can be taken back (`Proposals::takes_back`).
    fn takes_back(&self, _session: &str) -> Vec<serde_json::Value> {
        Vec::new()
    }
    /// Why some of what `session` asks here couldn't be read, so `list` isn't all there is; none
    /// where it is.
    fn unreadable<'a>(
        &'a self,
        _session: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async { None })
    }
    /// Why `item`, one a vault ask's card no longer offers, can't be given now (its vault locked,
    /// the item gone); none where the card's own answers say why not.
    fn item_refusal<'a>(
        &'a self,
        _item: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Refusal>> + Send + 'a>> {
        Box::pin(async { None })
    }
}

impl crate::Engine {
    pub async fn my_asks(&self, caller: &crate::ActiveTool, args: &serde_json::Value) -> Result<String, String> {
        let session = &caller.session;
        let asks = self.external_asks.as_ref().ok_or("Kuvo isn't ready yet.")?;
        if args.as_object().is_some_and(|args| args.is_empty()) {
            let mut open = asks.open_for(session).await.map_err(|_| "Kuvo couldn't check your open requests.")?;
            open.sort_unstable();
            let mut lines: Vec<_> = open.into_iter().map(|(id, title)| {
                let title = crate::ask_reason(&title).unwrap_or_else(|| "Request".into());
                format!("{id}  {title}")
            }).collect();
            if let Some(why) = asks.unreadable(session).await {
                lines.push(why);
            }
            return Ok(if lines.is_empty() { "Nothing open.".into() } else { lines.join("\n") });
        }
        let id = args["id"].as_str().map(str::trim).filter(|v| !v.is_empty())
            .ok_or("Give the ID from my_asks.")?;
        let why = args["why"].as_str().and_then(crate::ask_reason)
            .ok_or("Say briefly why you no longer need it.")?;
        if !asks.withdraw(session, id).await.map_err(|_| "Kuvo couldn't withdraw the request.")? {
            return Err(if id.starts_with("q_") {
                "That request isn't open for you. A Vault answer may still be taking effect."
            } else {
                "That request isn't open for you."
            }.into());
        }
        // The card and its closing line belong to the conversation the
        // child works for. Only the verified caller can withdraw it here.
        self.taken_back(&caller.root, id, Some(&why)).await?;
        Ok("Request withdrawn.".into())
    }

    /// One quiet notice. It can't wake the agent or be answered.
    pub async fn taken_back(&self, session: &str, id: &str, why: Option<&str>) -> Result<(), String> {
        let wake = self.agents_wake_engine().ok_or("Request withdrawn. Couldn't leave a line in the chat.")?;
        let line = why.map_or_else(|| "Taken back".to_owned(), |why| format!("Taken back · {why}"));
        let key = format!("msg_withdraw{}", crate::disk::key(session, id));
        wake.keep_line(session, &key, line, None).await
            .map_err(|error| format!("Request withdrawn. Couldn't leave a line in the chat: {error}"))
    }

    pub(crate) async fn withdraw_mac_request(&self, session: &str) {
        if let Some(asks) = &self.external_asks {
            asks.withdraw_mac_request(session).await;
        }
    }

    /// Include posted questions and service cards, even when no turn is running.
    pub fn waiting_in(&self, session: &str) -> bool {
        self.agent_sessions.get().is_some_and(|source| source.waiting_in(session))
            || self.external_asks.as_ref().is_some_and(|source| source.waiting_in(session))
    }

    pub fn with_external_asks(mut self, source: Arc<dyn ExternalAsks>) -> Self {
        self.external_asks = Some(source);
        self
    }
}
