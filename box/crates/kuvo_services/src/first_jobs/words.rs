//! The cards in words, for the agents as they stand now: what each is about, on which project and
//! with whom, and the message it sends. No client words any of it.

use jiff::{Timestamp, Zoned};
use kuvo_agents::accounts::AgentKind;
use kuvo_protocol::settings_pages::in_words;
use serde_json::{Value, json};

use super::{
    Found, Job, OFFERED, Says,
    facts::{File, Left, Line, plain},
};

/// Who a job goes to where the agent that last worked there can't take it.
const FIRST_ASKED: [AgentKind; 5] = [AgentKind::Codex, AgentKind::Claude, AgentKind::Cursor, AgentKind::Antigravity, AgentKind::OpenCode];

/// A coding agent a job can go to: one that's signed in, or on its way (being installed or signed in
/// to now).
#[derive(Clone, Debug)]
pub struct Agent {
    pub kind: AgentKind,
    /// The mark its account is drawn with.
    pub service: Option<String>,
    pub signed_in: bool,
}

/// Who a project's job goes to: the agent that last worked there, where it can take it.
fn picked(last: Option<AgentKind>, agents: &[Agent]) -> Option<&Agent> {
    let on_their_way = agents.iter().filter(|agent| !agent.signed_in).count();
    let first = |signed_in: bool| FIRST_ASKED.iter().find_map(|kind| agents.iter().find(|agent| agent.kind == *kind && agent.signed_in == signed_in));
    agents
        .iter()
        .find(|agent| Some(agent.kind) == last && (agent.signed_in || on_their_way == 1))
        .or_else(|| first(true))
        .or_else(|| first(false))
}

/// The whole answer: what was found, then other ways to begin up to three. `computer`: this one,
/// as whoever asks calls it.
pub(super) fn answer(found: &Found, agents: &[Agent], computer: &str, now: &Zoned) -> Value {
    let computer = in_words(computer);
    let mut cards: Vec<Value> = found.jobs.iter().map(|job| card(job, picked(job.agent, agents), now)).collect();
    let line = match cards.len() {
        0 if !found.all => format!("I couldn’t look everywhere on {computer} in time. Where’s your code?"),
        0 => format!("I didn’t find a project on {computer} yet. Where’s your code?"),
        OFFERED if picked(None, agents).is_some() => format!("From your projects on {computer}. These only read, nothing is changed."),
        OFFERED => format!("From your projects on {computer}. Pick one, and I’ll ask which agent should do it."),
        _ => format!("From your projects on {computer}. Nothing is changed until you say so."),
    };
    let count = cards.len();
    let others: &[&str] = match count {
        0 => &["folder", "clone", "new"],
        1 => &["folder", "new"],
        2 => &["folder"],
        _ => &[],
    };
    cards.extend(others.iter().map(|kind| other(kind, &computer)));
    json!({ "line": line, "found": count, "jobs": cards })
}

fn card(job: &Job, agent: Option<&Agent>, now: &Zoned) -> Value {
    let (name, place) = (plain(&job.name, 120), &job.place);
    let who = agent.map(|agent| agent.kind.display_name());
    let with = who.map_or_else(String::new, |who| format!(" with {who}"));
    let look = |how: &str| who.map_or_else(String::new, |who| format!(" Have {who} look{how}."));
    let (kind, title, fact, message) = match &job.says {
        Says::Changes(changes) => (
            "changes",
            "Check my changes".to_owned(),
            format!("{} changed, not committed", counted(changes.count as u64, "file")),
            format!("Go over my uncommitted changes in {place}{with} and tell me what’s missing. Don’t change anything yet."),
        ),
        Says::Merge(merge) => (
            "merge",
            format!("Is {} ready to merge?", called(&merge.branch)),
            format!("{} ahead of {}", counted(merge.ahead, "commit"), merge.into),
            format!("Is {} in {place} ready to merge?{} Don’t change anything yet.", merge.branch, look(" it over")),
        ),
        Says::Left(left) => (
            "left",
            "Where did I leave off?".to_owned(),
            since(left, now),
            format!("Where did I leave off in {place}?{} Don’t change anything yet.", look("")),
        ),
    };
    let folder = job.folder.to_string_lossy();
    let mut card = json!({
        "id": format!("{kind}:{folder}"),
        "kind": kind,
        "title": title,
        "on": who.map_or_else(|| name.clone(), |who| format!("{who} in {name}")),
        "project": folder,
        "fact": fact,
        "message": message,
    });
    if let Some(agent) = agent {
        card["agent"] = agent.kind.provider().into();
        if let Some(service) = &agent.service {
            card["service"] = service.as_str().into();
        }
    }
    match &job.says {
        Says::Changes(changes) => {
            let file = |file: &File| {
                let mut row = json!({ "name": file.name });
                for (what, lines) in [("added", file.added), ("removed", file.removed)] {
                    if let Some(lines) = lines {
                        row[what] = lines.into();
                    }
                }
                row
            };
            card["files"] = changes.files.iter().map(file).collect();
        }
        Says::Merge(merge) => card["commits"] = rows(&merge.commits),
        Says::Left(left) => card["commits"] = rows(&left.lines),
    }
    card
}

fn rows(lines: &[Line]) -> Value {
    lines.iter().map(|line| json!({ "words": line.words, "at": line.at })).collect()
}

/// One of the other ways to begin, where fewer than three were found. What's sent for it isn't known
/// yet: the folder is still to be picked, or only the person can say the rest.
fn other(kind: &str, computer: &str) -> Value {
    let (title, on, fact) = match kind {
        "folder" => ("Choose a folder", format!("A project that’s on {computer}"), "Or drop one on this window"),
        "clone" => ("Clone a repository", "One that’s online".to_owned(), "From GitHub, GitLab or anywhere"),
        _ => ("Start something new", "In an empty folder".to_owned(), "Tell me what it should do"),
    };
    let mut card = json!({ "id": kind, "kind": kind, "title": title, "on": on, "fact": fact });
    match kind {
        "folder" => card["message"] = "Take a look at {folder} and tell me what’s there and where we could start. Don’t change anything yet.".into(),
        "clone" => card["begins"] = "Clone this repository and tell me what’s in it: ".into(),
        _ => {
            card["begins"] = "Start something new in an empty folder: ".into();
            card["ideas"] = json!(["A page that shows my runs", "A script that sorts my photos", "A small game for the kids"]);
        }
    }
    card
}

/// A branch as a card's title has room for it: what's after its last slash.
fn called(branch: &str) -> String {
    let last = branch.rsplit('/').find(|part| !part.is_empty()).unwrap_or(branch);
    plain(last, 28)
}

fn counted(count: u64, what: &str) -> String {
    if count == 1 { format!("1 {what}") } else { format!("{count} {what}s") }
}

/// When something was last done in a project, by this computer's days.
fn since(left: &Left, now: &Zoned) -> String {
    let today = now.date();
    let day = |at: u64| {
        let at = i64::try_from(at).ok().and_then(|at| Timestamp::from_millisecond(at).ok());
        at.map_or(today, |at| at.to_zoned(now.time_zone().clone()).date()).min(today)
    };
    let (committed, worked) = (left.committed.map(day), left.worked.map(day));
    let what = if committed >= worked { "Last commit" } else { "Last worked on" };
    let last = committed.max(worked).unwrap_or(today);
    if last == today {
        format!("{what} today")
    } else if last.tomorrow().is_ok_and(|next| next == today) {
        format!("{what} yesterday")
    } else if last.year() == today.year() {
        format!("Nothing since {}", last.strftime("%B %-d"))
    } else {
        format!("Nothing since {}", last.strftime("%B %-d, %Y"))
    }
}
