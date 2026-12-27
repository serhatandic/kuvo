//! What bots read of this computer's setup: your personalities, your time zone and its link's id.

use kuvo_setup::{PrimaryDecision, SetupHandle};
use serde_json::Value;

pub(crate) struct BotSetup(pub SetupHandle);

impl kuvo_work::bots::setup::Setup for BotSetup {
    fn personalities(&self) -> Option<Vec<Value>> {
        self.0.personalities()
    }

    fn time_zone(&self) -> Option<(String, Option<Vec<u8>>)> {
        self.0.time_zone()
    }

    fn link_id(&self) -> Option<String> {
        self.0.link_id()
    }

    fn setup_id(&self) -> Option<String> {
        self.0.ownership_state().id
    }

    fn primary_coming(&self, made: &dyn Fn(&str) -> bool, reading: bool) -> bool {
        match self.0.primary_decision() {
            PrimaryDecision::None => false,
            PrimaryDecision::AfterWelcome => true,
            PrimaryDecision::Named(id) if self.0.primary_bot().is_some_and(|here| here.id == id) => !made(&id) || reading,
            PrimaryDecision::Named(_) => reading,
        }
    }

    fn own_secret(&self) -> Option<[u8; 32]> {
        self.0.own_secret()
    }
}
