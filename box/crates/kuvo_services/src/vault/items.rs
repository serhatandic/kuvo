use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use super::{Error, Result, Secret, Values, crypto};

/// The largest file the vault keeps, in bytes (its value travels as base64 text of at most a
/// megabyte).
pub(super) const MOST_FILE: usize = 700_000;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Login,
    Key,
    File,
    Note,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub sites: Vec<String>,
    /// Exact installations approved by the person. Retain command protection
    /// after uninstall, even when the last installation has gone away.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) integration_approvals: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub fields: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// A file's size in bytes, as it was saved (metadata only; an older computer leaves it out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in_only: Option<bool>,
    pub created: u64,
    pub changed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub only_on_computer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fleet_setup: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Signed local inventory only, never in the setup catalogue.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_original: Option<bool>,
}

/// The exact contents an approval covered, including the main computer's
/// revision for shared items. Local edits advance changed even in the same ms.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct ItemVersion {
    pub id: String,
    pub changed: u64,
    pub revision: Option<String>,
}

pub(super) fn name_taken(name: &str) -> Error {
    Error::refused(409, format!("There's an item called “{name}” already."))
}

impl Item {
    pub(super) fn version(&self) -> ItemVersion {
        ItemVersion { id: self.id.clone(), changed: self.changed, revision: self.revision.clone() }
    }

    /// Whether a save request may replace it: never an integration's own token, nor what only one
    /// computer keeps.
    pub(super) fn can_replace(&self) -> bool {
        self.for_agents() && self.only_on_computer.is_none()
    }

    /// Names this very version, so Replace never reaches one changed since the person saw it.
    pub(super) fn replacement_id(&self) -> String {
        format!("{}:{}:{}", self.id, self.changed, self.revision.as_deref().unwrap_or_default())
    }

    /// An add, or with `replaceSaved` (`replacement_id`) the item that takes that one's place: its
    /// id and origin stay, everything else is new, and its grants go with the old value.
    pub(super) fn from_card(given: &Map<String, Value>, existing: &[Self], now: u64) -> Result<Self> {
        let Some(expected) = given.get("replaceSaved") else { return Self::new(given, existing, now) };
        let old = existing.iter().find(|item| item.can_replace() && expected.as_str() == Some(&item.replacement_id()))
            .ok_or_else(|| Error::refused(409, crate::config::CHANGED_SINCE))?;
        let mut item = Self::new(given, &[], now)?;
        if item.kind != old.kind || item.name.to_lowercase() != old.name.to_lowercase() || !item.can_replace() {
            return Err(Error::refused(409, crate::config::CHANGED_SINCE));
        }
        item.id.clone_from(&old.id);
        item.origin.clone_from(&old.origin);
        item.created = old.created;
        item.changed = now.max(old.changed.saturating_add(1));
        item.revision.clone_from(&old.revision);
        Ok(item)
    }

    pub(super) fn new(given: &Map<String, Value>, existing: &[Self], now: u64) -> Result<Self> {
        let kind = given
            .get("kind")
            .and_then(|kind| serde_json::from_value(kind.clone()).ok())
            .ok_or_else(|| Error::refused(400, "An item is one of: login, key, file, note."))?;
        let item = Self {
            id: new_id("v_")?,
            kind,
            name: String::new(),
            sites: Vec::new(),
            integration_approvals: Vec::new(),
            username: None,
            fields: Vec::new(),
            ssh_public_key: None,
            file_name: None,
            file_size: None,
            readable: None,
            sign_in_only: None,
            created: now,
            changed: now,
            used: None,
            origin: None,
            only_on_computer: None,
            fleet_setup: None,
            revision: None,
            local_original: None,
        };
        if !given.contains_key("name") {
            return Err(Error::refused(400, "Give it a name."));
        }
        let mut item = item.apply(given, existing, now)?;
        // (A new sign-in is for signing in only unless the person says otherwise.)
        if item.kind == Kind::Login && item.sign_in_only.is_none() {
            item.sign_in_only = Some(true);
        }
        Ok(item)
    }

    pub(super) fn apply(
        mut self,
        given: &Map<String, Value>,
        existing: &[Self],
        now: u64,
    ) -> Result<Self> {
        if existing.iter().any(|item| item.id == self.id) {
            // Under the local writer lock, or against the catalogue revision
            // the main computer will compare before accepting this proposal.
            if given.get("expectedChanged").is_some_and(|stamp| stamp.as_u64() != Some(self.changed)) {
                return Err(Error::refused(409, crate::config::CHANGED_SINCE));
            }
            self.changed = now.max(self.changed.saturating_add(1));
        }
        if let Some(approval) = given.get("integrationApproval").and_then(Value::as_str) {
            if self.kind != Kind::Key || approval.len() != 64 || !approval.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::refused(400, "Invalid integration."));
            }
            self.integration_approvals.push(approval.into());
        }
        if let Some(only) = given.get("onlyHere") {
            let only = only.as_bool().ok_or_else(|| Error::refused(400, "Only on this computer is on or off."))?;
            self.only_on_computer = if only { Some("here".into()) } else { None };
        }
        if let Some(name) = given.get("name") {
            self.name =
                nonempty(name, 120).ok_or_else(|| Error::refused(400, "Give it a name."))?;
            let folded = self.name.to_lowercase();
            if existing
                .iter()
                .any(|item| item.id != self.id && item.name.to_lowercase() == folded)
            {
                return Err(name_taken(&self.name));
            }
        }
        if let Some(given) = given.get("sites") {
            self.sites = sites(given)?;
        }
        if self.kind == Kind::Login && self.sites.is_empty() {
            return Err(Error::refused(400, "A sign-in needs the site it's for."));
        }
        if let Some(username) = given.get("username") {
            self.username = nonempty(username, 200);
        }
        if let Some(name) = given.get("fileName").filter(|_| self.kind == Kind::File) {
            self.file_name = nonempty(name, 200).and_then(|name| {
                let trimmed = name.trim_end_matches(std::path::is_separator);
                Path::new(trimmed)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
                    .or_else(|| {
                        trimmed
                            .rsplit(std::path::is_separator)
                            .next()
                            .map(str::to_owned)
                    })
            });
        }
        if let Some(value) = given.get("readable").filter(|_| self.kind == Kind::Note) {
            self.readable = (value.as_bool() == Some(true)).then_some(true);
        }
        if let Some(value) = given.get("signInOnly").filter(|_| self.kind == Kind::Login) {
            // (Kept either way: a sign-in nobody chose for is for signing in only.)
            self.sign_in_only = Some(value.as_bool() != Some(false));
        }
        Ok(self)
    }

    pub(super) fn finish_values(&mut self, values: &mut Values, given: &Map<String, Value>) -> Result<()> {
        let generate = given.get("generate").map(|value| value.as_str().ok_or_else(|| Error::refused(400, "Kuvo generates Ed25519 SSH keys."))).transpose()?;
        if self.kind != Kind::Key && (generate.is_some() || values.contains_key("private_key")) {
            return Err(Error::refused(400, "Save an SSH private key as a key item."));
        }
        if generate.is_some() && given.get("values").and_then(Value::as_object).is_some_and(|fields| fields.contains_key("private_key")) {
            return Err(Error::refused(400, "Paste a key or generate one, not both."));
        }
        self.ssh_public_key = super::ssh_keys::prepare(values, generate)?;
        if self.kind == Kind::File && let Some(file) = values.get("file") {
            let size = zeroize::Zeroizing::new(crypto::decode_base64(file.expose())).len();
            if size == 0 {
                return Err(Error::refused(400, "That file is empty: there's nothing to keep."));
            }
            if size > MOST_FILE {
                return Err(Error::refused(400, "That file is too big for the vault: it keeps files of at most 700 KB."));
            }
            self.file_size = Some(size as u64);
        }
        if !self.integration_approvals.is_empty() && (self.ssh_public_key.is_some() || !values.contains_key("value")) {
            return Err(Error::refused(400, "This integration needs an API key."));
        }
        self.fields = values.keys().cloned().collect();
        Ok(())
    }

    /// Whether an agent may be offered it at all: an integration's own token never is.
    pub(super) fn for_agents(&self) -> bool {
        self.integration_approvals.is_empty() && !self.integration_credential()
    }

    /// Whether `vault_run` may hand it to a command: an API key, a file, a note, or a sign-in
    /// the person didn't keep for signing in only. Never an SSH key (Kuvo's SSH agent signs
    /// with it) or an integration's token.
    pub(super) fn for_commands(&self) -> bool {
        self.for_agents()
            && self.ssh_public_key.is_none()
            && !self.fields.iter().any(|field| field == "private_key")
            && !self.only_for_signing_in()
    }

    /// A sign-in Kuvo fills in only, never hands to a command: unless the person turned that off.
    pub(crate) fn only_for_signing_in(&self) -> bool {
        self.kind == Kind::Login && self.sign_in_only != Some(false)
    }

    pub(super) fn key_matches(&self, values: &Values) -> bool {
        self.ssh_public_key.as_ref().is_none_or(|public| {
            self.kind == Kind::Key && values.get("private_key").and_then(|secret| super::ssh_keys::Key::read(secret).ok()).and_then(|key| key.public_openssh().ok()).as_ref() == Some(public)
        })
    }

    /// A copied record from another setup cannot become a new local original.
    pub(super) fn can_adopt(&self) -> bool {
        self.fleet_setup.is_none() || self.local_original == Some(true)
    }

    /// Integration tokens have their own per-computer sign-in lifecycle.
    pub(crate) fn integration_credential(&self) -> bool {
        crate::marketplace::connections::is_cred_name(&self.name) && self.fields.iter().any(|field| field == "oauth" || field == "token")
    }

    pub(crate) fn ssh_description(&self) -> Option<super::ssh_keys::SshDescription> {
        super::ssh_keys::SshDescription::from_public(self.ssh_public_key.as_deref()?)
    }

    pub(super) fn public(&self) -> Value {
        let mut value = serde_json::to_value(self).expect("vault item serializes");
        let object = value.as_object_mut().expect("vault item object");
        if object.remove("integrationApprovals").is_some() { object.insert("integrationOnly".into(), Value::Bool(true)); }
        for field in ["fleetSetup", "revision", "localOriginal"] { object.remove(field); }
        if let Some(description) = self.ssh_description() {
            let fields = serde_json::to_value(description).expect("SSH description serializes");
            object.extend(fields.as_object().expect("SSH description object").clone());
        }
        value
    }

    /// Earlier logins kept just the host. Offer the login for an explicit choice
    /// on that host's other ports, without extending any standing permission.
    pub(super) fn needs_port_approval(&self, site: &str) -> bool {
        self.kind == Kind::Login && !self.usable_on(site)
            && site.split_once(':').is_some_and(|(host, _)| self.sites.iter().any(|saved| saved == host))
    }

    pub(super) fn offered_on(&self, site: &str) -> bool {
        self.usable_on(site) || self.needs_port_approval(site)
    }

    pub(crate) fn usable_on(&self, host: &str) -> bool {
        self.sites.iter().any(|site| {
            host == site
                || (site.contains('.')
                    && host
                        .strip_suffix(site)
                        .is_some_and(|prefix| prefix.ends_with('.')))
        })
    }
}

/// Whether `name` gives away one of the `values` it's saved with: the key pasted in the wrong
/// field. Who asked for the item is told its name.
pub(super) fn names_its_value(name: &str, values: &Value) -> bool {
    /// Shorter values turn up in ordinary names ("test").
    const TELLING: usize = 8;
    let name = name.trim();
    values.as_object().into_iter().flatten().any(|(field, value)| {
        let Some(value) = value.as_str() else { return false };
        let file = (field == "file").then(|| zeroize::Zeroizing::new(crypto::decode_base64(value)));
        let value = file.as_ref().map_or(Some(value), |bytes| std::str::from_utf8(bytes).ok()).unwrap_or_default().trim();
        !value.is_empty() && (name == value || value.chars().count() >= TELLING && name.contains(value))
    })
}

fn nonempty(given: &Value, limit: usize) -> Option<String> {
    let text = one_line(given.as_str()?, limit);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

pub(crate) fn one_line(text: &str, limit: usize) -> String {
    text.chars()
        .take(limit)
        .map(|c| match c {
            '\t' | '\r' | '\n' => ' ',
            _ => c,
        })
        .collect()
}

fn sites(given: &Value) -> Result<Vec<String>> {
    if given.is_null() {
        return Ok(Vec::new());
    }
    let list = given
        .as_array()
        .ok_or_else(|| Error::refused(400, "Send its sites as a list."))?;
    let mut unique = Vec::new();
    for given in list {
        let text = given.as_str().unwrap_or_default();
        let site = site_of(text).ok_or_else(|| {
            Error::refused(400, format!("“{}” isn't a site.", one_line(text, 80)))
        })?;
        if !unique.contains(&site) {
            unique.push(site);
        }
    }
    Ok(unique)
}

pub(crate) fn site_of(given: &str) -> Option<String> {
    let given = given.trim().to_lowercase();
    let has_scheme = given.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|ch: char| ch.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    });
    let url = if has_scheme {
        given
    } else {
        format!("https://{given}")
    };
    let url = Url::parse(&url).ok()?;
    let host = url.host_str()?;
    let host = host.strip_suffix('.').unwrap_or(host);
    (host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        && host.bytes().any(|b| b.is_ascii_alphanumeric()))
    .then(|| match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

pub(super) fn changes(
    given: Option<Value>,
    changing: bool,
) -> Result<Vec<(String, Option<Secret>)>> {
    let Some(given) = given.filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let Value::Object(values) = given else {
        return Err(Error::refused(
            400,
            "Send the values as {\"field\": \"value\"}.",
        ));
    };
    values.into_iter().map(|(field, value)| {
        if !field.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || field.len() > 40
            || !field.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(Error::refused(400, format!("“{}” isn't a field's name: use lowercase letters, digits and _.", one_line(&field, 40))));
        }
        let secret = match value {
            Value::Null if changing => None,
            Value::String(value) => {
                let value = Secret::new(value);
                match value.expose().encode_utf16().count() {
                    0 if field == "file" => return Err(Error::refused(400, "That file is empty: there's nothing to keep.")),
                    0..=3 => return Err(Error::refused(400, "A value needs at least 4 characters, so Kuvo can hide it in what commands print.")),
                    4..=1_000_000 => Some(value),
                    _ => return Err(value_too_large()),
                }
            }
            _ => return Err(value_too_large()),
        };
        Ok((field, secret))
    }).collect()
}

fn value_too_large() -> Error {
    Error::refused(400, "A value is text, at most a megabyte (a file at most 700 KB).")
}

pub(super) fn merge(values: &mut Values, changes: Vec<(String, Option<Secret>)>) {
    for (field, value) in changes {
        if let Some(value) = value {
            values.insert(field, value);
        } else {
            values.remove(&field);
        }
    }
}

pub(crate) fn new_id(prefix: &str) -> Result<String> {
    let random = crypto::random::<10>()?;
    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
    Ok(prefix
        .chars()
        .chain(
            random
                .iter()
                .map(|byte| char::from(alphabet[(byte % 36) as usize])),
        )
        .collect())
}
