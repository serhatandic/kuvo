//! A computer's backups, as its own box says them (PROTOCOL.md, "Backups"): one row in its words
//! (`kuvo/box/backups/status` `row`), and Back Up Now where it offers one.

use serde::Deserialize;
use serde_json::json;

use crate::areas::CardWord;
use crate::client::BoxClient;
use crate::transport::Request;
use crate::error::Result;

/// The box serves backup status (`kuvo/box/backups/status`).
pub const BACKUP_STATUS: &str = "box.backups.status";

/// How a computer's backups stand, as its row draws them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupTone {
    /// Backed up, or on its way to the first.
    Calm,
    /// The last try failed: drawn amber.
    Warning,
    /// Backups aren't set up: one muted line.
    #[default]
    #[serde(other)]
    Off,
}

/// What the row offers: Back Up Now, or Try Again after a failure.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BackupAction {
    pub id: String,
    pub label: String,
}

/// A computer's one backup row, in its box's words.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BackupRow {
    #[serde(default)]
    pub tone: BackupTone,
    /// Its words, each a word as a usage card's are: a moment's `as: "day"` is "Today at 04:00".
    #[serde(default, deserialize_with = "crate::areas::readable")]
    pub words: Vec<CardWord>,
    /// One is under way now: read again shortly.
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub action: Option<BackupAction>,
}

impl BoxClient {
    /// This computer's backup row, as its box says it; none from a box that doesn't serve backup
    /// status, or doesn't say a row (an older one).
    pub fn backup_row(&self) -> Result<Option<BackupRow>> {
        if !self.has_feature(BACKUP_STATUS)? {
            return Ok(None);
        }
        #[derive(Deserialize)]
        struct Status {
            #[serde(default)]
            row: Option<BackupRow>,
        }
        Ok(self.get::<Status>("kuvo/box/backups/status")?.row)
    }

    /// Starts a backup now, as the row offered it (`kuvo/box/backups/now {start}`): answered at
    /// once, whether it started.
    pub fn back_up_now(&self) -> Result<bool> {
        #[derive(Deserialize)]
        struct Started {
            #[serde(default)]
            started: bool,
        }
        Ok(self.value::<Started>(&Request::post("kuvo/box/backups/now", json!({ "start": true })))?.started)
    }
}
