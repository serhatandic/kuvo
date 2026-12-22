//! `settings_read` and `settings_change`: this computer's settings, as its own pages have them.
//! What an agent may change by itself is decided there (`kuvo_services::settings`), from the
//! setting alone: a conversation's mode, or whoever its agent says asked, changes nothing.

use kuvo_services::settings::{AgentSettings, Asked};
use serde_json::{Map, Value};

use super::{Caller, refused, said};
use crate::work::{Work, watch::tools::Said};

const STARTING: &str = "Kuvo is still starting on this computer. Try again in a moment.";

impl Work {
    pub fn attach_agent_settings(&self, settings: AgentSettings) {
        let _ = self.agent_settings.set(settings);
    }

    pub(super) async fn settings_read_tool(&self, args: &Map<String, Value>) -> Said {
        let Some(settings) = self.agent_settings.get() else {
            return refused(STARTING);
        };
        settings.read(args).await.map_or_else(refused, said)
    }

    pub(super) async fn settings_change_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let Some(settings) = self.agent_settings.get() else {
            return refused(STARTING);
        };
        if caller.is_none() {
            return refused("Only a conversation on this computer can change its settings.");
        }
        match settings.change(args).await {
            Asked::Done(words) => said(words),
            Asked::Refused(why) => refused(why),
            Asked::Card(wanted) => refused(format!("{} is for the person to decide, and Kuvo can't ask them here yet. Tell them where it is.", wanted.title)),
        }
    }
}
