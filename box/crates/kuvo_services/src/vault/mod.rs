//! Vault metadata and the separate platform authority for its values.
mod activity;
mod ask_routes;
mod asks;
mod bitwarden;
mod broker;
mod client;
mod command;
mod crypto;
mod copies;
mod encrypted;
mod fill;
mod helper;
mod holder;
mod identity;
mod import;
mod items;
#[cfg(target_os = "macos")]
mod mac_wipe;
mod mask;
mod replay;
mod routes;
mod session_asks;
mod signed;
mod ssh_agent;
mod ssh_keys;
mod store;
mod system_key;
#[cfg(feature = "agent-runtime-fixture")]
pub(crate) use system_key::isolated as isolated_fixture_home;
mod tools;
#[cfg(test)]
mod pool_load_tests;
pub(crate) use asks::asked_and_open;
pub(crate) use tools::VaultToolOrigin;
#[cfg(test)]
pub(crate) use tools::definitions as tool_definitions;

pub use holder::Holder;
#[cfg(target_os = "macos")]
pub use mac_wipe::clear_mac_app_link_keys;

pub use mask::{Hidden, mask};
pub use routes::Resident;
pub(crate) use routes::{VerifiedVaultClient, on_this_computer};
pub use session_asks::{
    VaultAsk, VaultAskCaller, VaultAskReply, VaultCard, VaultDecision, VaultNeed, VaultWaiting,
};

pub use crypto::{Secret, Values};
pub use encrypted::Encrypted;
pub use helper::Launch;
pub use items::{Item, Kind};
pub(crate) use items::site_of;
pub use signed::{File, Generation, Signed};
pub use store::{Grant, How, State, Vault, Who};

use std::{borrow::Cow, fmt, io};

/// Copy default shared by Vault Add and inline item requests.
pub(crate) const ADD_ONLY_HERE: bool = false;

pub const LOCKED: &str = "This computer's vault is locked. Its older key is needed once, or the computer's safe store isn't available. The saved items haven't been removed.";
pub const TAMPERED: &str = "The vault's files were damaged or changed outside Kuvo, so it uses none of them, and nothing can be added. The files and the passwords are left as they are.";

#[derive(Debug)]
pub struct Error {
    pub status: u16,
    pub message: Cow<'static, str>,
    source: Option<io::Error>,
}

impl Error {
    pub(crate) fn refused(status: u16, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status,
            message: message.into(),
            source: None,
        }
    }

    pub(crate) fn disk(message: &'static str, source: io::Error) -> Self {
        Self {
            status: 503,
            message: message.into(),
            source: Some(source),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_ref().map(|error| error as _)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A kill point for the crash scenarios: the step a test names fails once, as
/// if the box died there, and the scenario reopens the vault from disk.
#[cfg(not(test))]
#[inline(always)]
pub(crate) fn cut(_: &'static str) -> Result<()> {
    Ok(())
}

#[cfg(test)]
thread_local! {
    static CUT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn cut(step: &'static str) -> Result<()> {
    if CUT.with(|cut| cut.get() == Some(step)) {
        CUT.with(|cut| cut.set(None));
        return Err(Error::refused(503, format!("killed at {step}")));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn cut_at(step: Option<&'static str>) {
    CUT.with(|cut| cut.set(step));
}

pub(crate) fn check_id(id: &str) -> Result<()> {
    if id.strip_prefix("v_").is_some_and(|suffix| {
        suffix.len() == 10
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    }) {
        Ok(())
    } else {
        Err(Error::refused(400, "That isn't an item."))
    }
}

pub use command::command_environment;

/// A file's size as people say it: "812 bytes", "34 KB", "1.2 MB".
pub(crate) fn size_words(bytes: u64) -> String {
    kuvo_protocol::display_words::file_size(bytes)
}
