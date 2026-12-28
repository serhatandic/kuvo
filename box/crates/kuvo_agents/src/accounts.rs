//! The account index used by all external agent adapters.

use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use kuvo_store::{files, format, home::Home};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const FAMILY: &str = "Managed accounts";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Claude,
    Codex,
    /// Grok Build (Cursor until Nov 30, 2026): every saved record knows it as `cursor`.
    Cursor,
    Antigravity,
    OpenCode,
}

impl AgentKind {
    pub const ALL: [Self; 5] = [
        Self::Claude,
        Self::Codex,
        Self::Cursor,
        Self::Antigravity,
        Self::OpenCode,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Antigravity => "antigravity",
            Self::OpenCode => "opencode",
        }
    }

    /// The agent's name, as people read it.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Cursor => "Grok Build",
            Self::Antigravity => "Antigravity",
            Self::OpenCode => "OpenCode",
        }
    }

    /// Its accounts are Settings › Accounts' rows. OpenCode's aren't: its accounts are its own
    /// providers, listed as OpenCode lists them.
    pub fn in_accounts(self) -> bool {
        self != Self::OpenCode
    }

    /// What it asks before it does it, as the code that hears it ask says.
    pub const fn asks(self) -> kuvo_protocol::approval::Asks {
        match self {
            Self::Claude => crate::claude::ASKS_KUVO,
            Self::Codex => crate::codex::ASKS_KUVO,
            Self::Cursor => crate::cursor::ASKS_KUVO,
            Self::Antigravity => crate::acp::ANTIGRAVITY_ASKS,
            Self::OpenCode => crate::opencode::ASKS_KUVO,
        }
    }

    /// Whether the agent supplies conversation titles of its own.
    pub(crate) fn titles_itself(self) -> bool {
        self == Self::OpenCode
    }

    pub const fn provider(self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Codex => "codex-cli",
            Self::Cursor => "cursor",
            Self::Antigravity => "antigravity",
            // Not `opencode`, which is one of OpenCode's own providers (Zen).
            Self::OpenCode => "opencode-agent",
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Provider {
    pub kind: AgentKind,
    pub account: String,
}

impl Provider {
    pub fn parse(provider: &str) -> Option<Self> {
        let (base, account) = provider.split_once('@').unwrap_or((provider, "default"));
        let kind = AgentKind::ALL
            .into_iter()
            .find(|kind| kind.provider() == base)?;
        valid_id(account).then(|| Self {
            kind,
            account: account.into(),
        })
    }
}

impl Provider {
    /// The agent a model's provider runs on: a coding agent's own, else OpenCode's (its providers
    /// are OpenCode's own, `opencode-go`, `anthropic`…: it has one account).
    pub fn of_model(provider: &str) -> Option<Self> {
        // Never interpret a removed automatic selection or agent as an OpenCode provider.
        if provider == "auto" || Self::retired(provider) {
            return None;
        }
        Self::parse(provider)
            .or_else(|| Self::legacy(provider))
            .or_else(|| {
                let opencode = !provider.is_empty()
                    && provider
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
                opencode.then(|| Self {
                    kind: AgentKind::OpenCode,
                    account: "default".into(),
                })
            })
    }

    /// Whether `provider` is the Grok command line's, an agent Kuvo ran until Grok Build
    /// (`cursor`) took its place. Conversations, bots and settings from then still name it: they
    /// stay readable and ask for another model. Never OpenCode's `xai`.
    pub fn retired(provider: &str) -> bool {
        matches!(provider.split('@').next(), Some("grok-cli" | "grok"))
    }

    /// The model selection's stored conversation kind.
    pub fn model_kind(provider: &str) -> Option<&'static str> {
        Self::of_model(provider).map(|provider| provider.kind.name())
    }

    /// COMPAT(2027-03-11): Older records' names for the coding agents' providers (before `claude-code` and
    /// `codex-cli`), with their account: never OpenCode's.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    fn legacy(provider: &str) -> Option<Self> {
        let (base, account) = provider.split_once('@').unwrap_or((provider, "default"));
        let kind = match base {
            "claude" => AgentKind::Claude,
            "codex" => AgentKind::Codex,
            _ => return None,
        };
        valid_id(account).then(|| Self {
            kind,
            account: account.into(),
        })
    }

    /// COMPAT(2027-03-11): Where a model's conversation keeps its agent's state: a coding agent's provider as it is
    /// (an older record's name too, as its state was kept under it), OpenCode's account for each
    /// of OpenCode's providers.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    pub fn slot(provider: &str) -> String {
        match Self::parse(provider) {
            None => Self::of_model(provider)
                .filter(|parsed| parsed.kind == AgentKind::OpenCode)
                .map(|parsed| parsed.to_string()),
            Some(_) => None,
        }
        .unwrap_or_else(|| provider.to_owned())
    }
}

impl std::fmt::Display for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind.provider())?;
        if self.account != "default" {
            write!(f, "@{}", self.account)?;
        }
        Ok(())
    }
}

/// One name for a sign-in: maker, current plan (when confirmed), and who.
pub fn display_account(base: &str, plan: Option<&str>, who: Option<&str>, label: Option<&str>, slot: &str) -> String {
    let present = |s: Option<&str>| s.is_some_and(|s| !s.trim().is_empty());
    let method = who.filter(|who| who.ends_with("API key"));
    let mut parts = vec![base.to_owned(), plan.filter(|p| !p.trim().is_empty())
        .or(method).unwrap_or("Plan not checked").to_owned()];
    for part in [who, label].into_iter().flatten().map(str::trim).filter(|s| !s.is_empty()) {
        if !parts.iter().any(|p| p == part) { parts.push(part.to_owned()); }
    }
    if (!present(who) || method.is_some()) && !present(label) {
        if slot != "default" {
            parts.push(format!("Account {slot}"));
        } else if !present(plan) && method.is_none() {
            parts.push("Default account".into());
        }
    }
    parts.join(" · ")
}

/// The very same account name where the agent is already shown. Keep everything
/// after its name (including the login, label and any disambiguating suffix).
/// If there's no other information, keep the full name.
pub fn short_account_name(full: &str) -> &str {
    full.split_once(" · ").map_or(full, |(_, short)| short)
}

/// The login or key a confirmed sign-in names, unless it only repeats the agent or its plan.
fn shown_login(status: Option<&crate::account_check::AccountStatus>) -> Option<&str> {
    status.filter(|s| s.signed_in && !s.unchecked)
        .and_then(|s| s.label.as_deref())
        // Older adapter labels combine a login with its locally cached plan.
        .map(|s| s.split(" · ").next().unwrap_or(s))
        .filter(|s| !matches!(*s, "Claude plan" | "ChatGPT" | "Claude Code" | "Grok Build account" | "Cursor account" | "Google account") && !s.starts_with("ChatGPT "))
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct Account {
    pub kind: AgentKind,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
    /// An uncommitted sign-in slot exists only in the resident's roster.
    #[serde(skip)]
    pub(crate) pending_sign_in: bool,
    #[serde(flatten)]
    other: Map<String, Value>,
}

impl Account {
    pub fn display_name(&self, status: Option<&crate::account_check::AccountStatus>) -> String {
        let base = self.kind.display_name();
        if self.kind == AgentKind::OpenCode {
            return base.into();
        }
        if status.is_some_and(|s| !s.signed_in && !s.unchecked) {
            return if self.id == "default" { base.to_owned() } else {
                format!("{base} · {}", self.label.as_deref().unwrap_or(&self.id))
            };
        }
        display_account(base, None, shown_login(status), self.label.as_deref(), &self.id)
    }

    /// Who it was signed in as, for a line under its agent's name: the login or key, and the name
    /// it was given. Neither the agent's name, the plan nor the slot; `None` with nothing to tell.
    pub fn last_known(&self, status: &crate::account_check::AccountStatus) -> Option<String> {
        if self.kind == AgentKind::OpenCode {
            return None;
        }
        let mut parts: Vec<&str> = Vec::new();
        for part in [shown_login(Some(status)), self.label.as_deref()].into_iter().flatten().map(str::trim) {
            if !part.is_empty() && !parts.contains(&part) {
                parts.push(part);
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    pub fn provider(&self) -> Provider {
        Provider {
            kind: self.kind,
            account: self.id.clone(),
        }
    }

    fn default_for(kind: AgentKind) -> Self {
        Self {
            kind,
            id: "default".into(),
            label: None,
            folder: None,
            pending_sign_in: false,
            other: Map::new(),
        }
    }

    fn from_saved(value: Value) -> Option<Self> {
        let account: Self = serde_json::from_value(value).ok()?;
        (account.id != "default"
            && valid_id(&account.id)
            && account
                .folder
                .as_deref()
                .is_none_or(|folder| valid_folder(account.kind, folder)))
        .then_some(account)
    }
}

#[derive(Clone)]
pub struct Accounts {
    root: PathBuf,
}

impl Accounts {
    pub fn for_home(home: &Home) -> Self {
        Self {
            root: home.root().join("agents"),
        }
    }

    /// The agents removed here, and the programs Kuvo installed.
    pub fn removed(&self) -> crate::removed::Removed {
        crate::removed::Removed::at(&self.root)
    }

    /// The box's own folder these accounts are in.
    pub(crate) fn box_root(&self) -> &Path {
        self.root.parent().unwrap_or(&self.root)
    }

    pub async fn all(&self) -> io::Result<Vec<Account>> {
        let accounts = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut roster = AgentKind::ALL.map(Account::default_for).to_vec();
            roster.extend(accounts.read()?);
            Ok(roster)
        })
        .await?
    }

    /// A damaged added-account index must not prevent the resident from
    /// opening the independent built-in accounts. Mutations still use the
    /// strict reader and cannot replace the unreadable file.
    pub(crate) async fn available_at_start(&self) -> Vec<Account> {
        match self.all().await {
            Ok(accounts) => accounts,
            Err(error) => {
                eprintln!("Kuvo could not read added accounts; opening only default accounts: {error}");
                AgentKind::ALL.map(Account::default_for).to_vec()
            }
        }
    }

    /// The default adapter resolves its own sign-in directory.
    pub fn home(&self, account: &Account) -> Option<PathBuf> {
        if account.id == "default" || !valid_id(&account.id) {
            return None;
        }
        if let Some(folder) = &account.folder {
            return Some(
                folder
                    .split(['/', '\\'])
                    .fold(self.root.clone(), |parent, name| parent.join(name)),
            );
        }
        Some(
            self.root
                .join(account.kind.name())
                .join("accounts")
                .join(&account.id),
        )
    }

    pub async fn add(&self, kind: AgentKind, label: Option<String>) -> io::Result<Account> {
        let mut bytes = [0; 4];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        self.add_slot(kind, hex::encode(bytes), label).await
    }

    /// Make a new empty home. Never adopt an existing folder by a peer-supplied ID.
    pub(crate) async fn add_slot(&self, kind: AgentKind, id: String, label: Option<String>) -> io::Result<Account> {
        if !valid_id(&id) || id == "default" {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let accounts = self.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = accounts.lock()?;
            let mut records = accounts.read()?;
            if records.iter().any(|row| row.kind == kind && row.id == id) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let account = Account {
                kind,
                id,
                label: clean_label(label),
                folder: None,
                pending_sign_in: false,
                other: Map::new(),
            };
            let home = accounts.home(&account).expect("generated account ID");
            let parent = home.parent().expect("account parent");
            accounts.check_containment(parent)?;
            files::create_private_dirs(parent)?;
            fs::create_dir(&home)?;
            if let Err(error) = files::private_folder(&home).and_then(|()| {
                records.push(account.clone());
                accounts.save(&records)
            }) {
                // A durable write can report an error after publishing its record.
                if accounts.read().is_ok_and(|records| {
                    !records
                        .iter()
                        .any(|row| row.provider() == account.provider())
                }) {
                    let _ = fs::remove_dir(&home);
                }
                return Err(error);
            }
            Ok(account)
        })
        .await?
    }

    /// Register an existing managed folder in place, keeping native credentials bound to its path.
    pub async fn adopt_home(
        &self,
        kind: AgentKind,
        folder: String,
        label: Option<String>,
    ) -> io::Result<Account> {
        if !valid_folder(kind, &folder) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid account folder.",
            ));
        }
        let accounts = self.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = accounts.lock()?;
            let mut records = accounts.read()?;
            let folder = folder.replace('\\', "/");
            let home = accounts.root.join(&folder);
            accounts.check_containment(&home)?;
            if !fs::metadata(&home)?.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "Invalid account folder.",
                ));
            }
            if let Some(account) = records
                .iter()
                .find(|row| row.kind == kind && accounts.home(row).as_ref() == Some(&home))
            {
                return Ok(account.clone());
            }
            let mut bytes = [0; 4];
            getrandom::fill(&mut bytes).map_err(io::Error::other)?;
            let id = hex::encode(bytes);
            if records.iter().any(|row| row.kind == kind && row.id == id) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "An account with this ID already exists.",
                ));
            }
            let account = Account {
                kind,
                id,
                label: clean_label(label),
                folder: Some(folder),
                pending_sign_in: false,
                other: Map::new(),
            };
            records.push(account.clone());
            accounts.save(&records)?;
            Ok(account)
        })
        .await?
    }

    /// Give a native sign-in its own folder without adding an account to the
    /// authoritative index. The path stays the same if the sign-in is accepted.
    pub(crate) async fn stage(&self, kind: AgentKind, label: Option<String>) -> io::Result<Account> {
        let accounts = self.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = accounts.lock()?;
            let records = accounts.read()?;
            let account = loop {
                let mut bytes = [0; 4];
                getrandom::fill(&mut bytes).map_err(io::Error::other)?;
                let account = Account {
                    kind, id: hex::encode(bytes), label: clean_label(label.clone()), folder: None,
                    pending_sign_in: true, other: Map::new(),
                };
                let folder = accounts.home(&account).expect("generated account ID");
                if !records.iter().any(|row| row.provider() == account.provider() || accounts.home(row).as_ref() == Some(&folder))
                    && !folder.try_exists()?
                {
                    break account;
                }
            };
            let folder = accounts.home(&account).expect("generated account ID");
            let parent = folder.parent().expect("account parent");
            accounts.check_containment(parent)?;
            files::create_private_dirs(parent)?;
            fs::create_dir(&folder)?;
            if let Err(error) = files::private_folder(&folder)
                .and_then(|()| files::write_atomic(&folder.join(".pending-sign-in"), account.provider().to_string().as_bytes()))
            {
                let _ = fs::remove_dir_all(&folder);
                return Err(error);
            }
            Ok(account)
        }).await?
    }

    /// Only a distinct (or unidentifiable) sign-in becomes a persisted account.
    pub(crate) async fn commit_staged(&self, mut account: Account) -> io::Result<()> {
        let accounts = self.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = accounts.lock()?;
            let mut records = accounts.read()?;
            let folder = accounts.home(&account).expect("generated account ID");
            accounts.check_containment(&folder)?;
            if !account.pending_sign_in || !stage_marker_matches(&folder, &account.provider())
                || records.iter().any(|row| row.provider() == account.provider())
            {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "That account is no longer being added."));
            }
            account.pending_sign_in = false;
            records.push(account);
            accounts.save(&records)?;
            let _ = fs::remove_file(folder.join(".pending-sign-in"));
            Ok(())
        }).await?
    }

    /// Dispose of a stage, never an account from the index. No native logout
    /// is called: it might revoke a grant that an existing account uses.
    pub(crate) async fn discard_staged(&self, account: Account) -> io::Result<()> {
        let accounts = self.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = accounts.lock()?;
            let records = accounts.read()?;
            let folder = accounts.home(&account).expect("generated account ID");
            accounts.check_containment(&folder)?;
            if !account.pending_sign_in || records.iter().any(|row| accounts.home(row).as_ref() == Some(&folder)) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "That account is already saved."));
            }
            if stage_marker_matches(&folder, &account.provider()) {
                fs::remove_dir_all(folder)?;
            }
            Ok(())
        }).await?
    }

    pub async fn rename(&self, provider: Provider, label: Option<String>) -> io::Result<()> {
        let accounts = self.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = accounts.lock()?;
            let mut records = accounts.read()?;
            if let Some(account) = records.iter_mut().find(|row| row.provider() == provider) {
                account.label = clean_label(label);
                accounts.save(&records)?;
            }
            Ok(())
        })
        .await?
    }

    /// Call after the adapter has stopped using this added account's files.
    pub async fn remove(&self, provider: Provider) -> io::Result<Option<Account>> {
        let accounts = self.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = accounts.lock()?;
            let mut records = accounts.read()?;
            let Some(index) = records.iter().position(|row| row.provider() == provider) else {
                return Ok(None);
            };
            let account = records.remove(index);
            let home = accounts.home(&account).expect("valid stored account");
            accounts.check_containment(&home)?;
            // COMPAT(2027-03-11): A legacy folder can be shared by index entries. Keep it until
            // the last account pointing at it is removed.
            // Goes when supported upgrades, restores and rollbacks no longer need the old records.
            let shared = records
                .iter()
                .any(|row| accounts.home(row).as_ref() == Some(&home));
            accounts.save(&records)?;
            if !shared {
                match fs::remove_dir_all(home) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(Some(account))
        })
        .await?
    }

    fn lock(&self) -> io::Result<File> {
        self.check_containment(&self.root)?;
        files::create_private_dirs(&self.root)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join(".accounts.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn check_containment(&self, path: &Path) -> io::Result<()> {
        for current in path.ancestors() {
            match fs::symlink_metadata(current) {
                Ok(metadata) if linked(&metadata) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "An account folder points outside its own directory",
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            if current == self.root {
                break;
            }
        }
        Ok(())
    }

    pub(crate) fn read(&self) -> io::Result<Vec<Account>> {
        let Some(bytes) = files::read(&self.root.join("accounts.json"))? else {
            return Ok(Vec::new());
        };
        let value = serde_json::from_slice(&bytes)?;
        let rows = format::read_additive_list(FAMILY, value)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let mut seen = std::collections::HashSet::new();
        // COMPAT(2027-03-11): Accounts added for the retired Grok agent: no longer listed.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        rows.into_iter().filter(|row| row["kind"] != "grok").map(|row| {
            Account::from_saved(row)
                .filter(|account| seen.insert(account.provider()))
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "The managed account index contains an unreadable account."))
        }).collect()
    }

    fn save(&self, records: &[Account]) -> io::Result<()> {
        let rows = records
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        let value = format::write_additive_list(rows);
        files::write_atomic(
            &self.root.join("accounts.json"),
            &serde_json::to_vec_pretty(&value)?,
        )
    }
}

fn stage_marker_matches(folder: &Path, provider: &Provider) -> bool {
    fs::read(folder.join(".pending-sign-in")).is_ok_and(|marker| marker == provider.to_string().as_bytes())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_folder(kind: AgentKind, folder: &str) -> bool {
    let mut parts = folder.split(['/', '\\']);
    if parts.next() != Some(kind.name()) || parts.clone().next().is_none() {
        return false;
    }
    parts.all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.contains([':', '\0'])
            && !part.ends_with(['.', ' '])
    })
}

fn clean_label(label: Option<String>) -> Option<String> {
    label
        .map(|label| label.trim().to_owned())
        .filter(|label| !label.is_empty())
}

fn linked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(unix)]
    metadata.file_type().is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_records_names_for_the_agents_providers_are_theirs_never_opencodes() {
        for (named, kind, account) in [
            ("codex", AgentKind::Codex, "default"),
            ("codex@work", AgentKind::Codex, "work"),
            ("claude", AgentKind::Claude, "default"),
            ("codex-cli", AgentKind::Codex, "default"),
            ("opencode-go", AgentKind::OpenCode, "default"),
            ("anthropic", AgentKind::OpenCode, "default"),
        ] {
            let parsed = Provider::of_model(named).unwrap();
            assert_eq!(
                (parsed.kind, parsed.account.as_str()),
                (kind, account),
                "{named}"
            );
        }
        // Their state stays where it was kept; OpenCode's providers share its account's.
        assert_eq!(Provider::slot("codex"), "codex");
        assert_eq!(Provider::slot("opencode-go"), "opencode-agent");
    }
}
