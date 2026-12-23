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
/// Inline adds never stage a proposal for later replay.
pub const REQUEST_KEY: &str = "vault.request-key";
pub const REQUEST_SAVE: &str = "vault.request-save";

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

/// Sign-ins read from a password manager's export file on this computer (`vault.import`).
pub const IMPORT: &str = "vault.import";
/// The vault's items written to a file in Bitwarden's format (`vault.export`).
pub const EXPORT: &str = "vault.export";

/// What a vault route refused, as it said it: its words, and its code where it gave one
/// (`encrypted_export`, `wrong_password`), with the app an encrypted export is from, by its id
/// and its name, and how to export one that works, in that app's words (a heading and a line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub message: String,
    pub code: Option<String>,
    pub source: Option<String>,
    pub source_name: Option<String>,
    pub help: Option<(String, String)>,
}

/// A vault route's answer, or its refusal in its own words; what didn't reach the box, an error.
pub type Answered<T> = Result<std::result::Result<T, Said>>;

/// What an item in an export becomes in the Vault: a sign-in, a key (API or SSH), or a note.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FoundKind {
    Key,
    Note,
    File,
    /// A sign-in (and what a newer box names that this app doesn't know).
    #[default]
    #[serde(other)]
    Login,
}

/// One item in an export, as the box read it (never its secret).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub id: String,
    pub name: String,
    /// What it becomes here (a box from before kinds: a sign-in).
    #[serde(default)]
    pub kind: FoundKind,
    /// What it was in the export, where that differs from what it becomes: `api-key`,
    /// `ssh-key`, `secure-note`, `card`, `identity`, `bank-account`, `drivers-license`, `passport`.
    #[serde(default)]
    pub source_kind: Option<String>,
    /// A sign-in agents may also hand to a command (`false`), not only sign in with.
    #[serde(default)]
    pub sign_in_only: Option<bool>,
    /// A note bots may read, as it's not a secret.
    #[serde(default)]
    pub readable: Option<bool>,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub already_in_vault: bool,
    /// Its name is one the Vault (or this file) has already: it's added with a number.
    #[serde(default)]
    pub name_conflict: Option<bool>,
    /// Another sign-in for the same site and username is in the Vault (or this file).
    #[serde(default)]
    pub credential_conflict: Option<bool>,
    #[serde(default)]
    pub duplicate_in_file: bool,
}

impl Found {
    /// What it is, in a few words: "API key", "SSH key", "Note", "Card, as a note"…
    pub fn kind_words(&self) -> Option<String> {
        let source = match self.source_kind.as_deref() {
            Some("api-key") => return Some("API key".into()),
            Some("ssh-key") => return Some("SSH key".into()),
            Some("secure-note") => return Some("Note".into()),
            Some("card") => "Card",
            Some("identity") => "Identity",
            Some("bank-account") => "Bank account",
            Some("drivers-license") => "Driver’s license",
            Some("passport") => "Passport",
            Some(_) | None => {
                return match self.kind {
                    FoundKind::Login => None,
                    FoundKind::Key => Some("Key".into()),
                    FoundKind::Note => Some("Note".into()),
                    FoundKind::File => Some("File".into()),
                };
            }
        };
        Some(format!("{source}, as a note"))
    }

    /// What it keeps of its rules, as the Vault's own switches say them, where that isn't the usual.
    pub fn rule_words(&self) -> Option<&'static str> {
        match (self.kind, self.sign_in_only, self.readable) {
            (FoundKind::Login, Some(false), _) => Some("Not only for signing in"),
            (FoundKind::Note, _, Some(true)) => Some("Bots may read it"),
            _ => None,
        }
    }
}

/// What was left out of an export: its cards, identities, notes and the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOut {
    #[serde(default)]
    pub cards: u64,
    #[serde(default)]
    pub identities: u64,
    #[serde(default)]
    pub notes: u64,
    #[serde(default)]
    pub other: u64,
    #[serde(default)]
    pub total: u64,
}

/// Parts of the items brought in that Kuvo doesn't keep: one-time codes, notes, extra fields and
/// the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOutFields {
    #[serde(default)]
    pub totp: u64,
    #[serde(default)]
    pub notes: u64,
    #[serde(default)]
    pub custom_fields: u64,
    #[serde(default)]
    pub other: u64,
}

/// An export file read: its sign-ins, kept by the box under `token` until they're added or
/// forgotten.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Read {
    pub token: String,
    #[serde(default)]
    pub source_name: String,
    #[serde(default)]
    pub items: Vec<Found>,
    #[serde(default)]
    pub skipped: LeftOut,
    #[serde(default)]
    pub left_out_fields: LeftOutFields,
}

/// One that couldn't be added, by name, and the box's reason.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Failed {
    #[serde(default)]
    pub name: String,
    pub reason: String,
}

/// What an import added (each by name), and what it couldn't.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Added {
    #[serde(default, deserialize_with = "names")]
    pub added: Vec<String>,
    #[serde(default, deserialize_with = "names")]
    pub already_in_vault: Vec<String>,
    #[serde(default)]
    pub failed: Vec<Failed>,
}

/// A list of things each with a `name` (or names alone), as their names.
fn names<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Vec<String>, D::Error> {
    let list: Vec<Value> = Deserialize::deserialize(deserializer)?;
    Ok(list.into_iter().filter_map(|each| each.as_str().map(str::to_owned).or_else(|| each.get("name").and_then(Value::as_str).map(str::to_owned))).collect())
}

/// One item an export left out, by name, and the box's reason.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Excluded {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub reason: String,
}

/// The vault exported: where, how many items it holds, and those it left out.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Exported {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub items: u64,
    #[serde(default)]
    pub excluded: Vec<Excluded>,
}

/// The answer to `request`: what it came to, or the box's refusal in its words.
fn answered<T: serde::de::DeserializeOwned>(client: &BoxClient, request: &Request) -> Answered<T> {
    let response = client.send(request)?;
    if response.is_success() {
        return serde_json::from_slice(&response.body).map(Ok).map_err(|error| Error::BadAnswer(format!("The answer couldn't be read: {error}")));
    }
    let body: Value = serde_json::from_slice(&response.body).unwrap_or_default();
    let refusal = crate::Refusal::from_answer(response.status, &response.body);
    // (Not the box's word on it: no route, or one that didn't say.)
    if response.status == 404 && body.get("code").is_none() {
        return Err(Error::Refused(refusal));
    }
    let text = |key: &str| body[key].as_str().map(str::to_owned);
    let help = body["help"]["title"].as_str().zip(body["help"]["line"].as_str()).map(|(title, line)| (title.to_owned(), line.to_owned()));
    Ok(Err(Said { message: refusal.message, code: text("code"), source: text("source"), source_name: text("sourceName"), help }))
}

impl BoxClient {
    /// The export file at `path` on this computer, read by the box (only the app on its own
    /// computer is answered).
    pub fn read_export(&self, path: &str) -> Answered<Read> {
        answered(self, &Request::post("kuvo/vault/import/read", json!({ "path": path })))
    }

    /// The sign-ins picked (`ids`) added, with who may use them (`who`: the add's list; none, My
    /// Bots) given with each, never after it.
    pub fn add_from_export(&self, token: &str, ids: &[String], who: Option<Value>, ask_first: bool) -> Answered<Added> {
        let mut body = json!({ "token": token, "ids": ids, "askFirst": ask_first });
        if let Some(who) = who {
            body["who"] = who;
        }
        answered(self, &Request::post("kuvo/vault/import/add", body))
    }

    /// What was read from an export forgotten at once (its sheet closed).
    pub fn forget_export(&self, token: &str) -> Result<()> {
        let _: Value = self.value(&Request::post("kuvo/vault/import/forget", json!({ "token": token })))?;
        Ok(())
    }

    /// The vault's items written to a new file at `path`, in Bitwarden's unencrypted format.
    pub fn export_vault(&self, path: &str) -> Answered<Exported> {
        answered(self, &Request::post("kuvo/vault/export", json!({ "path": path })))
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
