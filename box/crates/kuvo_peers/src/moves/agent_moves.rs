//! The move's local conversation port. Legacy imports remain separate from the
//! native agents' file inventory and do not start a model engine for a native lane.

use kuvo_agents::session_store::carry::{Carrying, DestinationAccount};
use kuvo_engine::{AgentMove, MoveEngineError, SessionMove};
use serde_json::Value;
use std::{collections::BTreeMap, io, path::Path, sync::Arc};

#[derive(Clone)]
pub struct AgentMoves {
    pub sessions: AgentMove,
    pub carrying: Carrying,
    pub bots: Arc<dyn BotMovePort>,
}

pub struct BotMove {
    pub root: String,
    pub name: String,
    pub model: Option<kuvo_agents::session_store::carry::ModelSelection>,
    pub project: bool,
}

pub trait BotMovePort: Send + Sync {
    fn inspect(&self, id: &str) -> Option<BotMove>;
    fn arrived(
        &self,
        id: &str,
        root: &str,
        model: Option<&kuvo_agents::session_store::carry::ModelSelection>,
        came: Option<&kuvo_agents::session_store::carry::ModelSelection>,
    ) -> io::Result<()>;
}

pub(super) enum Session {
    Agent(AgentMoves),
    Legacy(SessionMove),
}

impl Session {
    pub(super) fn legacy(&self) -> Result<&SessionMove, MoveEngineError> {
        match self {
            Self::Legacy(port) => Ok(port),
            Self::Agent(_) => Err(MoveEngineError::Unavailable),
        }
    }
    pub(super) fn carrying(&self) -> Option<&Carrying> {
        match self {
            Self::Agent(port) => Some(&port.carrying),
            Self::Legacy(_) => None,
        }
    }
}

macro_rules! either {
    ($(fn $method:ident($($argument:ident:$kind:ty),*) -> $answer:ty;)*) => {
        impl Session { $(pub(super) async fn $method(&self,$($argument:$kind),*) -> Result<$answer,MoveEngineError> {
            match self {
                Self::Agent(port) => port.sessions.$method($($argument),*).await,
                Self::Legacy(port) => port.$method($($argument),*).await,
            }
        })* }
    };
}
either! {
    fn lookup(session:&str) -> Option<Value>;
    fn recent_messages(session:&str, limit:u8) -> Option<Vec<Value>>;
    fn settle(sessions:&[String]) -> ();
    fn queue_snapshot(sessions:&[String]) -> BTreeMap<String,Value>;
    fn place_queues(sessions:&[String], queues:BTreeMap<String,Value>) -> Vec<String>;
    fn forget_queues(session:&str) -> ();
    fn remove_retired(session:&str) -> ();
    fn activate_queues(move_id:&str, sessions:&[String]) -> ();
    fn moved_instruction(session:&str, words:&str) -> ();
}

impl Session {
    pub(super) async fn prepare(&self, session: &str) -> Result<(), MoveEngineError> {
        match self {
            Self::Agent(port) => port.sessions.prepare(session).await,
            Self::Legacy(_) => Ok(()),
        }
    }
    pub(super) async fn ready(&self) -> Result<(), MoveEngineError> {
        match self {
            Self::Agent(_) => Ok(()),
            Self::Legacy(port) => port.ready().await,
        }
    }
    pub(super) async fn destination_account(
        &self,
        provider: &str,
    ) -> Result<DestinationAccount, MoveEngineError> {
        match self {
            Self::Agent(port) => Ok(port.carrying.destination_account(provider).await),
            Self::Legacy(port) => port.sign_in_needed(provider).await.map(|needed| {
                if needed {
                    DestinationAccount::NeedsModelSignIn
                } else {
                    DestinationAccount::Ready
                }
            }),
        }
    }
    pub(super) async fn export_tree(&self, root: &str) -> Result<Vec<Value>, MoveEngineError> {
        self.legacy()?.export_tree(root).await
    }
    pub(super) async fn import(
        &self,
        exported: &Value,
        directory: &Path,
        receipt: &str,
    ) -> Result<(), MoveEngineError> {
        self.legacy()?.import(exported, directory, receipt).await
    }
    pub(super) async fn discard_import(
        &self,
        id: &str,
        receipt: &str,
    ) -> Result<bool, MoveEngineError> {
        self.legacy()?.discard_import(id, receipt).await
    }
}
