//! Active and last-seen sessions for a conversation or bot, kept by origin.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::{Arc, Weak},
};

use kuvo_wire::keys::encode;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    directory::{Announcement, ComputerKey},
    kept,
    lists::{Computer, Kind, Local},
    reach::Millis,
    setup_lists::View,
};

const FEATURE: &str = "line.pending-computers";
const ROWS_PER_PART: usize = 20;
const MAX_PARTS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Working,
    Asking,
    /// Only the existing activity row travels. Older peers skip unknown
    /// states in read_fact, just as they omitted this row at turn end.
    Command,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Fact {
    session: String,
    line: Vec<String>,
    title: String,
    state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    bot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subagent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asking: Option<Asking>,
    #[serde(default, rename = "askForBot", skip_serializing_if = "std::ops::Not::not")]
    ask_for_bot: bool,
    /// The provider or coding agent its model is from (`claude-code`, `openai`…), for its mark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    /// Since when it's been at work (Unix ms); none from an older computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<Millis>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Asking {
    #[serde(rename = "messageID")]
    pub message_id: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Saved {
    pub at: Millis,
    pub heard: Millis,
    rows: Vec<Fact>,
    // Keep the ordinary rows readable on a return to 0.8.0.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    commands: Vec<Fact>,
}

#[derive(Deserialize)]
struct Part {
    at: Millis,
    part: usize,
    total: usize,
    rows: Vec<Value>,
}

pub(crate) struct Receiving {
    at: Millis,
    parts: Vec<Option<Vec<Fact>>>,
}

pub(crate) fn load(run: &Path, key: &ComputerKey) -> Option<Saved> {
    kept::read(&run.join("activity").join(format!("{}.json", encode(key))))
}

pub(crate) fn take(
    run: &Path,
    key: ComputerKey,
    now: Millis,
    value: Value,
    copies: &mut BTreeMap<ComputerKey, Arc<Saved>>,
    receiving: &mut BTreeMap<ComputerKey, Receiving>,
) -> io::Result<()> {
    let Ok(part) = serde_json::from_value::<Part>(value) else {
        return Ok(());
    };
    if part.total > MAX_PARTS
        || part.part >= part.total
        || part.rows.len() > ROWS_PER_PART
        || part.at <= copies.get(&key).map_or(0, |copy| copy.at)
    {
        return Ok(());
    }
    let assembly = receiving.entry(key).or_insert_with(|| Receiving {
        at: part.at,
        parts: vec![None; part.total],
    });
    if part.at < assembly.at {
        return Ok(());
    }
    if part.at > assembly.at {
        *assembly = Receiving {
            at: part.at,
            parts: vec![None; part.total],
        };
    }
    if part.total != assembly.parts.len() {
        return Ok(());
    }
    assembly.parts[part.part] = Some(part.rows.into_iter().filter_map(read_fact).collect());
    if assembly.parts.iter().any(Option::is_none) {
        return Ok(());
    }
    let (commands, rows) = receiving
        .remove(&key)
        .expect("completed activity")
        .parts
        .into_iter()
        .flatten()
        .flatten()
        .partition(|fact| fact.state == State::Command);
    let copy = Saved {
        commands,
        at: part.at,
        heard: now,
        rows,
    };
    save(run, &key, &copy)?;
    copies.insert(key, Arc::new(copy));
    Ok(())
}

pub(crate) fn save(run: &Path, key: &ComputerKey, copy: &Saved) -> io::Result<()> {
    kept::write(&run.join("activity").join(format!("{}.json", encode(key))), copy)
}

fn read_fact(row: Value) -> Option<Fact> {
    let id = |value: &Value, prefix: &str| {
        let text = value.as_str()?;
        let suffix = text.strip_prefix(prefix)?;
        ((1..=60).contains(&suffix.len()) && suffix.bytes().all(|c| c.is_ascii_alphanumeric()))
            .then(|| text.to_owned())
    };
    let session = id(row.get("session")?, "ses_")?;
    let state = serde_json::from_value(row.get("state")?.clone()).ok()?;
    let title: String = row
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect();
    Some(Fact {
        session,
        state,
        title: if title.is_empty() {
            "New Session".into()
        } else {
            title
        },
        bot: row.get("bot").and_then(|bot| id(bot, "bot_")),
        line: row
            .get("line")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|part| id(part, "ses_"))
            .take(24)
            .collect(),
        ask_for_bot: row.get("askForBot") == Some(&Value::Bool(true)),
        asking: (state == State::Asking).then(|| id(&row["asking"]["messageID"], "msg_")).flatten().map(|message_id| Asking { message_id }),
        subagent: (row.get("subagent").and_then(Value::as_bool) == Some(true)).then_some(true),
        provider: row.get("provider").and_then(Value::as_str).filter(|provider| {
            (1..=64).contains(&provider.len()) && provider.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        }).map(str::to_owned),
        since: row.get("since").and_then(Value::as_i64).filter(|since| *since > 0),
    })
}

pub(crate) fn local(local: &Local) -> Vec<Fact> {
    let Some(list) = &local.list else {
        return vec![];
    };
    list.sessions
        .iter()
        .filter_map(|(session, row)| {
            let facts = &row.facts;
            // (At work by the box's one rule, never only for a command left running, #5751; a
            // list kept before `atWork` goes by `running`.)
            let working = crate::lists::at_work(facts)
                && facts.child_only.is_none()
                && facts.child_ask.is_none();
            // Keep idle helpers with a pending bot ask in the peer activity
            // copy so automatic archival still sees work under the starter.
            let asking = facts.own_ask.is_some()
                || (facts.asked.is_some() && facts.child_ask.is_none())
                || (row.ask_for_bot && !working);
            let command = !working && matches!(facts.kind, Kind::Chat | Kind::Project)
                && facts.line.as_ref().is_some_and(|line| !line.is_empty())
                && list.command_waits.contains(session);
            if facts.away == Some(true)
                || facts.archived == Some(true)
                || facts.kind == Kind::Hidden
                || facts.review_part.is_some()
                || !(asking || working || command)
                // A question its starter will hear of must enter Activity with the
                // exact news id. Other asks still appear immediately.
                || (asking && row.waiting_for_ask_news)
            {
                return None;
            }
            let mut parents: Vec<_> = facts
                .parent
                .iter()
                .chain(facts.line.iter().flatten())
                .collect();
            let mut line = Vec::new();
            let mut seen = BTreeSet::new();
            let mut bot = facts.bot.clone();
            let mut index = 0;
            while let Some(&parent) = parents.get(index).filter(|_| line.len() < 24) {
                index += 1;
                if parent == session || !seen.insert(parent) {
                    continue;
                }
                line.push(parent.clone());
                if let Some(above) = list.sessions.get(parent) {
                    bot = bot.or_else(|| above.facts.bot.clone());
                    parents.extend(
                        above
                            .facts
                            .parent
                            .iter()
                            .chain(above.facts.line.iter().flatten()),
                    );
                }
            }
            let subagent = (facts.kind == Kind::Subagent).then_some(true);
            Some(Fact {
                provider: row.provider.clone(),
                since: row.work_since.as_ref().and_then(serde_json::Number::as_i64),
                session: session.clone(),
                line,
                bot,
                subagent,
                ask_for_bot: row.ask_for_bot,
                asking: row.asking_message.as_ref().filter(|_| asking).map(|message_id| Asking { message_id: message_id.clone() }),
                title: facts.title.clone().unwrap_or_else(|| {
                    if subagent.is_some() {
                        "Subagent"
                    } else {
                        "New Session"
                    }
                    .into()
                }),
                state: if asking {
                    State::Asking
                } else if command {
                    State::Command
                } else {
                    State::Working
                },
            })
        })
        .collect()
}

pub(crate) fn split(rows: &[Fact], at: Millis) -> impl Iterator<Item = Value> {
    let total = rows.len().div_ceil(ROWS_PER_PART).max(1);
    (0..total.min(if total <= MAX_PARTS { total } else { 0 })).map(move |part| {
        let start = part * ROWS_PER_PART;
        serde_json::json!({"at":at,"part":part,"total":total,"rows":&rows[start..rows.len().min(start + ROWS_PER_PART)]})
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub working: usize,
    pub asking: usize,
    pub sessions: Vec<ActivitySession>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub last_seen_sessions: Vec<ActivitySession>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_computers: Vec<Computer>,
    /// The computers `last_seen_sessions` are on, and when each was last heard from.
    #[serde(skip)]
    pub away: Vec<(Computer, Millis)>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivitySession {
    pub session: String,
    pub title: String,
    #[serde(serialize_with = "client_state")]
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<Millis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asking: Option<Asking>,
    /// The provider or coding agent its model is from, as its computer says (none from an older
    /// one): its row's mark, drawn as the row first shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Since when it's been at work (Unix ms), as its computer says (none from an older one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<Millis>,
}

// Clients already draw active rows with the box's quiet words. Reserve
// Asking (and its attention colour) for an actual question to the person.
fn client_state<S: serde::Serializer>(state: &State, serializer: S) -> Result<S::Ok, S::Error> {
    match state {
        State::Command => State::Working.serialize(serializer),
        other => other.serialize(serializer),
    }
}

/// What a view's `activity` was read from (`View::activity_read`): the copies themselves, held
/// weakly, so a later view can say whether it still reads the same without the old one kept.
pub struct ActivityRead {
    local: Weak<Local>,
    roster: Weak<crate::directory::Roster>,
    reach: Weak<crate::reach::Reach>,
    announced: Weak<crate::directory::Announcements>,
    activities: Vec<(ComputerKey, Weak<Saved>)>,
}

impl ActivityRead {
    /// Whether `view` reads the very same copies: a view that changed only in what else it holds
    /// says the same of every conversation and bot (until a computer goes quiet:
    /// `View::next_activity_change`).
    pub fn same(&self, view: &View) -> bool {
        Weak::ptr_eq(&self.local, &Arc::downgrade(&view.local))
            && Weak::ptr_eq(&self.roster, &Arc::downgrade(&view.roster))
            && Weak::ptr_eq(&self.reach, &Arc::downgrade(&view.reach))
            && Weak::ptr_eq(&self.announced, &Arc::downgrade(&view.announced))
            && self.activities.len() == view.activities.len()
            && self
                .activities
                .iter()
                .zip(&view.activities)
                .all(|((was, before), (key, copy))| {
                    was == key && Weak::ptr_eq(before, &Arc::downgrade(copy))
                })
    }
}

type ActivityRows<'a> = BTreeMap<&'a str, (&'a Fact, Option<ComputerKey>, Option<Millis>)>;

impl View {
    fn current_activity<'a>(&'a self, local: &'a [Fact], now: Millis) -> ActivityRows<'a> {
        let mut rows: ActivityRows = local
            .iter()
            .map(|fact| (fact.session.as_str(), (fact, None, None)))
            .collect();
        let mut peers: Vec<_> = self
            .roster
            .members
            .iter()
            .filter_map(|peer| {
                let copy = self.activities.get(&peer.key)?;
                let key = encode(&peer.key);
                let quiet = self.reach.peer_is_away(&key, Some(copy.heard), now);
                let release = self.announced.get(&key).and_then(Announcement::release);
                let standing = self
                    .reach
                    .standing_of(&key, quiet, Some(copy.heard), release, now);
                Some((peer.key, standing.away(), copy))
            })
            .collect();
        peers.sort_by_key(|(_, away, copy)| (*away, std::cmp::Reverse(copy.heard)));
        for (key, away, copy) in peers {
            let computer = encode(&key);
            for fact in copy.rows.iter().chain(&copy.commands) {
                let owns = self.moved(&fact.session, now).map_or_else(
                    || !rows.contains_key(fact.session.as_str()),
                    |owner| owner == computer,
                );
                if owns {
                    rows.insert(&fact.session, (fact, Some(key), away.then_some(copy.heard)));
                }
            }
        }
        rows
    }

    /// Known helper work on another computer (including last-seen active work).
    /// Automatic archival only needs active peer lineages, not another scan of the local list.
    pub fn peer_may_have_helper_work(&self, root: &str, now: Millis) -> bool {
        // A newly connected computer has not supplied an authoritative first copy yet.
        if !self.pending(FEATURE, |key| self.activities.contains_key(key)).is_empty() {
            return true;
        }
        self.current_activity(&[], now).into_values().any(|(fact, computer, _)|
            computer.is_some() && fact.session != root && fact.line.iter().any(|id| id == root))
    }

    /// Asking peer sessions that still own their live activity. Waiting counts use these
    /// to count a local bot's work on another computer, not that computer's bots.
    pub fn peer_waiting(&self, now: Millis) -> Vec<kuvo_engine::PeerWaiting> {
        let local = local(&self.local);
        self.current_activity(&local, now)
            .into_values()
            .filter(|(fact, computer, away)| {
                computer.is_some() && away.is_none() && fact.state == State::Asking && !fact.ask_for_bot
            })
            .map(|(fact, _, _)| kuvo_engine::PeerWaiting {
                session: fact.session.clone(),
                line: fact.line.clone(),
                bot: fact.bot.clone(),
            })
            .collect()
    }

    /// What `activity` reads in this view, marked without keeping it.
    pub fn activity_read(&self) -> ActivityRead {
        ActivityRead {
            local: Arc::downgrade(&self.local),
            roster: Arc::downgrade(&self.roster),
            reach: Arc::downgrade(&self.reach),
            announced: Arc::downgrade(&self.announced),
            activities: self
                .activities
                .iter()
                .map(|(key, copy)| (*key, Arc::downgrade(copy)))
                .collect(),
        }
    }

    /// Where a kept live activity copy can become last-seen without new mail.
    pub fn next_activity_change(&self, now: Millis) -> Option<Millis> {
        self.roster.members.iter().filter_map(|peer| {
            let copy = self.activities.get(&peer.key)?;
            if copy.rows.is_empty() && copy.commands.is_empty() { return None; }
            let key = encode(&peer.key);
            let release = self.announced.get(&key).and_then(Announcement::release);
            self.reach.activity_away_at(&key, copy.heard, release, now)
        }).min()
    }

    pub fn next_peer_waiting_change(&self, now: Millis) -> Option<Millis> {
        let asking = self.activities.values().flat_map(|copy| &copy.rows)
            .filter(|fact| fact.state == State::Asking).map(|fact| fact.session.as_str()).collect::<BTreeSet<_>>();
        self.roster.members.iter().filter_map(|peer| {
            let copy = self.activities.get(&peer.key)?;
            if !copy.rows.iter().any(|fact| asking.contains(fact.session.as_str())) { return None; }
            let key = encode(&peer.key);
            let release = self.announced.get(&key).and_then(Announcement::release);
            self.reach.activity_away_at(&key, copy.heard, release, now)
        }).min()
    }

    pub fn activity(
        &self,
        root: Option<&str>,
        bot: Option<&str>,
        besides: bool,
        now: Millis,
    ) -> Activity {
        let local = local(&self.local);
        let rows = self.current_activity(&local, now);
        let mut result = Activity {
            working: 0,
            asking: 0,
            sessions: vec![],
            last_seen_sessions: vec![],
            pending_computers: self.pending(FEATURE, |key| self.activities.contains_key(key)),
            away: vec![],
        };
        let mut away: BTreeMap<ComputerKey, Millis> = BTreeMap::new();
        for (fact, computer, last_seen) in rows.into_values() {
            if fact.state == State::Asking && fact.ask_for_bot {
                continue;
            }
            if besides && root == Some(&fact.session) {
                continue;
            }
            if !(root
                .is_some_and(|root| fact.session == root || fact.line.iter().any(|id| id == root))
                || bot.is_some_and(|bot| fact.bot.as_deref() == Some(bot)))
            {
                continue;
            }
            let row = ActivitySession {
                session: fact.session.clone(),
                title: fact.title.clone(),
                state: fact.state,
                computer: computer.map(|computer| encode(&computer)),
                subagent: fact.subagent,
                last_seen,
                asking: fact.asking.clone(),
                // Old peers sent raw provider IDs; newer peers may know a mark we don't.
                provider: kuvo_engine::session_provider::resolve_session_provider(fact.provider.as_deref(), None, None)
                    .or_else(|| fact.provider.clone().filter(|provider| provider != "auto")),
                since: fact.since,
            };
            if let Some(seen) = last_seen {
                away.extend(computer.map(|computer| (computer, seen)));
                result.last_seen_sessions.push(row);
            } else {
                match row.state {
                    State::Working | State::Command => result.working += 1,
                    State::Asking => result.asking += 1,
                }
                result.sessions.push(row);
            }
        }
        result.away = self
            .roster
            .members
            .iter()
            .filter_map(|member| Some((member.computer(), *away.get(&member.key)?)))
            .collect();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_command_wait_uses_the_existing_activity_row_and_no_history() {
        let row = |active| {
            let saved = json!({ "facts": { "kind": "chat", "directory": "/w", "created": 1, "updated": 2,
                "title": "Render", "line": ["ses_root"], "running": true, "atWork": active } });
            Arc::new(serde_json::from_value::<crate::lists::LocalSession>(saved).unwrap())
        };
        let mut list = crate::lists::LocalList::default();
        let idle = row(false);
        for n in 0..4_000 {
            list.sessions.insert(format!("ses_idle{n}"), idle.clone());
        }
        list.sessions.insert("ses_render".into(), row(true));
        let send = |list| {
            let rows = local(&Local { list: Some(list), ..Local::default() });
            let mut parts = split(&rows, 1_800_000_000_000);
            let part = parts.next().unwrap();
            assert!(parts.next().is_none());
            part
        };
        let working = send(list.clone());
        list.sessions.insert("ses_render".into(), idle);
        assert_eq!(send(list.clone())["rows"], json!([]), "no signal from an older agent");
        list.command_waits.insert("ses_render".into());
        let waiting = send(list);
        assert_eq!(waiting["rows"].as_array().unwrap().len(), 1);
        assert_eq!(waiting["rows"][0]["state"], "command");
        assert_eq!(waiting.to_string().len(), working.to_string().len());
        assert_eq!(waiting.to_string().len(), 128);
        assert!(read_fact(waiting["rows"][0].clone()).is_some());
        // An old peer filters the unfamiliar row, and its saved rows stay readable.
        #[derive(Deserialize)]
        #[serde(rename_all = "lowercase")]
        enum OldState { Working, Asking }
        assert!(serde_json::from_value::<OldState>(waiting["rows"][0]["state"].clone()).is_err());
        let saved = Saved { at: 1, heard: 2,
            rows: vec![read_fact(working["rows"][0].clone()).unwrap()],
            commands: vec![read_fact(waiting["rows"][0].clone()).unwrap()] };
        let kept = serde_json::to_value(&saved).unwrap();
        assert!(serde_json::from_value::<OldState>(kept["rows"][0]["state"].clone()).is_ok());
        assert_eq!(serde_json::from_value::<Saved>(kept).unwrap().commands.len(), 1);
    }

    /// A session at work here says what its model is from, from the list as it's kept, so its
    /// Activity row draws its mark as it first shows (#5380: a face, then a second read, then the
    /// mark); one from an older list says none.
    #[test]
    fn a_session_at_work_carries_its_provider_into_activity() {
        let row = |provider: Option<&str>| {
            let mut row = json!({ "facts": { "kind": "chat", "directory": "/w", "created": 1, "updated": 2, "title": "Check the forms", "running": true }, "workSince": 1_700_000_000_000_i64 });
            if let Some(provider) = provider {
                row["provider"] = json!(provider);
            }
            std::sync::Arc::new(serde_json::from_value::<crate::lists::LocalSession>(row).unwrap())
        };
        let mut list = crate::lists::LocalList::default();
        list.sessions.insert("ses_claude".into(), row(Some("claude-code")));
        list.sessions.insert("ses_older".into(), row(None));
        let facts = local(&Local { list: Some(list), ..Local::default() });
        let said: Vec<Value> = facts.iter().map(|fact| serde_json::to_value(fact).unwrap()).collect();
        assert_eq!(said.iter().map(|fact| (fact["session"].clone(), fact.get("provider").cloned())).collect::<Vec<_>>(), [
            (json!("ses_claude"), Some(json!("claude-code"))),
            (json!("ses_older"), None),
        ]);
        // What another computer tells of its own rows is read the same way, an odd word left out.
        let told = |provider: Value| read_fact(json!({ "session": "ses_there", "state": "working", "title": "Run the tests", "provider": provider })).unwrap();
        assert_eq!(told(json!("codex-cli")).provider.as_deref(), Some("codex-cli"));
        assert_eq!(told(json!("not a provider!")).provider, None);
        // Since when it's at work goes along too; an older computer says none.
        assert!(said.iter().all(|fact| fact["since"] == json!(1_700_000_000_000_i64)));
        assert_eq!(read_fact(said[0].clone()).and_then(|fact| fact.since), Some(1_700_000_000_000));
        assert_eq!(told(json!("codex-cli")).since, None);
    }

    /// These rows are in three answers, and each takes every field a row can have, at work or
    /// waiting on a question: one an answer doesn't list fails the whole of it.
    #[test]
    fn every_answer_with_activity_rows_takes_all_a_row_says() {
        use kuvo_protocol::routes::{get_kuvo_work as bot, get_kuvo_work_background_session as one, get_kuvo_work_background_session_events as events};
        let row = |session: &str, state: State| ActivitySession {
            session: session.into(),
            title: "Check the forms".into(),
            state,
            computer: Some("Studio".into()),
            subagent: Some(true),
            last_seen: None,
            asking: (state == State::Asking).then(|| Asking { message_id: "msg_question".into() }),
            provider: Some("claude-code".into()),
            since: Some(1_700_000_000_000),
        };
        let away = ActivitySession { last_seen: Some(1_700_000_100_000), ..row("ses_away", State::Working) };
        let activity = serde_json::to_value(Activity {
            working: 1,
            asking: 1,
            sessions: vec![row("ses_working", State::Working), row("ses_asking", State::Asking)],
            last_seen_sessions: vec![away],
            pending_computers: vec![],
            away: vec![],
        })
        .unwrap();
        let work = json!({ "bot": "bot_a", "sessions": [], "answered": [], "today": { "started": 0, "working": 1, "tokens": 0 }, "limits": null, "activity": activity });
        let background = json!({ "commands": [], "subagents": [], "activity": activity });
        let refused = [
            ("bot work", serde_json::from_value::<bot::Status200>(work).err()),
            ("a conversation's", serde_json::from_value::<one::Status200>(background.clone()).err()),
            ("its events", serde_json::from_value::<events::Status200>(background).err()),
        ];
        for (answer, error) in refused {
            assert!(error.is_none(), "{answer}: {}", error.unwrap());
        }
    }
}
