//! Rewind Codex at a user-message boundary. Older app servers count native turns;
//! 0.172 removed thread/rollback in favor of thread/revert on paginated threads.
use std::{io, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    rpc::{Failure, Rpc},
    session::{TurnSink, VendorState},
};

const LOAD: Duration = Duration::from_secs(60);
pub(super) const KEY: &str = "codexRewind";

#[derive(Serialize, Deserialize)]
struct Pending {
    message: String,
    target: Option<Target>,
}

/// The durable intent, saved before sending the destructive request. A retry reads
/// the history rather than dropping the same number of turns twice.
#[derive(Serialize, Deserialize)]
struct Target {
    cut: String,
    retained: usize,
    last: Option<String>,
}

pub(super) fn plan(mut state: VendorState, removed: &[Value]) -> Option<VendorState> {
    state.get("codexThread")?.as_str()?;
    // The prior cut might be upstream of this one even when its row isn't
    // in Kuvo's history any more. Without both boundaries proved, replay.
    if state.contains_key(KEY) {
        return None;
    }
    let first = removed.first()?;
    if first["type"] != "user" {
        return None;
    }
    let message = first["id"].as_str()?.to_owned();
    // Children and instruction changes made beyond the cut are no longer known.
    state.remove("codexSubagents");
    state.remove("codexTold");
    state.insert(
        KEY.into(),
        serde_json::to_value(Pending {
            message,
            target: None,
        })
        .ok()?,
    );
    Some(state)
}

fn method_missing(error: &Failure) -> bool {
    matches!(error, Failure::Refused(error) if error.code == -32601)
}

/// Both histories in oldest-first order. For new Codex the full-thread read is
/// deprecated: follow the maker's turn cursors instead.
async fn history(rpc: &Rpc, native: &str, paginated: bool) -> io::Result<Option<Vec<Value>>> {
    if !paginated {
        let reply = match rpc
            .request(
                "thread/read",
                Some(json!({"threadId": native, "includeTurns": true})),
                Some(LOAD),
            )
            .await
        {
            Ok(reply) => reply,
            Err(error) if method_missing(&error) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if reply["thread"]["id"] != native {
            return Err(io::Error::other("Codex returned another thread."));
        }
        return Ok(reply["thread"]["turns"].as_array().cloned());
    }
    let mut turns = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params =
            json!({"threadId": native, "limit": 100, "sortDirection": "asc", "itemsView": "full"});
        if let Some(cursor) = &cursor {
            params["cursor"] = json!(cursor);
        }
        let reply = match rpc
            .request("thread/turns/list", Some(params), Some(LOAD))
            .await
        {
            Ok(reply) => reply,
            Err(error) if method_missing(&error) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let page = reply["data"]
            .as_array()
            .ok_or_else(|| io::Error::other("Codex didn't return its history."))?;
        turns.extend(page.iter().cloned());
        let next = reply["nextCursor"].as_str().map(str::to_owned);
        if next.is_none() {
            return Ok(Some(turns));
        }
        if next == cursor || page.is_empty() {
            return Err(io::Error::other("Codex returned a repeated history page."));
        }
        cursor = next;
    }
}

/// Find the first user message in a native turn, not a steered message midway
/// through it. The latter has no exact native rewind, so it takes the portable
/// history path instead of losing earlier messages in that turn.
fn at_cut(turns: &[Value], message: &str) -> Option<Target> {
    let (index, turn) = turns.iter().enumerate().find(|(_, turn)| {
        (turn["itemsView"].is_null() || turn["itemsView"] == "full")
            && turn["items"]
                .as_array()
                .and_then(|items| items.iter().find(|item| item["type"] == "userMessage"))
                .is_some_and(|first| first["clientId"] == message)
    })?;
    Some(Target {
        cut: turn["id"].as_str()?.to_owned(),
        retained: index,
        last: if index == 0 {
            None
        } else {
            Some(turns[index - 1]["id"].as_str()?.to_owned())
        },
    })
}

fn prefix_matches(turns: &[Value], target: &Target) -> bool {
    turns.len() >= target.retained
        && target
            .retained
            .checked_sub(1)
            .and_then(|index| turns[index]["id"].as_str())
            == target.last.as_deref()
}

/// true: native conversation now ends exactly at the cut; false: its API can't
/// establish that cut, so do not resume this native thread.
pub(super) async fn apply(
    rpc: &Rpc,
    native: &str,
    paginated: bool,
    state: &mut VendorState,
    sink: &dyn TurnSink,
) -> io::Result<bool> {
    let Some(pending) = state.get(KEY) else {
        return Ok(true);
    };
    let mut pending: Pending = serde_json::from_value(pending.clone())?;
    let turns = match history(rpc, native, paginated).await? {
        Some(turns) => turns,
        None => return Ok(false),
    };
    if pending.target.is_none() {
        let Some(target) = at_cut(&turns, &pending.message) else {
            return Ok(false);
        };
        pending.target = Some(target);
        let mut saved = state.clone();
        saved.insert(KEY.into(), serde_json::to_value(&pending)?);
        sink.save_state(saved.clone()).await?;
        *state = saved;
    }
    let target = pending.target.as_ref().expect("target saved");
    if !prefix_matches(&turns, target) {
        return Ok(false);
    }
    if turns.len() > target.retained {
        if turns[target.retained]["id"] != target.cut {
            return Ok(false);
        }
        let (method, params) = if paginated {
            (
                "thread/revert",
                json!({"threadId":native, "beforeTurnId":target.cut}),
            )
        } else {
            (
                "thread/rollback",
                json!({"threadId":native, "numTurns":turns.len() - target.retained}),
            )
        };
        match rpc.request(method, Some(params), Some(LOAD)).await {
            Ok(_) => {}
            Err(error) if method_missing(&error) => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        let Some(after) = history(rpc, native, paginated).await? else {
            return Err(io::Error::other(
                "Codex's rewound history could not be read.",
            ));
        };
        if after.len() != target.retained || !prefix_matches(&after, target) {
            return Err(io::Error::other(
                "Codex did not rewind to the requested turn.",
            ));
        }
    }
    let mut saved = state.clone();
    saved.remove(KEY);
    sink.save_state(saved.clone()).await?;
    *state = saved;
    Ok(true)
}
