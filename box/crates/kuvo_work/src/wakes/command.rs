//! `kuvo-wake`, the command an agent or a person types: what was typed goes to the running Kuvo,
//! which does it as the wake-up tools do. The command itself reads and keeps nothing.

use std::{path::Path, time::Duration};

use kuvo_server::ssh::{self, Unanswered};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::verbs::Verb;

pub const ROUTE: &str = "kuvo/wake-command";

pub const USAGE: &str = "\
Usage:
  kuvo-wake add <when> [--every <repeat>] [--summary <line>] <note>
      when: +30m, +2h, +1d, or a time like 2026-10-16T09:00 on this computer's clock
      repeat: 30m, 2h, 1d, 1w (at least 5m), or weekdays; it keeps coming back until canceled
      summary: one short line the user sees for it in the conversation; you get the whole note
  kuvo-wake list
  kuvo-wake watch <every> <check> [--summary <line>] <note>
      every 5m or more, 2h, 1d: runs the check, a shell command, and wakes you when what it prints changes
  kuvo-wake cancel <id>
Each is for the conversation that runs it; before the verb, a bot's ID or a session's (ses_...) names another.
Times are on this computer's clock, or in the time zone in the folder's timezone file.";

/// How long a start or a restart of Kuvo is waited for.
pub const WAIT: Duration = Duration::from_secs(60);
/// How long it waits without saying so.
const QUIET: Duration = Duration::from_secs(5);

/// What was typed: whose wake-ups (none for the conversation that runs it), and what to do.
#[derive(Debug, PartialEq, Eq)]
pub struct Asked {
    pub whose: Option<String>,
    pub verb: Verb,
}

/// None for what isn't one of the command's shapes.
pub fn parse(words: &[String]) -> Option<Asked> {
    let (first, rest) = words.split_first()?;
    let own = ["add", "list", "watch", "cancel"].contains(&first.as_str());
    let (whose, verb, rest) = match rest.split_first() {
        _ if own => (None, first, rest),
        Some((verb, rest)) => (Some(first.clone()), verb, rest),
        None => return None,
    };
    let verb = match (verb.as_str(), rest) {
        ("list", _) => Verb::List,
        ("cancel", [id, ..]) => Verb::Cancel { id: id.clone() },
        ("add", [when, rest @ ..]) => {
            let ([every, summary], note) = options(["--every", "--summary"], rest);
            Verb::Add { when: when.clone(), every, summary, note }
        }
        ("watch", [every, check, rest @ ..]) => {
            let ([summary], note) = options(["--summary"], rest);
            Verb::Watch { every: every.clone(), check: check.clone(), summary, note }
        }
        _ => return None,
    };
    Some(Asked { whose, verb })
}

/// The options before a note, and the note: the words after them.
fn options<const N: usize>(names: [&str; N], mut words: &[String]) -> ([Option<String>; N], String) {
    let mut given = [const { None }; N];
    while let [name, value, rest @ ..] = words
        && let Some(at) = names.iter().position(|each| each == name)
    {
        given[at] = Some(value.clone());
        words = rest;
    }
    (given, words.join(" ").trim().to_owned())
}

/// `words` asked of the Kuvo at `home`, for the conversation `session` whose shell this is: the
/// exit status, and what to say. `waiting` is told once when it takes long.
pub async fn ask(home: &Path, words: &[String], session: Option<&str>, wait: Duration, waiting: impl FnOnce()) -> (u8, String) {
    let Some(asked) = parse(words) else {
        let help = matches!(words, [word] if ["help", "--help", "-h"].contains(&word.as_str()));
        return (if help { 0 } else { 2 }, USAGE.to_owned());
    };
    let reads = asked.verb == Verb::List;
    // (Where a conversation asks before commands, the watch tool sends the agent here.)
    let watches = matches!(asked.verb, Verb::Watch { .. });
    // (Named, so that asked again after a restart it's still done once.)
    let body = json!({ "words": words, "session": session, "operation": kuvo_store::age::operation() });
    let request = json!({ "method": "POST", "path": ROUTE, "body": body });
    let answer = ssh::ask(home, &request, Instant::now() + wait);
    tokio::pin!(answer);
    let answer = match tokio::time::timeout(QUIET, &mut answer).await {
        Ok(answer) => answer,
        Err(_) => {
            waiting();
            answer.await
        }
    };
    let unchanged = if reads { "" } else { ", so nothing was changed" };
    match answer {
        Ok(answer) => {
            let body: Value = answer["body"].as_str().and_then(|body| serde_json::from_str(body).ok()).unwrap_or_default();
            match body["text"].as_str() {
                Some(text) => (body["status"].as_u64().and_then(|status| u8::try_from(status).ok()).unwrap_or(1), text.to_owned()),
                None => {
                    let why = body["message"].as_str().unwrap_or("It gave no reason.");
                    (1, format!("Kuvo couldn't do this: {why} See kuvo-wake list before you try again."))
                }
            }
        }
        Err(Unanswered::NotReached) => (1, format!("Kuvo isn't running on this computer{unchanged}. Try again once it runs.")),
        Err(Unanswered::NotLet) if watches => (1, format!("This shell isn't allowed to reach Kuvo{unchanged}. Run this again outside the sandbox, with the user's approval, or use the watch_for_change tool.")),
        Err(Unanswered::NotLet) => (1, format!("This shell isn't allowed to reach Kuvo{unchanged}. Use the schedule_wake_up, watch_for_change, list_wake_ups and cancel_wake_up tools instead.")),
        Err(Unanswered::Unheard) if reads => (1, "Kuvo didn't answer. Try again in a moment.".into()),
        Err(Unanswered::Unheard) if watches => (1, "There's no answer yet. Where the user is asked about this check, the watch is set once they allow it. See kuvo-wake list before you try again.".into()),
        Err(Unanswered::Unheard) => (1, "Kuvo didn't answer, so it isn't known whether this went through. See kuvo-wake list before you try again.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(words: &[&str]) -> Option<Asked> {
        parse(&words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn what_is_typed_is_read() {
        let some = |text: &str| Some(text.to_owned());
        let own = |verb| Some(Asked { whose: None, verb });
        assert_eq!(
            typed(&["add", "+2h", "--summary", "CI", "--every", "1d", "Check", "CI."]),
            own(Verb::Add { when: "+2h".into(), every: some("1d"), summary: some("CI"), note: "Check CI.".into() })
        );
        // (An option after the note's first word is the note's.)
        assert_eq!(
            typed(&["add", "+2h", "Run it with", "--every", "1d"]),
            own(Verb::Add { when: "+2h".into(), every: None, summary: None, note: "Run it with --every 1d".into() })
        );
        assert_eq!(
            typed(&["watch", "5m", "git log -1", "--summary", "Main", "Say what changed."]),
            own(Verb::Watch { every: "5m".into(), check: "git log -1".into(), summary: some("Main"), note: "Say what changed.".into() })
        );
        assert_eq!(typed(&["bot_scout", "list"]), Some(Asked { whose: some("bot_scout"), verb: Verb::List }));
        assert_eq!(typed(&["ses_a", "cancel", "Abc123"]), Some(Asked { whose: some("ses_a"), verb: Verb::Cancel { id: "Abc123".into() } }));
        for no in [&[][..], &["help"], &["cancel"], &["add"], &["watch", "5m"], &["fire", "bots", "record"], &["bot_scout", "check"]] {
            assert_eq!(typed(no), None, "{no:?}");
        }
    }

    #[tokio::test]
    async fn without_kuvo_running_it_says_so_and_what_is_certain() {
        let home = tempfile::tempdir().unwrap();
        let ask = async |words: &[&str]| {
            let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
            ask(home.path(), &words, Some("ses_a"), Duration::from_millis(300), || {}).await
        };
        assert_eq!(
            ask(&["add", "+2h", "Look again."]).await,
            (1, "Kuvo isn't running on this computer, so nothing was changed. Try again once it runs.".into())
        );
        assert_eq!(ask(&["list"]).await, (1, "Kuvo isn't running on this computer. Try again once it runs.".into()));
        assert_eq!(ask(&["help"]).await, (0, USAGE.into()));
        assert_eq!(ask(&["add"]).await, (2, USAGE.into()));
        assert!(std::fs::read_dir(home.path()).unwrap().next().is_none(), "the command keeps nothing itself");
    }
}
