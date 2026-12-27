//! Whether news of a bot's sessions is what the person waits for: they asked, the bot started or
//! wrote to sessions, or did as those reported, and this is the last of them to report. What the
//! bot says to it is then their answer (`answersYou`), whether or not it says so
//! (`kuvo_store::bot_turns`).

use std::{collections::{HashMap, HashSet}, pin::Pin};

use serde_json::{Value, json};

use kuvo_store::{bot_turns, own_tools::bare_tool};

use super::address_in;
use crate::{notices::news::is_bot, work::Work};

/// How far back what the person asked is looked for.
const LOOK: u32 = 2_000;

/// Reads news of sessions on another computer as news from here is made.
pub struct NewsElsewhere(pub Work);

impl kuvo_engine::SessionNews for NewsElsewhere {
    fn ask_turn<'a>(&'a self, peer: String, letter: String, turn: kuvo_engine::AskTurn) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>> {
        Box::pin(self.0.ask_turn(peer, letter, turn))
    }

    fn read<'a>(&'a self, starter: &'a str, text: &'a str) -> Pin<Box<dyn Future<Output = Value> + Send + 'a>> {
        Box::pin(async move {
            let lines: Vec<String> = text.lines().filter(|line| line.starts_with("[Session ")).map(str::to_owned).collect();
            let mut sessions: Vec<&str> = lines.iter().filter_map(|line| address_in(line)).collect();
            sessions.dedup();
            json!({ "sessions": sessions, "answersYou": self.0.answers(starter, &lines).await })
        })
    }
}

impl Work {
    pub(crate) async fn answers(&self, starter: &str, lines: &[String]) -> bool {
        let Some(engine) = self.list.engine().bot_engine() else { return false };
        let told: Vec<News> = lines.iter().filter_map(|line| News::of(line)).collect();
        if told.is_empty() || !engine.session_here(starter).await.ok().flatten().is_some_and(|starter| is_bot(&starter)) {
            return false;
        }
        let Some(rows) = engine.agent_recent(starter, LOOK).await else { return false };
        let mut pending = engine.running_ids().await;
        pending.extend(self.kept().all_waited().await.into_iter().map(|(session, _)| session));
        // (A bot may write to one by its title.)
        let mut open = HashSet::new();
        for id in pending {
            if let Some(title) = engine.session_here(&id).await.ok().flatten().and_then(|session| session["title"].as_str().map(str::to_owned)) {
                open.insert(title);
            }
            open.insert(id);
        }
        last_to_report(&rows, &told, &open)
    }
}

/// A session's report.
struct News<'a> {
    session: &'a str,
    title: &'a str,
}

impl<'a> News<'a> {
    fn of(line: &'a str) -> Option<Self> {
        let rest = ["[Session finished] \"", "[Session failed] \""].iter().find_map(|opening| line.strip_prefix(opening))?;
        Some(Self { session: address_in(line)?, title: rest.split_once('"')?.0 })
    }
}

/// What the person asked for in one turn: the sessions (by id or title) at work on it, and those of
/// them that reported since.
#[derive(Default)]
struct Asked<'a> {
    given: HashSet<&'a str>,
    reported: HashSet<&'a str>,
}

/// Whether `told` holds the last report on something the person asked for in the bot's `rows`
/// (newest first). `pending`: the sessions with a report still to come, by id and title.
fn last_to_report(rows: &[Value], told: &[News], pending: &HashSet<String>) -> bool {
    // (A bot may write to one by its title, and it reports with both.)
    let lines = rows.iter().filter(|row| row["type"] == "user").flat_map(|row| row["text"].as_str().unwrap_or_default().lines());
    let known = lines.filter_map(News::of).map(|news| (news.title, news.session));
    let ids: HashMap<&str, &str> = known.chain(told.iter().map(|news| (news.title, news.session))).collect();
    let mut all: Vec<Asked> = Vec::new();
    // (Oldest first. What comes to a turn under way is in it.)
    for turn in rows.rsplit(|row| row["type"] == "idle") {
        let gave: HashSet<&str> = given_in(turn).into_iter().map(|to| ids.get(to).copied().unwrap_or(to)).collect();
        let news: Vec<&str> = turn.iter().flat_map(|row| row["metadata"]["kuvo"]["note"]["sessions"].as_array()).flatten().filter_map(Value::as_str).collect();
        for asked in &mut all {
            let of: Vec<&str> = news.iter().copied().filter(|session| asked.given.contains(session)).collect();
            if !of.is_empty() {
                asked.reported.extend(of);
                asked.given.extend(&gave);
            }
            // (One that's sent back to work has its report still to come.)
            asked.reported.retain(|session| !gave.contains(session));
        }
        if turn.iter().any(|row| bot_turns::persons(row) || row["type"] == "user" && bot_turns::owed(&row["metadata"]["kuvo"])) {
            all.push(Asked { given: gave, reported: HashSet::new() });
        }
    }
    let under_way = rows.first().is_some_and(|row| row["type"] != "idle");
    if under_way && rows.iter().take_while(|row| row["type"] != "idle").any(bot_turns::persons) {
        return false;
    }
    all.iter().any(|Asked { given, reported }| {
        let answers = told.iter().any(|news| (given.contains(news.session) || given.contains(news.title)) && !reported.contains(news.session));
        let waits = given.iter().any(|of| pending.contains(*of) && !reported.contains(of) && !told.iter().any(|news| news.session == *of || news.title == *of));
        answers && !waits
    })
}

/// The sessions a turn's rows say the bot started, by id, or wrote to, as it named them.
fn given_in(turn: &[Value]) -> HashSet<&str> {
    let mut given = HashSet::new();
    for row in turn.iter().filter(|row| row["type"] == "assistant") {
        let kuvo = &row["metadata"]["kuvo"];
        given.extend(kuvo["startedSessions"].as_object().into_iter().flatten().filter_map(|(_, started)| started["session"].as_str()));
        for part in row["content"].as_array().into_iter().flatten() {
            let input = &part["state"]["input"];
            let sent = part["id"].as_str().map(|id| kuvo["sendResults"][id]["outcome"].as_str());
            if bare_tool(part["name"].as_str().unwrap_or_default(), input) == "send_message" && !matches!(sent, Some(Some("refused" | "failed"))) {
                given.extend(input["to"].as_str());
            }
        }
    }
    given
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_last_of_what_was_started_for_the_person_answers_them() {
        let asked = json!({ "type": "user", "text": "Fix both", "metadata": { "kuvo": { "person": true } } });
        let gave = json!({ "type": "assistant", "content": [
            { "type": "tool", "id": "a", "name": "kuvo_start_session", "state": { "status": "completed", "input": {} } },
            { "type": "tool", "id": "b", "name": "kuvo_send_message", "state": { "status": "completed", "input": { "to": "Site" } } },
        ], "metadata": { "kuvo": { "startedSessions": { "a": { "session": "ses_1" } }, "sendResults": { "b": { "outcome": "sent" } } } } });
        let idle = || json!({ "type": "idle", "outcome": "succeeded" });
        let news = |session: &str| json!({ "type": "user", "text": "[Session finished]", "metadata": { "kuvo": { "person": false, "note": { "sessions": [session] } } } });
        let line = |title: &str, session: &str| format!("[Session finished] \"{title}\" in app (address {session}), after 3 min:\nDone.");
        let told = |rows: &[Value], lines: &[String], pending: &[&str]| {
            let lines: Vec<News> = lines.iter().filter_map(|line| News::of(line)).collect();
            last_to_report(rows, &lines, &pending.iter().map(|id| (*id).to_owned()).collect())
        };
        let turn = [idle(), gave.clone(), asked.clone()];
        assert!(!told(&turn, &[line("Site", "ses_2")], &["ses_1"]), "the other one still works");
        assert!(told(&turn, &[line("Relay", "ses_1")], &[]));
        assert!(told(&turn, &[line("Site", "ses_2"), line("Relay", "ses_1")], &["ses_1"]), "both at once");
        assert!(!told(&turn, &[line("Other", "ses_9")], &[]), "one of the bot's own");
        let later = [vec![idle(), news("ses_1")], turn.to_vec()].concat();
        assert!(!told(&later, &[line("Relay", "ses_1")], &[]), "it answered already");
        assert!(told(&later, &[line("Site", "ses_2")], &[]));
        assert!(!told(&[gave.clone(), asked.clone()], &[line("Relay", "ses_1")], &[]), "their turn still runs");
        assert!(!told(&turn, &[line("Relay", "ses_1")], &["Site", "ses_2"]), "one it wrote to by title still works");

        let said = json!({ "type": "assistant", "content": [{ "type": "text", "text": "At 5." }] });
        let another = [vec![idle(), said.clone(), asked.clone()], turn.to_vec()].concat();
        assert!(told(&another, &[line("Relay", "ses_1")], &[]), "they asked something else since");
        let mut review = gave.clone();
        review["content"].as_array_mut().unwrap().truncate(1);
        review["metadata"] = json!({ "kuvo": { "startedSessions": { "a": { "session": "ses_3" } } } });
        let on = [vec![idle(), review.clone(), news("ses_1")], turn.to_vec()].concat();
        assert!(told(&on, &[line("Review", "ses_3")], &[]), "what it had done next for the same");
        let mut again = gave.clone();
        again["content"].as_array_mut().unwrap().remove(0);
        again["content"][0]["state"]["input"]["to"] = json!("Relay");
        let mut first = news("ses_1");
        first["text"] = json!(line("Relay", "ses_1"));
        let back = [vec![idle(), again, first], turn.to_vec()].concat();
        assert!(!told(&back, &[line("Site", "ses_2")], &["ses_1", "Relay"]), "the one sent back still works");
        let last = [vec![idle(), news("ses_2")], back].concat();
        assert!(told(&last, &[line("Relay", "ses_1")], &[]), "it was sent back to work, and that was the last");
        let own = [vec![idle(), review, news("ses_9")], turn.to_vec()].concat();
        assert!(!told(&own, &[line("Review", "ses_3")], &[]), "what it did next for something of its own");
    }
}
