//! The move's local conversation port: the coding agents' file inventory. (The engine's own
//! conversations, which an export and import moved, are gone with the engine place.)

use kuvo_agents::session_store::carry::{Carrying, DestinationAccount};
use kuvo_engine::{AgentMove, MoveEngineError};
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
}

impl Session {
    pub(super) fn carrying(&self) -> Option<&Carrying> {
        match self {
            Self::Agent(port) => Some(&port.carrying),
        }
    }
}

macro_rules! either {
    ($(fn $method:ident($($argument:ident:$kind:ty),*) -> $answer:ty;)*) => {
        impl Session { $(pub(super) async fn $method(&self,$($argument:$kind),*) -> Result<$answer,MoveEngineError> {
            match self {
                Self::Agent(port) => port.sessions.$method($($argument),*).await,
            }
        })* }
    };
}
either! {
    fn lookup(session:&str) -> Option<Value>;
    fn recent_messages(session:&str, limit:u8) -> Option<Vec<Value>>;
    fn settle(sessions:&[String]) -> ();
    fn check_waits(sessions:&[String], accepts:bool) -> ();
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
        }
    }
    pub(super) async fn ready(&self) -> Result<(), MoveEngineError> {
        match self {
            Self::Agent(_) => Ok(()),
        }
    }
    pub(super) async fn model_needs(&self, model: &Value) -> Option<Value> {
        match self {
            Self::Agent(port) => port.sessions.model_needs(model).await,
        }
    }

    pub(super) async fn destination_account(
        &self,
        provider: &str,
    ) -> Result<DestinationAccount, MoveEngineError> {
        match self {
            Self::Agent(port) => Ok(port.carrying.destination_account(provider).await),
        }
    }
    // (An engine conversation's export and import: none is left to move.)
    pub(super) async fn export_tree(&self, _root: &str) -> Result<Vec<Value>, MoveEngineError> {
        Err(MoveEngineError::Unavailable)
    }
    pub(super) async fn import(
        &self,
        _exported: &Value,
        _directory: &Path,
        _receipt: &str,
    ) -> Result<(), MoveEngineError> {
        Err(MoveEngineError::Unavailable)
    }
    pub(super) async fn discard_import(&self, _id: &str, _receipt: &str) -> Result<bool, MoveEngineError> {
        Err(MoveEngineError::Unavailable)
    }
}
