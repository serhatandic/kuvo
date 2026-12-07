//! The vault's routes a client calls beside its settings page (docs/architecture/vault-08.md): a
//! pasted SSH key checked before it's added (`kuvo/vault/ssh-key/check`), and bringing an earlier
//! Kuvo's saved website sign-ins over on the Mac that has them (`kuvo/box/rehome`'s `signIns`).
//! What's checked, counted and said is the box's; nothing here reads a key or a password.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::BoxClient;
use crate::error::{Error, Result};
use crate::transport::Request;

/// A box that checks a pasted SSH key before it's added.
pub const SSH_KEY_CHECK: &str = "vault.ssh-key-check";
/// A box whose bots use API keys, files and notes from its Vault in commands, and whose Add takes
/// `who`, the bots that may use the new item (#5655). Without it, a key added there is no use to
/// its bots.
pub const RUN: &str = "vault.run";

/// A pasted SSH private key as the box read it: its type, size and fingerprint (none of it secret).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshKey {
    pub ssh_key_type: String,
    #[serde(default)]
    pub ssh_key_bits: Option<u64>,
    pub ssh_fingerprint: String,
}

impl SshKey {
    /// It in a line, as the vault's own form says it: "Ed25519 key (256 bits) · SHA256:…".
    pub fn words(&self) -> String {
        match self.ssh_key_bits {
            Some(bits) => format!("{} key ({bits} bits) · {}", self.ssh_key_type, self.ssh_fingerprint),
            None => format!("{} key · {}", self.ssh_key_type, self.ssh_fingerprint),
        }
    }
}

/// How bringing the earlier Kuvo's sign-ins over stands now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportState {
    /// Not started: offered.
    Offered,
    /// Running: macOS may be asking to allow the Keychain.
    Asking,
    Done,
    Failed,
}

/// One sign-in left in the Keychain, and the box's reason.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Skipped {
    pub site: String,
    #[serde(default)]
    pub username: Option<String>,
    pub why: String,
}

/// The sign-ins an earlier Kuvo kept in this Mac's Keychain, as the box says they stand
/// (`kuvo/box/rehome`): none where there's nothing to bring over, or it was put away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIns {
    pub state: ImportState,
    /// How many wait to be brought over, where the box knows.
    pub waiting: Option<u64>,
    /// While it runs: how many there are and how many are done, where known.
    pub total: Option<u64>,
    pub processed: Option<u64>,
    /// Once done or failed: how many came over, how many were already there, and its words.
    pub added: Option<u64>,
    pub kept: Option<u64>,
    pub message: Option<String>,
    pub skipped: Vec<Skipped>,
    /// macOS was told Deny (an older helper can't tell; then only `message` says).
    pub denied: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rehome {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    way: Option<String>,
    #[serde(default)]
    owed: Vec<String>,
    #[serde(default)]
    sign_ins: Option<Receipt>,
    #[serde(default)]
    sign_ins_waiting: Option<u64>,
    #[serde(default)]
    sign_ins_dismissed: bool,
}

#[derive(Deserialize)]
struct Receipt {
    state: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    added: Option<u64>,
    #[serde(default)]
    kept: Option<u64>,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    processed: Option<u64>,
    #[serde(default)]
    failure: Option<String>,
    #[serde(default)]
    skipped: Vec<Skipped>,
}

/// What the rehome route said of the sign-ins, as the card draws it.
pub fn sign_ins_of(answer: &Value) -> Option<SignIns> {
    let rehome: Rehome = serde_json::from_value(answer.clone()).ok()?;
    if rehome.sign_ins_dismissed {
        return None;
    }
    let receipt = rehome.sign_ins;
    let owed = rehome.state.as_deref() == Some("done") && rehome.way.as_deref() == Some("move") && rehome.owed.iter().any(|owed| owed == "passwords");
    let state = match receipt.as_ref().map(|receipt| receipt.state.as_str()) {
        Some("asking") => ImportState::Asking,
        Some("done") => ImportState::Done,
        Some("failed") => ImportState::Failed,
        _ if owed => ImportState::Offered,
        _ => return None,
    };
    let mut said = SignIns { state, waiting: rehome.sign_ins_waiting, total: None, processed: None, added: None, kept: None, message: None, skipped: Vec::new(), denied: false };
    if let Some(receipt) = receipt {
        said.total = receipt.total;
        said.processed = receipt.processed;
        said.added = receipt.added;
        said.kept = receipt.kept;
        said.message = receipt.message;
        said.skipped = receipt.skipped;
        said.denied = receipt.failure.as_deref() == Some("denied");
    }
    Some(said)
}

impl BoxClient {
    /// A pasted private key checked, kept exactly as pasted: what it is, or the box's plain reason
    /// it can't be added (a passphrase, a kind it doesn't take). Nothing is saved.
    pub fn check_ssh_key(&self, private_key: &str) -> Result<std::result::Result<SshKey, String>> {
        match self.value::<SshKey>(&Request::post("kuvo/vault/ssh-key/check", json!({ "privateKey": private_key }))) {
            Ok(key) => Ok(Ok(key)),
            Err(Error::Refused(refusal)) if refusal.status == 400 => Ok(Err(refusal.message)),
            Err(error) => Err(error),
        }
    }

    /// Where the earlier Kuvo's sign-ins stand on this Mac (only its own app is answered).
    pub fn sign_ins_import(&self) -> Result<Option<SignIns>> {
        let answer: Value = self.get("kuvo/box/rehome")?;
        Ok(sign_ins_of(&answer))
    }

    /// Starts bringing them over (macOS may ask to allow the Keychain); how it stands then.
    pub fn start_sign_ins_import(&self) -> Result<Option<SignIns>> {
        let answer: Value = self.value(&Request::post("kuvo/box/rehome", json!({ "signIns": true })))?;
        Ok(sign_ins_of(&answer))
    }

    /// Puts the offer away (Not Now, or Done once it's over), or brings it back.
    pub fn dismiss_sign_ins_import(&self, dismissed: bool) -> Result<()> {
        let _: Value = self.value(&Request::post("kuvo/box/rehome", json!({ "signInsDismissed": dismissed })))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rehome(more: Value) -> Value {
        let mut answer = json!({ "state": "done", "way": "move", "owed": ["passwords"], "tries": 1 });
        for (key, value) in more.as_object().unwrap() {
            answer[key] = value.clone();
        }
        answer
    }

    #[test]
    fn the_offer_stands_while_passwords_are_owed_and_goes_once_put_away() {
        let offered = sign_ins_of(&rehome(json!({ "signInsWaiting": 42 }))).unwrap();
        assert_eq!((offered.state, offered.waiting), (ImportState::Offered, Some(42)));
        assert_eq!(sign_ins_of(&rehome(json!({ "signInsDismissed": true }))), None);
        assert_eq!(sign_ins_of(&json!({ "state": "done", "way": "move", "owed": [] })), None);
        assert_eq!(sign_ins_of(&json!({ "state": null, "way": null, "owed": [] })), None);
    }

    #[test]
    fn a_run_counts_and_its_end_says_what_came_over_what_stayed_and_a_denial() {
        let asking = sign_ins_of(&rehome(json!({ "signIns": { "state": "asking", "total": 45, "processed": 12 } }))).unwrap();
        assert_eq!((asking.state, asking.total, asking.processed), (ImportState::Asking, Some(45), Some(12)));
        let done = sign_ins_of(&rehome(json!({ "owed": [], "signIns": { "state": "done", "added": 42, "kept": 0, "skipped": [{ "site": "192.168.1.20", "why": "No website address." }] } }))).unwrap();
        assert_eq!((done.state, done.added, done.skipped.len()), (ImportState::Done, Some(42), 1));
        let denied = sign_ins_of(&rehome(json!({ "signIns": { "state": "failed", "message": "macOS didn’t allow it.", "failure": "denied" } }))).unwrap();
        assert!(denied.denied && denied.state == ImportState::Failed);
    }

    #[test]
    fn a_key_is_said_in_a_line() {
        let key = SshKey { ssh_key_type: "Ed25519".into(), ssh_key_bits: Some(256), ssh_fingerprint: "SHA256:abc".into() };
        assert_eq!(key.words(), "Ed25519 key (256 bits) · SHA256:abc");
    }
}
