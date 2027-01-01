//! A bug report an agent wrote for the person (`report_problem`). It goes where Send Feedback
//! goes, and only from its card: the tool proposes it in every approval mode, whatever the agent
//! says the person asked, and only `Reports::apply` sends. What the card shows is all that's sent.

use std::sync::Arc;

use http::StatusCode;
use kuvo_engine::logs;
use kuvo_store::bot_turns::ON_A_CARD;
use kuvo_protocol::feedback::{Draft as Feedback, Environment, Outcome, State, mailbox};
use kuvo_server::Refusal;
use kuvo_services::proposals::{Answer, Asker, Change, Done, Draft, Later, ProposalKind, Style, View, refused_text};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{Caller, Said, refused, said, session_id};
use crate::work::Work;

const KIND: &str = "report";
/// How long the agent's own words may be: with log lines, the service takes 5,000 characters.
const WORDS: std::ops::RangeInclusive<usize> = 10..=3000;
const LOG: usize = 1900;
const ABOUT_IT: usize = 8;
const LATEST: usize = 12;
const LOG_HEAD: &str = "From Kuvo’s log:";

/// The way Send Feedback sends, and what it says of this computer.
pub trait ReportPort: Send + Sync {
    fn environment(&self) -> Environment;
    /// `key`: the same report sent again is taken once.
    fn send(&self, report: Feedback, key: String) -> Later<'_, std::io::Result<Outcome>>;
}

fn text<'a>(args: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    args.get(field).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty())
}

/// The log lines that say something: those that name the session it's about, then the latest.
fn log_lines(run: &std::path::Path, session: Option<&str>) -> String {
    let mut lines = session.map(|session| logs::about(run, session, ABOUT_IT)).unwrap_or_default();
    for line in logs::latest(run, LATEST) {
        if !lines.contains(&line) { lines.push(line); }
    }
    // (Those about it come first, and are the last to go.)
    let mut kept = String::new();
    for line in lines {
        if kept.chars().count() + line.chars().count() + 1 > LOG { break; }
        if !kept.is_empty() { kept.push('\n'); }
        kept.push_str(&line);
    }
    kept
}

/// What a yes sends: what the card shows, with the person's changes.
fn report(payload: &Value, edited: &std::collections::BTreeMap<String, String>, environment: Environment) -> Feedback {
    let shown = |key: &str| edited.get(key).map(String::as_str).or_else(|| payload[key].as_str()).unwrap_or_default().trim().to_owned();
    let (mut message, log, reply) = (shown("what"), shown("log"), shown("reply"));
    if !log.is_empty() { message.push_str(&format!("\n\n{LOG_HEAD}\n{log}")); }
    Feedback { message, reply_email: (!reply.is_empty()).then_some(reply), environment: Some(environment) }
}

impl Work {
    pub(super) async fn report_problem_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let (Some((proposals, _)), Some(caller)) = (&self.proposing, caller) else {
            return refused("Only a conversation on this computer can ask to send a report.");
        };
        // (Never in a subagent's own conversation: the person doesn't read there.)
        if caller.data["parentID"].is_string() || caller.data["metadata"]["kuvo"]["engineFor"].is_string() {
            return refused("A report is for the person to send, and a subagent can't ask them. Say in your result what went wrong, so the conversation you work for asks.");
        }
        let what = text(args, "what").unwrap_or_default();
        if !WORDS.contains(&what.chars().count()) {
            return refused(format!("Say what happened (what), in {} to {} characters: what the user did, what they expected and what came instead.", WORDS.start(), WORDS.end()));
        }
        let session = text(args, "session");
        if session.is_some_and(|session| session != "this" && !session_id(session)) {
            return refused("session is the address of the conversation it's about, like ses_…, or \"this\".");
        }
        let reply = text(args, "reply_to");
        if reply.is_some_and(|reply| !mailbox(reply)) {
            return refused("reply_to is one email address the user gave for an answer. Leave it out otherwise.");
        }
        let about = session.map(|session| if session == "this" { caller.session.clone() } else { session.to_owned() });
        let log = if args.get("logs") == Some(&Value::Bool(false)) { String::new() } else {
            let run = self.home.join("run");
            tokio::task::spawn_blocking(move || log_lines(&run, about.as_deref())).await.unwrap_or_default()
        };
        let mut key = [0; 16];
        if getrandom::fill(&mut key).is_err() { return refused("The report couldn't be kept. Try again."); }
        let with = if log.is_empty() { "" } else { ", with the last lines of Kuvo's log" };
        let draft = Draft {
            kind: KIND,
            key: KIND.into(),
            title: "Send a report to the Kuvo team".into(),
            declined: "The report to the Kuvo team wasn’t sent.".into(),
            declined_words: "Not sent".into(),
            quiet: false,
            reason: text(args, "why").map(str::to_owned),
            payload: json!({ "what": logs::clean(what), "log": log, "reply": reply, "key": format!("{:032x}", u128::from_le_bytes(key)) }),
        };
        let asker = Asker {
            session: caller.session.clone(),
            child: caller.child.clone(),
            bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
            name: caller.bot.is_some().then(|| caller.name.clone()),
        };
        match proposals.propose(asker, draft).await {
            Ok(made) => said(format!(
                "Sending it is for the user to decide: showed them the report{with}, {ON_A_CARD}{}. Nothing has been sent. They can change it or take the log lines out there. You get their answer as a message, so go on or end your turn; don't wait. If they leave it for three days it ends, and no message comes.",
                if made.replaced { ", in place of the one you showed before" } else { "" }
            )),
            Err(why) => refused(why),
        }
    }

    /// Reports are the person's to send from here on, by `port`.
    pub fn propose_reports(&self, port: Arc<dyn ReportPort>) {
        if let Some((proposals, _)) = &self.proposing { proposals.register(KIND, Arc::new(Reports(port))); }
    }
}

/// The cards for reports, and what sends them.
struct Reports(Arc<dyn ReportPort>);

impl ProposalKind for Reports {
    fn view<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<View, String>> {
        Box::pin(async move {
            let Environment { version, os } = self.0.environment();
            let field = |key: &str, title: &str, style| Change {
                key: key.into(), title: title.into(), style, now: payload[key].as_str().map(str::to_owned), editable: true, ..Change::default()
            };
            let log = payload["log"].as_str().is_some_and(|log| !log.is_empty());
            let mut changes = vec![field("what", "What happened", Style::Text)];
            if log { changes.push(field("log", LOG_HEAD.trim_end_matches(':'), Style::Text)); }
            if payload["reply"].is_string() { changes.push(field("reply", "Your email, for an answer", Style::Line)); }
            changes.push(Change { key: "with".into(), title: "Sent along".into(), now: Some(format!("Kuvo {version} on {os}, and a random ID for this computer")), ..Change::default() });
            Ok(View {
                line: Some("Goes privately to the Kuvo team".into()),
                asks: Some(("Send this report?".into(), "It goes privately to the Kuvo team.".into())),
                notice: Some("Send a report to the Kuvo team?".into()),
                verb: Some("Send Report".into()),
                note: Some(if log { "Only what you see here is sent. Edit it here, or clear the log lines to leave them out." } else { "Only what you see here is sent. Edit it here." }.into()),
                in_place: true,
                base: json!([payload, version, os]).to_string(),
                changes,
                ..View::default()
            })
        })
    }

    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            let report = report(payload, &answer.edited, self.0.environment());
            if !report.valid_message() { return Err(refused_text("what", "Write 10 to 5,000 characters, the log lines counted.")); }
            if report.reply_email.as_deref().is_some_and(|reply| !mailbox(reply)) { return Err(refused_text("reply", "Check the email address, or clear it.")); }
            // (Tried again after a lost answer it's the same report; changed, it's another.)
            let hash = Sha256::digest(json!([payload["key"], report]).to_string());
            let key: String = hash.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
            let with_log = report.message.contains(LOG_HEAD);
            let outcome = self.0.send(report, key).await
                .map_err(|_| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "The report couldn’t be sent from this computer. Try again."))?;
            let why = match outcome.state {
                State::Sent => {
                    return Ok(Done {
                        line: "You sent a report to the Kuvo team.".into(),
                        words: "Sent to the Kuvo team. Thanks for helping improve Kuvo.".into(),
                        told: format!("The user said yes: the report went to the Kuvo team{}.", if with_log { ", with the log lines" } else { ", without log lines" }),
                        ..Done::default()
                    });
                }
                State::Offline => "You’re offline. Reconnect and try again.".into(),
                State::Uncertain => "It isn’t certain that it arrived. Try again: the same report is only taken once.".into(),
                State::Limited => match outcome.retry_after_seconds {
                    Some(seconds) if seconds > 60 => format!("Too many were sent just now. Try again in {} minutes.", seconds.div_ceil(60)),
                    _ => "Too many were sent just now. Try again in a minute.".into(),
                },
                State::Invalid => "The Kuvo team’s service didn’t take it as it is. Shorten it, or check the email.".into(),
                _ => "Couldn’t reach the Kuvo team. Try again in a moment.".into(),
            };
            Err(Refusal::new(StatusCode::CONFLICT, String::from(why)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_what_the_card_shows_with_the_persons_changes() {
        let environment = || Environment { version: "0.8.0".into(), os: "macOS".into() };
        let payload = json!({ "what": "The list stays empty.", "log": "Kuvo could not read it", "reply": "ada@example.com", "key": "k" });
        let sent = report(&payload, &Default::default(), environment());
        assert_eq!(sent.message, "The list stays empty.\n\nFrom Kuvo’s log:\nKuvo could not read it");
        assert_eq!(sent.reply_email.as_deref(), Some("ada@example.com"));
        let edited = [("log", " \n"), ("reply", ""), ("what", "The sessions list stays empty.")].map(|(key, text)| (key.to_owned(), text.to_owned())).into();
        let sent = report(&payload, &edited, environment());
        assert_eq!((sent.message.as_str(), sent.reply_email), ("The sessions list stays empty.", None));
    }

    #[test]
    fn the_longest_words_and_log_still_fit_what_the_service_takes() {
        let run = tempfile::tempdir().unwrap();
        let lines: String = (0..60).map(|at| format!("Kuvo could not finish step {at} {}\n", "of the plan ".repeat(30))).collect();
        std::fs::write(run.path().join("serve.log"), format!("ses_mine: password=hunter2222 for ada@example.com\n{lines}")).unwrap();
        let log = log_lines(run.path(), Some("ses_mine"));
        assert!(log.starts_with("ses_…: password=") && !log.contains("hunter2222") && !log.contains("ada@example.com"), "{log}");
        assert!(log.lines().count() > 3, "{log}");
        let what: String = "w".repeat(*WORDS.end());
        let sent = report(&json!({ "what": what, "log": log }), &Default::default(), Environment { version: "0".into(), os: "macOS".into() });
        assert!(sent.valid(), "{}", sent.message.chars().count());
    }
}
