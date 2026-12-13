//! Which of OpenCode's own conversations the saved ones here hold: a subagent's is under its own
//! ID, any other's is the one its OpenCode slot names. The slots are read from the files each time
//! (nothing is kept, so one changed or removed just now counts at once), all in one blocking task:
//! on a computer with thousands of conversations, a task for each took seconds.

use super::{SessionHeader, SessionStore, legacy_state, read_agent, read_header, slot_state};
use crate::accounts::AgentKind;
use serde_json::Value;
use std::{collections::BTreeMap, io, path::Path};

fn is_subagent(header: &SessionHeader) -> bool {
    let metadata = header.shared_fields().get("metadata").unwrap_or(&Value::Null);
    metadata["kuvoSubagent"] == true
        && metadata["kuvoAgent"].as_str().is_some_and(|agent| agent.eq_ignore_ascii_case("opencode"))
        && header.parent().is_some()
}

/// The conversation of OpenCode's that `id`'s slot names now. Its header is read only where it has
/// such a slot: most conversations are another agent's.
fn slot_native(root: &Path, id: &str) -> io::Result<Option<String>> {
    let provider = AgentKind::OpenCode.provider();
    let folder = root.join(id);
    let agent = read_agent(&folder)?;
    let may_name = match agent.get("threads") {
        Some(threads) => threads.get(provider).is_some(),
        None => !legacy_state(&agent).is_empty(),
    };
    if !may_name {
        return Ok(None);
    }
    let Some(header) = read_header(&folder, id)? else { return Ok(None) };
    let state = slot_state(&folder, &header, &agent, provider)?;
    Ok(state
        .get("opencodeSession")
        .or_else(|| state.get("acpSession"))
        .and_then(Value::as_str)
        .map(str::to_owned))
}

impl SessionStore {
    /// Every conversation of OpenCode's that one here holds, with the one that holds it.
    pub(crate) async fn opencode_natives(&self) -> io::Result<BTreeMap<String, String>> {
        let listing = self.listing().await?;
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || {
            let mut natives = BTreeMap::new();
            for header in listing.iter() {
                if is_subagent(header) {
                    natives.insert(header.id().to_owned(), header.id().to_owned());
                }
                if let Some(native) = slot_native(&root, header.id())? {
                    natives.insert(native, header.id().to_owned());
                }
            }
            Ok(natives)
        })
        .await?
    }

    /// The conversation here that holds OpenCode's `native`, where one does, as
    /// `opencode_natives` has it. The one under that ID and the `likely` one (which held it when
    /// last seen) are looked at first, as they are now; then the others, until one names it.
    pub(crate) async fn opencode_holder(
        &self,
        native: &str,
        likely: Option<String>,
    ) -> io::Result<Option<String>> {
        let listing = self.listing().await?;
        let (root, native) = (self.root.clone(), native.to_owned());
        tokio::task::spawn_blocking(move || {
            let names = |id: &str| -> io::Result<bool> {
                Ok(slot_native(&root, id)?.as_deref() == Some(native.as_str()))
            };
            if let Ok(at) = listing.binary_search_by(|header| header.id().cmp(native.as_str()))
                && (is_subagent(&listing[at]) || names(native.as_str())?)
            {
                return Ok(Some(native.clone()));
            }
            if let Some(likely) = likely
                && names(likely.as_str())?
            {
                return Ok(Some(likely));
            }
            for header in listing.iter() {
                if names(header.id())? {
                    return Ok(Some(header.id().to_owned()));
                }
            }
            Ok(None)
        })
        .await?
    }
}
