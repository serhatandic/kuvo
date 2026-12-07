//! `kuvo/info`: what a box is and runs (PROTOCOL.md, "Messages in a session", `kuvo/info`;
//! "Features"). A client checks `features` by name, never a version.

use serde::Deserialize;

pub use kuvo_protocol::gate::Compatibility;

/// A box's `kuvo/info`, the fields a client reads; anything else it says is left as it is.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BoxInfo {
    /// `mac` or `machine` (a kind this client doesn't know is kept as said).
    pub kind: String,
    pub name: String,
    /// A Mac's app version, to show, never to compare.
    #[serde(default)]
    pub app: Option<String>,
    /// A machine's bridge version (a hash after 0.9.211), to show, never to compare.
    #[serde(default)]
    pub bridge: Option<String>,
    /// The engine's version (null on a machine whose engine isn't running).
    #[serde(default)]
    pub engine: Option<String>,
    /// The routes it has, by name.
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub compatibility: Compatibility,
    /// Whether its coding agents' bridge is up now.
    #[serde(default)]
    pub agents: bool,
    /// When the engine running now came up, seconds since 1970 (null while none runs).
    #[serde(default)]
    pub started: Option<f64>,
    /// The folder of chats, conversations of no project.
    #[serde(default)]
    pub chats: Option<String>,
    /// A machine's: whether its engine runs, and whether it's stopped on purpose.
    #[serde(default)]
    pub running: Option<bool>,
    #[serde(default)]
    pub stopped: Option<bool>,
    /// This computer as its own app's first run names it, and the words of its row while its Kuvo
    /// starts or if it couldn't (#5629); none from an older box.
    #[serde(default, rename = "thisComputer")]
    pub this_computer: Option<ThisComputer>,
}

/// This computer in the box's words (`kuvo/info`'s `thisComputer`): kept by a client, as the box
/// can't say them while it's down.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ThisComputer {
    /// Its kind in a sentence: "this Mac", "this PC".
    pub called: String,
    /// While its Kuvo starts: "Setting up this Mac…".
    pub starting: String,
    /// If its Kuvo couldn't start: "Couldn’t start".
    pub failed: String,
}

impl BoxInfo {
    pub fn is_mac(&self) -> bool {
        self.kind == "mac"
    }

    /// "this Mac", "this PC": this computer in a sentence, as its box says it (`thisComputer`).
    pub fn this_words(&self) -> &str {
        match &self.this_computer {
            Some(this) => &this.called,
            // COMPAT: a box before #5629 says no `thisComputer`: a Mac's is "this Mac", any other's
            // "this computer". Goes once every box says it.
            None if self.is_mac() => "this Mac",
            None => "this computer",
        }
    }

    /// "This Mac", "This PC": this computer as a title or a row names it.
    pub fn this_title(&self) -> String {
        match self.this_words().strip_prefix("this ") {
            Some(kind) => format!("This {kind}"),
            None => self.this_words().to_owned(),
        }
    }

    pub fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|name| name == feature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(said: serde_json::Value) -> BoxInfo {
        serde_json::from_value(said).unwrap()
    }

    /// This computer is called as its box words it ("This PC"), and as before by a box that
    /// doesn't word it yet (#5081).
    #[test]
    fn this_computer_is_called_as_its_box_says() {
        let pc = info(serde_json::json!({"kind": "machine", "name": "DESKTOP-1", "thisComputer": {"called": "this PC", "starting": "Setting up this PC…", "failed": "Couldn’t start"}}));
        assert_eq!((pc.this_title().as_str(), pc.this_words()), ("This PC", "this PC"));
        let older_mac = info(serde_json::json!({"kind": "mac", "name": "Studio"}));
        assert_eq!(older_mac.this_title(), "This Mac");
        let older_machine = info(serde_json::json!({"kind": "machine", "name": "lab"}));
        assert_eq!(older_machine.this_title(), "This computer");
    }
}
