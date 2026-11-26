//! Group chats read their computer's settings on demand. A broken settings file
//! never removes the last rules that were held back.
use crate::approval::Rule;
use jiff::tz::TimeZone;
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub personalities: BTreeMap<String, String>,
    pub identity_note: String,
    pub ask_first: bool,
    pub denies: Vec<Rule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub box_time_zone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

impl Settings {
    pub fn read(home: &Path) -> Option<Self> {
        serde_json::from_slice(&files::read(&home.join("groups/settings.json")).ok()??).ok()
    }

    /// Clock values from older clients never replace the computer's own rules.
    pub fn set_clock(&mut self, zone: Option<String>, locale: Option<String>) {
        self.time_zone = zone;
        self.locale = locale;
    }

    pub fn zone(&self, owned: Option<&str>) -> TimeZone {
        owned
            .or(self.box_time_zone.as_deref())
            .or(self.time_zone.as_deref())
            .and_then(|zone| TimeZone::get(zone).ok())
            .unwrap_or_else(TimeZone::system)
    }

    /// The computer's current rules, when they can be established, replace
    /// only the fields it owns; the user's older clock values stay.
    pub fn updated(&self, mut own: Self) -> Self {
        own.time_zone = self.time_zone.clone();
        own.locale = self.locale.clone();
        own
    }

    pub fn write(&self, home: &Path) -> io::Result<()> {
        let value = serde_json::to_value(self)?;
        let mut value = value;
        value["kuvo"] = 1.into();
        files::write_secret(
            &home.join("groups/settings.json"),
            &serde_json::to_vec_pretty(&value)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_computer_owns_rules_and_the_client_owns_only_its_clock() {
        let home = tempfile::tempdir().unwrap();
        let mut saved = Settings {
            ask_first: true,
            denies: vec![Rule::new("shell", "*", "deny")],
            ..Settings::default()
        };
        saved.set_clock(Some("America/New_York".into()), Some("en-US".into()));
        saved.write(home.path()).unwrap();
        let saved = Settings::read(home.path()).unwrap();
        let new = saved.updated(Settings {
            box_time_zone: Some("Europe/Istanbul".into()),
            ..Settings::default()
        });
        assert_eq!(new.time_zone.as_deref(), Some("America/New_York"));
        assert!(new.denies.is_empty());
        assert_eq!(new.zone(None).iana_name(), Some("Europe/Istanbul"));
        assert_eq!(new.zone(Some("Asia/Tokyo")).iana_name(), Some("Asia/Tokyo"));
    }
}
