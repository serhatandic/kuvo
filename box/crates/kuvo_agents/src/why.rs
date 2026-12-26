//! Why something a person asked for came to nothing, as Kuvo says it: one short sentence with what
//! to do next. What a program printed and the command for a terminal are details, apart from it.

use std::{fmt, io};

use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    /// Its maker's servers couldn't be reached, or the connection broke.
    NoConnection,
    /// It started, and then nothing moved any more.
    Stalled,
    NoRoom,
    /// What was loaded isn't what its maker published.
    Damaged,
    /// Its installer ended without the program, for a reason of its own.
    Installer,
    /// An agent that started and never gave its sign-in page.
    NoPage,
}

impl Why {
    /// Why `name`'s install failed.
    pub fn install_words(self, name: &str) -> String {
        match self {
            Self::NoConnection => format!("{name} couldn’t be downloaded. Check the connection, then try again."),
            Self::Stalled => format!("The {name} install stopped moving. Check the connection, then try again."),
            Self::NoRoom => format!("There’s no room for {name}. Free some space, then try again."),
            Self::Damaged => format!("{name} didn’t pass its check after the download. Try again."),
            Self::Installer | Self::NoPage => format!("{name}’s installer reported an error. Try again."),
        }
    }

    /// Why `name`'s update failed, unless only its updater knows. It goes on as it was.
    pub(crate) fn update_words(self, name: &str) -> Option<String> {
        Some(match self {
            Self::NoConnection => format!("The {name} update couldn’t be downloaded. Check the connection, then try again."),
            Self::Stalled => format!("The {name} update stopped moving. Check the connection, then try again."),
            Self::NoRoom => format!("There’s no room for the {name} update. Free some space, then try again."),
            Self::Damaged => format!("The {name} update didn’t pass its check after the download. Try again."),
            Self::Installer | Self::NoPage => return None,
        })
    }

    /// Why a sign-in to `name` failed before its page was there.
    pub fn sign_in_words(self, name: &str) -> String {
        match self {
            Self::NoConnection => format!("What {name} needs couldn’t be downloaded. Check the connection, then try again."),
            Self::Stalled => format!("The download of what {name} needs stopped moving. Check the connection, then try again."),
            Self::NoRoom => format!("There’s no room for what {name} needs. Free some space, then try again."),
            Self::Damaged => format!("What {name} needs didn’t pass its check after the download. Try again."),
            Self::Installer => format!("{name} couldn’t be made ready. Try again."),
            Self::NoPage => format!("{name} didn’t open its sign-in page. Try again."),
        }
    }

    /// What a failed installer printed, or its curl, PowerShell or Bun.
    pub(crate) fn printed(text: &str) -> Self {
        let text = text.to_lowercase();
        let says = |words: &[&str]| words.iter().any(|word| text.contains(word));
        if says(&["no space left", "enospc", "not enough space on the disk", "disk quota exceeded"]) {
            Self::NoRoom
        } else if says(&["stalltimeouterror", "download stalled"]) {
            Self::Stalled
        } else if says(&[
            // curl: no address, no answer, a broken or refused connection, a transfer cut off.
            "curl: (5)", "curl: (6)", "curl: (7)", "curl: (16)", "curl: (18)", "curl: (28)", "curl: (35)",
            "curl: (52)", "curl: (55)", "curl: (56)", "curl: (92)",
            "could not resolve", "couldn't connect", "failed to connect", "network is unreachable", "connection refused", "connection reset",
            "remote name could not be resolved", "unable to connect to the remote server", "underlying connection was closed",
            "connectionrefused", "connectionclosed", "failedtoopensocket", "enotfound", "econnreset", "etimedout",
        ]) {
            Self::NoConnection
        } else if says(&["checksum verification failed", "integrity check failed", "checksum mismatch", "checksum did not match"]) {
            Self::Damaged
        } else {
            Self::Installer
        }
    }

    /// What an error of Kuvo's own download or install says of it, where it says any.
    pub fn of(error: &io::Error) -> Option<Self> {
        if let Some(known) = error.get_ref().and_then(|error| error.downcast_ref::<Known>()) {
            return Some(known.why);
        }
        if let Some(sent) = error.get_ref().and_then(|error| error.downcast_ref::<reqwest::Error>()) {
            return Some(if sent.is_timeout() && !sent.is_connect() { Self::Stalled } else { Self::NoConnection });
        }
        (error.kind() == io::ErrorKind::StorageFull).then_some(Self::NoRoom)
    }

    /// An error that says why, with `details` of its own.
    pub(crate) fn error(self, details: impl Into<String>) -> io::Error {
        let kind = match self {
            Self::Stalled | Self::NoPage => io::ErrorKind::TimedOut,
            Self::NoRoom => io::ErrorKind::StorageFull,
            Self::Damaged => io::ErrorKind::InvalidData,
            Self::NoConnection | Self::Installer => io::ErrorKind::Other,
        };
        io::Error::new(kind, Known { why: self, details: details.into() })
    }
}

#[derive(Debug)]
struct Known {
    why: Why,
    details: String,
}

impl fmt::Display for Known {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str(&self.details)
    }
}

impl std::error::Error for Known {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_installer_prints_says_why_it_failed() {
        for (printed, why) in [
            ("curl: (6) Could not resolve host: claude.ai", Why::NoConnection),
            ("curl: (18) transfer closed with 1234 bytes remaining to read", Why::NoConnection),
            ("curl: (23) Failure writing output to destination\nNo space left on device", Why::NoRoom),
            ("irm : The remote name could not be resolved: 'claude.ai'", Why::NoConnection),
            ("Checksum verification failed", Why::Damaged),
            ("StallTimeoutError: Download stalled: no data received for 120 seconds", Why::Stalled),
            ("curl: (22) The requested URL returned error: 503", Why::Installer),
            ("", Why::Installer),
        ] {
            assert_eq!(Why::printed(printed), why, "{printed}");
        }
    }

    #[test]
    fn an_error_keeps_its_reason_through_the_layers_above() {
        let error = Why::Stalled.error("bun install: nothing moved");
        assert_eq!((Why::of(&error), error.to_string().as_str()), (Some(Why::Stalled), "bun install: nothing moved"));
        assert_eq!(Why::of(&io::Error::from(io::ErrorKind::StorageFull)), Some(Why::NoRoom));
        assert_eq!(Why::of(&io::Error::other("Its own words")), None);
    }
}
