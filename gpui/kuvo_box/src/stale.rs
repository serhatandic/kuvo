//! The quiet line of a page showing another computer's data while it isn't answering
//! (`kuvo/computers/stale`, PROTOCOL.md "A computer that isn't answering"): every word the box's.

use serde::Deserialize;

use crate::{BoxClient, Result};

/// The feature that says a box words the line.
pub const FEATURE: &str = "computers.stale";

/// What a page saw as it read the computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// A refresh failed; what was read before is shown.
    Failed,
    /// A refresh is still on its way; what was read before is shown.
    Slow,
    /// Nothing was ever read from it.
    Never,
}

impl Seen {
    fn word(self) -> &'static str {
        match self {
            Seen::Failed => "failed",
            Seen::Slow => "slow",
            Seen::Never => "never",
        }
    }
}

/// One computer's line, as its box words it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Line {
    pub computer: String,
    #[serde(default)]
    pub name: String,
    /// `offline`, `updating`, `failed` or `unreached` (a word a newer box adds is drawn as its
    /// words).
    #[serde(default)]
    pub state: String,
    pub words: String,
    /// The words without what can't be changed, for a list's row that changes nothing.
    #[serde(default)]
    pub short: Option<String>,
    /// The page's controls that change that computer stay on (off only where the box knows it's
    /// away).
    #[serde(default = "yes")]
    pub writes: bool,
    #[serde(default)]
    pub retry: Option<String>,
    #[serde(default)]
    pub retrying: Option<String>,
    #[serde(default)]
    pub tried: Option<String>,
    /// The empty state's title and line, where nothing was read yet.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    /// How the computer's own page says it, where the box knows it's away.
    #[serde(default)]
    pub away: Option<Away>,
}

/// A computer that isn't answering, on its own page: under its name, and what to check.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Away {
    pub line: String,
    /// None: nothing is wrong (it's asleep).
    #[serde(default)]
    pub check: Option<Check>,
}

/// What to check of a computer that isn't answering, and the button that tries it now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Check {
    pub title: String,
    pub words: String,
    pub retry: String,
}

fn yes() -> bool {
    true
}

impl Line {
    /// Nothing was read from it yet: the page's empty state.
    pub fn unreached(&self) -> bool {
        self.state == "unreached"
    }

    /// The line for a row that changes nothing.
    pub fn short_words(&self) -> &str {
        self.short.as_deref().unwrap_or(&self.words)
    }
}

#[derive(Deserialize)]
struct Lines {
    #[serde(default)]
    lines: Vec<Line>,
}

impl BoxClient {
    /// `computer`'s line, from what the page saw, when its data is from (Unix ms) and whether Try
    /// Again just failed; times on `zone`'s clock (an IANA name).
    pub fn stale_line(&self, computer: &str, seen: Seen, since: Option<f64>, tried: bool, zone: &str) -> Result<Option<Line>> {
        let mut path = format!("kuvo/computers/stale?computer={}&seen={}&zone={}", crate::paths::query_value(computer), seen.word(), crate::paths::query_value(zone));
        if let Some(since) = since.filter(|since| since.is_finite() && *since > 0.) {
            path.push_str(&format!("&since={}", since as i64));
        }
        if tried {
            path.push_str("&tried=1");
        }
        Ok(self.get::<Lines>(&path)?.lines.into_iter().next())
    }

    /// A line for each computer this box knows is away, its data from when it was last heard from.
    pub fn stale_lines(&self, zone: &str) -> Result<Vec<Line>> {
        Ok(self.get::<Lines>(&format!("kuvo/computers/stale?zone={}", crate::paths::query_value(zone)))?.lines)
    }
}
