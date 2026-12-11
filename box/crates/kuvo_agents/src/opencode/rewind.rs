//! OpenCode's native reversible boundary. Kuvo already restores the project,
//! so the native operation cuts only OpenCode's history, never the files.

use std::{io, path::Path};

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::session::{TurnSink, VendorState};

use super::server::{Use, encode};

pub(super) const SESSION: &str = "opencodeSession";
// COMPAT(2027-03-11): Read the old ACP session name from portable OpenCode state. Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub(super) const LEGACY_SESSION: &str = "acpSession";
const REWIND: &str = "opencodeRewind";
const ATTEMPTS: &str = "opencodePromptAttempts";

#[derive(Serialize, Deserialize)]
struct Rewind {
    candidates: Vec<String>,
    /// Kept before staging or committing. A missing selected message with no
    /// staged boundary means the commit was already applied.
    #[serde(default)]
    selected: Option<String>,
}

/// Preserve the original native prompt ahead of later recovery attempts.
pub(super) fn remember_original(state: &mut VendorState, prompt: &str) {
    let attempts = state.entry(ATTEMPTS).or_insert_with(|| json!({}));
    if let Some(attempts) = attempts.as_object_mut() {
        attempts.entry(prompt).or_insert_with(|| json!([prompt]));
    }
}

/// A prompt's native ID normally equals its Kuvo ID. Older automatic selections and recovery attempts
/// need distinct native IDs, so keep their mapping before sending them.
pub(super) fn remember_attempt(state: &mut VendorState, prompt: &str, native: &str) {
    let attempts = state.entry(ATTEMPTS).or_insert_with(|| json!({}));
    if let Some(attempts) = attempts.as_object_mut() {
        let ids = attempts.entry(prompt).or_insert_with(|| json!([]));
        if let Some(ids) = ids.as_array_mut() {
            ids.push(native.into());
        }
    }
}

pub(super) fn planned(mut state: VendorState, removed: &[Value]) -> Option<VendorState> {
    state
        .get(SESSION)
        .or_else(|| state.get(LEGACY_SESSION))?
        .as_str()?;
    if state.contains_key(REWIND) {
        // Two outstanding cuts cannot safely share a single native boundary.
        return None;
    }
    // Only the first removed user message is an exact boundary. A later
    // match could leave an earlier (older automatic or model-switch) turn behind.
    let row = removed.first()?;
    if !matches!(row["type"].as_str(), Some("user" | "synthetic")) {
        return None;
    }
    let id = row["id"].as_str()?;
    let mut candidates = state
        .get(ATTEMPTS)
        .and_then(|attempts| attempts[id].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    candidates.push(id.to_owned());
    if let Some(attempts) = state.get_mut(ATTEMPTS).and_then(Value::as_object_mut) {
        for row in removed {
            if let Some(id) = row["id"].as_str() {
                attempts.remove(id);
            }
        }
    }
    state.insert(
        REWIND.into(),
        serde_json::to_value(Rewind {
            candidates,
            selected: None,
        })
        .ok()?,
    );
    Some(state)
}

/// Whether the old native session can be resumed. The pending plan stays
/// durable until its native boundary is committed. No new prompt precedes it.
/// The OpenCode 2.2.6 OpenAPI contract defines revert/stage (files:false) and
/// revert/commit: https://github.com/anomalyco/opencode/blob/v2.2.6/packages/protocol/openapi.json
pub(super) async fn apply(
    state: &mut VendorState,
    native: &str,
    info: &Value,
    used: &Use,
    directory: &Path,
    sink: &dyn TurnSink,
) -> io::Result<bool> {
    let Some(plan) = state.get(REWIND) else {
        return Ok(true);
    };
    let mut plan: Rewind = serde_json::from_value(plan.clone())?;
    let at = format!("api/session/{}", encode(native));
    let staged = info["revert"]["messageID"].as_str();

    if plan.selected.is_none() {
        for candidate in &plan.candidates {
            match used
                .call(
                    Method::GET,
                    &format!("{at}/message/{}", encode(candidate)),
                    None,
                    Some(directory),
                )
                .await
            {
                Ok(_) => {
                    plan.selected = Some(candidate.clone());
                    break;
                }
                Err(failure) if failure.status == Some(404) => {}
                Err(failure) => return Err(failure.into()),
            }
        }
        if plan.selected.is_none() {
            // A missing boundary (e.g. a older automatic turn that didn't save its
            // native prompt ID) cannot safely be resumed. Use portable history.
            // Also clear the resident's handover cursor now, before the new
            // session can be saved. A crash before its first prompt must not
            // resume the fresh session without the portable history.
            let fresh = VendorState::new();
            sink.save_fresh_state(fresh.clone()).await?;
            *state = fresh;
            return Ok(false);
        }
        let mut next = state.clone();
        next.insert(REWIND.into(), serde_json::to_value(&plan)?);
        sink.save_state(next.clone()).await?;
        *state = next;
    }
    let selected = plan.selected.as_deref().expect("selected above");
    if staged != Some(selected) {
        match used
            .call(
                Method::GET,
                &format!("{at}/message/{}", encode(selected)),
                None,
                Some(directory),
            )
            .await
        {
            Ok(_) => {
                match used
                    .call(
                        Method::POST,
                        &format!("{at}/revert/stage"),
                        Some(&json!({"messageID": selected, "files": false})),
                        Some(directory),
                    )
                    .await
                {
                    Ok(_) => {}
                    Err(failure) if matches!(failure.status, Some(404 | 405 | 501)) => {
                        let fresh = VendorState::new();
                        sink.save_fresh_state(fresh.clone()).await?;
                        *state = fresh;
                        return Ok(false);
                    }
                    Err(failure) => return Err(failure.into()),
                }
            }
            // The selected message existed when we saved the plan; if it is
            // no longer present, the earlier commit succeeded.
            Err(failure) if failure.status == Some(404) && staged.is_none() => {
                let mut next = state.clone();
                next.remove(REWIND);
                sink.save_state(next.clone()).await?;
                *state = next;
                return Ok(true);
            }
            Err(failure) => return Err(failure.into()),
        }
    }
    match used
        .call(
            Method::POST,
            &format!("{at}/revert/commit"),
            None,
            Some(directory),
        )
        .await
    {
        Ok(_) => {}
        Err(failure) if matches!(failure.status, Some(404 | 405 | 501)) => {
            let fresh = VendorState::new();
            sink.save_fresh_state(fresh.clone()).await?;
            *state = fresh;
            return Ok(false);
        }
        Err(failure) => return Err(failure.into()),
    }
    // Verify the boundary actually disappeared before releasing the plan.
    match used
        .call(
            Method::GET,
            &format!("{at}/message/{}", encode(selected)),
            None,
            Some(directory),
        )
        .await
    {
        Err(failure) if failure.status == Some(404) => {}
        Ok(_) => {
            return Err(io::Error::other(
                "OpenCode did not commit the requested cut.",
            ));
        }
        Err(failure) => return Err(failure.into()),
    }
    let mut next = state.clone();
    next.remove(REWIND);
    sink.save_state(next.clone()).await?;
    *state = next;
    Ok(true)
}
