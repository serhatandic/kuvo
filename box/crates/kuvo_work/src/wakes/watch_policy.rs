//! A watch is approved for one command. Keep only a digest of the explicit
//! Ask rules that applied, so a new matching rule stops even an old watch.
use super::{Places, folder::text};
use kuvo_agents::permissions::{
    Decision, NOT_ALLOWED, Resources, external_directory_pattern, folder_outside,
};
use kuvo_store::wakes::Place;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub(super) const PAUSED: &str = "Settings › Permissions now hold this check back";

pub(super) struct Check {
    pub directory: PathBuf,
    pub outside: Option<String>,
    pub consent: Option<String>,
}

impl Places {
    pub(super) fn watch_directory(&self, place: &Place) -> PathBuf {
        let folder = self.folder(place);
        [
            place.directory.clone().into(),
            text(&folder.join("directory")).into(),
            folder,
            self.home.clone(),
        ]
        .into_iter()
        .find(|directory: &PathBuf| directory.is_absolute() && directory.is_dir())
        .unwrap_or_default()
    }
}

pub(super) async fn weigh(
    home: &Path,
    data: &Value,
    directory: PathBuf,
    command: &str,
) -> Result<Check, &'static str> {
    let rules = Resources::load(home, data)
        .await
        .map_err(|_| "Kuvo couldn’t check Settings › Permissions.")?;
    let outside = folder_outside(rules.directory(), &directory)
        .then(|| external_directory_pattern(&directory));
    let mut asks = Vec::new();
    for (action, name) in std::iter::once(("shell", command)).chain(
        outside
            .as_deref()
            .map(|folder| ("external_directory", folder)),
    ) {
        match rules.decision(action, &[name.into()]) {
            Some(Decision::Deny) => return Err(NOT_ALLOWED),
            Some(Decision::Ask) => {
                let matching = rules.asks_for(action, name);
                if matching.is_empty() {
                    return Err(NOT_ALLOWED);
                }
                asks.extend(matching);
            }
            None => {}
        }
    }
    let consent = if asks.is_empty() {
        None
    } else {
        let bytes = serde_json::to_vec(&(command, &directory, asks)).map_err(|_| NOT_ALLOWED)?;
        Some(hex::encode(Sha256::digest(bytes)))
    };
    Ok(Check {
        directory,
        outside,
        consent,
    })
}
