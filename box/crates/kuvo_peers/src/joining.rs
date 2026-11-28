//! A machine still joining, as the computers list says it: where it stands now and one plain line
//! for its row (`title` for the sidebar, `detail` beside it), from the update worker's record.

use kuvo_protocol::routes::types::{
    GetKuvoComputersStatus200ComputersItemJoining as Joining,
    GetKuvoComputersStatus200ComputersItemJoiningReason2 as Reason,
    GetKuvoComputersStatus200ComputersItemJoiningState3 as State,
};

use crate::reach::Millis;

/// How long after its first try a machine reads as just started.
const STARTING_FOR: Millis = 2 * 60_000;

/// What its row says: the state, the short title and the line.
pub(crate) struct Said {
    pub state: State,
    pub title: &'static str,
    pub detail: String,
}

/// Where `name` stands at `now`: its next try under way (due, or asked for with Try Again), just
/// started (its first try a moment ago), or waiting until its next try (Try Again offered).
pub(crate) fn said(name: &str, joining: &Joining, now: Millis) -> Said {
    let number = |value: &Option<serde_json::Number>| value.as_ref().and_then(serde_json::Number::as_i64);
    let since = joining.since.as_i64().unwrap_or_default();
    let tries = number(&joining.tries).unwrap_or(1);
    let next = number(&joining.next);
    if next.is_some_and(|next| next <= now) {
        return Said {
            state: State::Trying,
            title: "Trying again…",
            detail: "Trying again now…".into(),
        };
    }
    if tries <= 1 && now - since < STARTING_FOR {
        return Said {
            state: State::Starting,
            title: "Finishing the update…",
            detail: "Finishing the update…".into(),
        };
    }
    let why = match joining.reason {
        Reason::Busy => format!("{name} is busy"),
        Reason::Failed => format!("{name} couldn’t finish its update"),
    };
    let when = next.map_or_else(|| "Kuvo tries again by itself".to_owned(), |next| format!("trying again {}", within(next - now)));
    Said {
        state: State::Waiting,
        title: "Waiting to finish…",
        detail: format!("{why}, {when}"),
    }
}

/// "in 4 minutes", "in about 2 hours": when a wait ends, in plain words.
fn within(wait: Millis) -> String {
    let minutes = (wait + 59_999) / 60_000;
    match minutes {
        ..=1 => "in a minute".into(),
        2..=59 => format!("in {minutes} minutes"),
        _ => match (minutes + 30) / 60 {
            1 => "in about an hour".into(),
            hours => format!("in about {hours} hours"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Millis = 1_800_000_000_000;

    fn joining(reason: Reason, since: Millis, tries: Option<i64>, next: Option<i64>) -> Joining {
        Joining {
            reason,
            since: since.into(),
            state: State::Waiting,
            tries: tries.map(Into::into),
            next: next.map(Into::into),
        }
    }

    #[test]
    fn a_first_try_a_moment_ago_reads_as_just_started() {
        let said = said("lokum", &joining(Reason::Busy, NOW - 30_000, Some(1), Some(NOW + 15 * 60_000)), NOW);
        assert_eq!(said.state, State::Starting);
        assert_eq!((said.title, said.detail.as_str()), ("Finishing the update…", "Finishing the update…"));
    }

    #[test]
    fn a_wait_says_why_and_when_in_plain_words() {
        let busy = said("lokum", &joining(Reason::Busy, NOW - 20 * 60_000, Some(2), Some(NOW + 4 * 60_000 - 500)), NOW);
        assert_eq!(busy.state, State::Waiting);
        assert_eq!((busy.title, busy.detail.as_str()), ("Waiting to finish…", "lokum is busy, trying again in 4 minutes"));
        let failed = said("lab", &joining(Reason::Failed, NOW - 3 * 60_000, Some(1), Some(NOW + 2 * 3_600_000)), NOW);
        assert_eq!(failed.detail, "lab couldn’t finish its update, trying again in about 2 hours");
        let soon = said("lab", &joining(Reason::Failed, NOW - 3 * 60_000, Some(3), Some(NOW + 10_000)), NOW);
        assert_eq!(soon.detail, "lab couldn’t finish its update, trying again in a minute");
    }

    #[test]
    fn a_try_due_or_asked_for_reads_as_under_way() {
        // Try Again clears its wait (`next` 0); a due one is tried on the next round.
        for next in [0, NOW - 1] {
            let said = said("lokum", &joining(Reason::Busy, NOW - 20 * 60_000, Some(3), Some(next)), NOW);
            assert_eq!(said.state, State::Trying);
            assert_eq!((said.title, said.detail.as_str()), ("Trying again…", "Trying again now…"));
        }
    }

    #[test]
    fn a_record_without_its_tries_or_next_still_reads_sensibly() {
        let said = said("lokum", &joining(Reason::Busy, NOW - 20 * 60_000, None, None), NOW);
        assert_eq!(said.state, State::Waiting);
        assert_eq!(said.detail, "lokum is busy, Kuvo tries again by itself");
    }
}
