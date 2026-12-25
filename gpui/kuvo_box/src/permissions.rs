//! What macOS allows the program a Mac's box runs under (`kuvo/box/permissions`, PROTOCOL.md,
//! "What macOS allows"): the box's facts and words, for a client to draw. The box says each
//! permission's name, the address of its list in System Settings, what to do there, and whether to
//! bring it up now; a client names none itself.

use serde::Deserialize;
use serde_json::json;

use crate::client::BoxClient;
use crate::error::Result;
use crate::transport::Request;

/// What to do where the list in System Settings doesn't have the program: a line, and the words after
/// it that show the program in the Finder.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Missing {
    pub line: String,
    pub link: String,
}

/// One permission, as the box says it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Permission {
    pub id: String,
    /// What System Settings calls it.
    pub name: String,
    /// What agents need it for, in a sentence.
    pub line: String,
    /// Whether it's allowed; none while the box can't say.
    pub allowed: Option<bool>,
    /// The address that opens its list in System Settings, on the box's own Mac.
    pub settings: String,
    /// What to do in that list, while it's waited for (none from a box before 0.8.0).
    #[serde(default)]
    pub waiting_line: Option<String>,
    /// What a box from before `waiting_line` says instead: it asks nothing of macOS, so the program is
    /// dragged into the list.
    #[serde(default)]
    pub by_hand_line: Option<String>,
    /// Said once it's been waited for a while.
    #[serde(default)]
    pub missing: Option<Missing>,
    /// Allowed, and macOS still asks in System Settings whether to quit the program and open it again.
    #[serde(default)]
    pub reopens: bool,
    pub unknown_line: String,
    /// Whether a client brings it up now (not allowed, and not put off).
    #[serde(default)]
    pub asks: bool,
}

/// The box's answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct Permissions {
    /// Whether the box runs under such a program at all (a Mac's own box).
    #[serde(default)]
    pub applies: bool,
    /// The program's name, as System Settings lists it ("Kuvo Helper").
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub known: bool,
    /// The program's bundle on that Mac.
    #[serde(default)]
    pub bundle: Option<String>,
    /// Each permission in words.
    #[serde(default)]
    pub list: Vec<Permission>,
}

impl Permissions {
    /// The first permission the box says to bring up now.
    pub fn asked(&self) -> Option<&Permission> {
        self.list.iter().find(|permission| permission.asks)
    }

    pub fn of(&self, id: &str) -> Option<&Permission> {
        self.list.iter().find(|permission| permission.id == id)
    }
}

impl BoxClient {
    /// What macOS allows the program this box runs under.
    pub fn permissions(&self) -> Result<Permissions> {
        self.get("kuvo/box/permissions")
    }

    /// Has the program ask macOS for a permission, so its list in System Settings has it.
    pub fn ask_permission(&self, id: &str) -> Result<Permissions> {
        self.value(&Request::post("kuvo/box/permissions", json!({ "ask": id })))
    }

    /// Puts a permission off ("Not Now"): the box keeps it, so no client brings it up again
    /// until it's been allowed and taken away.
    pub fn permission_later(&self, id: &str) -> Result<Permissions> {
        self.value(&Request::post("kuvo/box/permissions", json!({ "later": id })))
    }
}
