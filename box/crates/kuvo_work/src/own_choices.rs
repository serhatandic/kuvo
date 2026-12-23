//! What each computer keeps for itself of the setup's choices: how it's kept awake, and whether
//! your other computers may start work on it. Changed from anywhere, it's written where its page does.
use std::path::PathBuf;

use kuvo_services::setup_choices::Own;
use kuvo_setup::choices::{KEEP_AWAKE, OTHER_COMPUTERS};
use serde_json::{Map, Value, json};

use crate::{approval::Approvals, work::WorkSettings};

pub struct OwnChoices {
    pub work: WorkSettings,
    pub approvals: Approvals,
}

impl Own for OwnChoices {
    fn read(&self) -> Map<String, Value> {
        let shown = self.work.shown();
        let mut own = Map::from_iter([(OTHER_COMPUTERS.to_owned(), json!(self.approvals.other_computers_allowed()))]);
        // (Kuvo keeps only a Mac awake.)
        if shown["keepsAwake"].is_boolean() {
            own.insert(KEEP_AWAKE.to_owned(), json!({ "keepsAwake": shown["keepsAwake"], "awakeOnBattery": shown["awakeOnBattery"] }));
        }
        own
    }

    fn write(&self, name: &str, value: &Value) -> Result<(), String> {
        match name {
            KEEP_AWAKE => {
                let mut given = json!({ "keepsAwake": value["keepsAwake"] });
                if value["awakeOnBattery"].is_boolean() {
                    given["awakeOnBattery"] = value["awakeOnBattery"].clone();
                }
                self.work.change(&given).map(drop).map_err(|(_, words)| words)
            }
            OTHER_COMPUTERS => self.approvals.change_access(None, value.as_bool()).map_err(|error| error.to_string()),
            _ => Ok(()),
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        vec![self.work.file().to_owned(), self.approvals.file()]
    }
}
