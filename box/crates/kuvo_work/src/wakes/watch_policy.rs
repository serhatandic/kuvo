//! Whether a watch's check may run by itself: by the mode and rules its conversation goes by here
//! now, as a command of its agent's own, or by what the person allowed.
//!
//! What they allow is one command in one folder, for the rules of theirs that asked about it: only
//! a digest of that is kept (`Reading::consent`), so another folder or a new rule asks again.
use super::{Places, Wakes, changes::Not, folder::text};
use kuvo_agents::permissions::{
    ConfigLocation, Decision, NOT_ALLOWED, Resources, Standing, command_standing,
    external_directory_pattern, folder_outside, folder_standing,
};
use kuvo_store::wakes::{Place, Reading, Waits};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub(super) const UNSURE: &str = "Kuvo couldn’t check Settings › Permissions, so nothing was set. Try again in a moment.";

/// What an agent hears that sets a watch for a conversation that asks, where nobody was asked.
const ELSEWHERE: &str = "That conversation asks before running commands, and a watch runs its check by itself: ask it to set this one, so the user is asked there.";

/// Who sets a watch, and so how the person is asked about its check where that's needed.
#[derive(Clone, Copy)]
pub(crate) enum By<'a> {
    /// The tool, called by its conversation or a subagent of it: Kuvo asks them.
    Tool(&'a str, &'a CancellationToken),
    /// `kuvo-wake`, typed in the conversation itself: what asks before its commands asked them about
    /// that one, which has the check written out.
    Shell,
    /// Anyone else: nobody was asked.
    Other,
}

pub(super) struct Check {
    pub directory: PathBuf,
    outside: Option<String>,
    refused: bool,
    /// A rule of theirs asks about it, not its mode alone.
    ruled: bool,
    /// What the person's yes to it is kept as; none where it needs none.
    pub consent: Option<String>,
}

impl Check {
    /// Why it may not run now, with what's kept of its watch.
    pub fn waits(&self, reading: &Reading) -> Option<Waits> {
        if self.refused {
            return Some(Waits::Refused);
        }
        let asks = if self.ruled { Waits::Ruled } else { Waits::Asks };
        (self.consent.is_some() && self.consent != reading.consent).then_some(asks)
    }
}

impl Places {
    pub(super) fn watch_directory(&self, place: &Place) -> PathBuf {
        let folder = self.folder(place);
        [
            place.directory.clone().into(),
            text(&folder.join("directory")).into(),
            folder,
            self.home.clone(),
        ]
        .into_iter()
        .find(|directory: &PathBuf| directory.is_absolute() && directory.is_dir())
        .unwrap_or_default()
    }
}

/// `command` in `directory`, for the conversation `data` (as it's kept). An error: it can't be told now.
pub(super) async fn weigh(
    home: &Path,
    data: &Value,
    directory: PathBuf,
    command: &str,
) -> std::io::Result<Check> {
    let location = match kuvo_os::mac_box::mac_home_checked(home)? {
        true => ConfigLocation::Desktop,
        false => ConfigLocation::Machine,
    };
    let own = data["location"]["directory"].as_str().or(data["directory"].as_str()).map(Path::new);
    let own = own.filter(|own| own.is_absolute() && own.is_dir()).unwrap_or(&directory);
    let rules = Resources::load(home, data).await?;
    let outside = folder_outside(own, &directory).then(|| external_directory_pattern(&directory));
    let run = command_standing(home, location, own, data, command).await?;
    let there = folder_standing(home, location, own, data, &directory).await?;
    let mut refused = [run, there].contains(&Standing::Refused);
    // (One from before the modes has no rule on folders, and goes on as it ran.)
    let mut asks = run == Standing::Asks || there == Standing::Asks && run != Standing::AsBefore;
    let (mut ruled, mut matching) = (false, Vec::new());
    for (action, name) in std::iter::once(("shell", command))
        .chain(outside.as_deref().map(|folder| ("external_directory", folder)))
    {
        match rules.decision(action, &[name.into()]) {
            Some(Decision::Deny) => refused = true,
            Some(Decision::Ask) => {
                (asks, ruled) = (true, true);
                matching.extend(rules.asks_for(action, name));
            }
            None => {}
        }
    }
    let consent = match asks {
        true => {
            let bytes = serde_json::to_vec(&(command, &directory, matching))?;
            Some(hex::encode(Sha256::digest(bytes)))
        }
        false => None,
    };
    Ok(Check { directory, outside, refused, ruled, consent })
}

impl Wakes {
    /// `check` for a watch `session` is to have, once the person was asked where it needs that.
    pub(super) async fn approved(&self, session: &str, data: &Value, directory: PathBuf, check: &str, by: By<'_>) -> Result<Check, Not> {
        let weighed = weigh(&self.places().home, data, directory, check).await.map_err(|error| {
            eprintln!("Kuvo could not check a watch: {error}");
            Not::now(UNSURE)
        })?;
        if weighed.refused {
            return Err(Not::now(NOT_ALLOWED));
        }
        let (caller, cancel) = match by {
            By::Tool(caller, cancel) if weighed.consent.is_some() || caller != session => (caller, cancel.clone()),
            // (A rule about the check itself always gets its own answer.)
            By::Shell if weighed.ruled => (session, CancellationToken::new()),
            By::Other if weighed.consent.is_some() => return Err(Not::now(ELSEWHERE)),
            _ => return Ok(weighed),
        };
        let source = self.inner.engine.agent_source().ok_or_else(Not::here)?;
        let shown = weighed.directory.to_string_lossy();
        match source.approve_command(session, caller, check, Some(&shown), weighed.outside.as_deref(), None, None, cancel).await {
            Ok(true) => Ok(weighed),
            Ok(false) => Err(Not::now(NOT_ALLOWED)),
            Err(_) => Err(Not::now("Kuvo couldn’t ask about this watch.")),
        }
    }
}
