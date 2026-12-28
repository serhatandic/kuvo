//! The move's local conversation port: the coding agents' file inventory. (The engine's own
//! conversations, which an export and import moved, are gone with the engine place.)

use kuvo_agents::session_store::carry::Carrying;
use kuvo_engine::AgentMove;
use std::{io, sync::Arc};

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
