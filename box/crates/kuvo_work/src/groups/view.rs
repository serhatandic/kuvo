//! Client projections of a group and its transcript. Dates are seconds on the wire;
//! the on-disk transcript keeps its original dates and private naming context.
use kuvo_protocol::display_words::{Direction, TimestampUnit};
use super::store::{Kept, Kind, Meeting, Message, Task, TaskState};
use crate::bots::here::BotHere;
use jiff::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Debug, Serialize)]
pub struct Member {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub look: Option<Value>,
    pub session: String,
    pub directory: String,
    pub agents: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
    /// Its computer's key, beside its name: where a client reaches the bot's conversation and
    /// answers what it asks.
    #[serde(rename = "box", skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip)]
    pub joinable: bool,
}

impl Member {
    pub fn here(bot: &BotHere) -> Self {
        let path = kuvo_store::files::text_of(&bot.folder.join("directory"))
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| bot.folder.join("workspace").to_string_lossy().into_owned());
        Self {
            id: bot.id.clone(),
            name: bot.name().to_owned(),
            look: bot
                .described
                .get("look")
                .filter(|look| !look.is_null())
                .cloned(),
            session: bot.session.clone(),
            directory: path,
            agents: bot.agents,
            computer: None,
            key: None,
            joinable: true,
        }
    }
}

pub fn members(home: &Path, network: Option<&super::peer::Network>) -> Vec<Member> {
    let mut members = local_members(home);
    if let Some(network) = network {
        let ids: std::collections::HashSet<_> =
            members.iter().map(|member| member.id.clone()).collect();
        members.extend(
            network
                .bots()
                .into_iter()
                .filter(|bot| !ids.contains(&bot.id))
                .map(|bot| Member {
                    id: bot.id,
                    name: bot.name,
                    session: bot.session,
                    directory: String::new(),
                    agents: false,
                    computer: Some(bot.computer),
                    key: Some(kuvo_wire::keys::encode(&bot.key)),
                    joinable: bot.takes_groups,
                    look: Some(bot.look.unwrap_or_else(
                        || json!({"color":"graphite","shape":"round","face":"calm"}),
                    )),
                }),
        );
    }
    members
}

pub fn local_members(home: &Path) -> Vec<Member> {
    let root = home.join("bots");
    let mut bots: Vec<_> = kuvo_store::files::list_of(&root)
        .into_iter()
        .filter_map(|id| BotHere::read(&root, &id.to_string_lossy()))
        .collect();
    bots.sort_by(|a, b| {
        a.field("created")
            .unwrap_or_default()
            .cmp(b.field("created").unwrap_or_default())
            .then_with(|| a.name().cmp(b.name()))
    });
    bots.iter().map(Member::here).collect()
}

fn seconds(date: &str) -> Option<f64> {
    let t = date.parse::<Timestamp>().ok()?;
    Some(t.as_second() as f64 + f64::from(t.subsec_nanosecond()) / 1e9)
}

fn date_field(value: &mut Value, field: &str, date: &str) {
    if let Some(seconds) = seconds(date) {
        value[field] = json!(seconds);
    } else if let Some(fields) = value.as_object_mut() {
        fields.remove(field);
    }
}

pub fn task_title(state: TaskState) -> &'static str {
    match state {
        TaskState::Proposed => "Not started",
        TaskState::Waiting => "Waiting",
        TaskState::Working => "Working",
        TaskState::Done => "Done",
        TaskState::Failed => "Didn’t finish",
    }
}

fn task(task: &Task, stopped: &[String], name: &impl Fn(&str) -> String) -> Value {
    let mut value = json!({"id":task.id,"bot":task.bot,"task":task.task,"state":task.state,
        "title":if task.state == TaskState::Working && stopped.contains(&task.bot) {
            format!("Waiting: {}’s conversation is stopped",name(&task.bot))
        } else { task_title(task.state).into() }});
    if let Some(prompt) = &task.prompt {
        value["prompt"] = json!(prompt);
    }
    if let Some(started) = &task.started {
        date_field(&mut value, "started", started);
    }
    if let Some(finished) = &task.finished {
        date_field(&mut value, "finished", finished);
    }
    if let Some(after) = &task.after {
        value["after"] = json!(after);
    }
    value
}

pub fn message(
    message: &Message,
    with_steps: bool,
    stopped: &[String],
    name: &impl Fn(&str) -> String,
) -> Value {
    message_at(message, with_steps, stopped, name, kuvo_store::now_ms())
}

fn message_at(
    message: &Message,
    with_steps: bool,
    stopped: &[String],
    name: &impl Fn(&str) -> String,
    now: i64,
) -> Value {
    let mut value = json!({"id": message.id, "text":message.text,"kind":message.kind});
    date_field(&mut value, "time", &message.time);
    kuvo_protocol::display_words::time_fields(
        &mut value,
        "time",
        TimestampUnit::Seconds,
        now as f64,
        Direction::Past,
    );
    if let Some(author) = &message.author {
        value["author"] = json!(author);
    }
    if let Some(report) = &message.report {
        value["report"] = json!(report);
    }
    if !message.pasted.is_empty() {
        value["pasted"] = json!(message.pasted);
    }
    if with_steps && let Some(steps) = &message.steps {
        value["steps"] = json!(steps);
    }
    if let Some(tasks) = &message.tasks {
        value["tasks"] = Value::Array(tasks.iter().map(|each| task(each, stopped, name)).collect());
    }
    value
}

fn meeting(meeting: &Meeting, now: i64) -> Value {
    let mut value = json!({"topic":meeting.topic});
    date_field(&mut value, "next", &meeting.next);
    kuvo_protocol::display_words::time_fields(
        &mut value,
        "next",
        TimestampUnit::Seconds,
        now as f64,
        Direction::Future,
    );
    if let Some(every) = &meeting.every {
        value["every"] = json!(every);
    }
    if let Some(at) = meeting.at {
        value["at"] = json!(at);
    }
    if let Some(weekday) = meeting.weekday {
        value["weekday"] = json!(weekday);
    }
    value
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub speaking: Option<String>,
    /// The bot speaking has the chat's message waiting behind what it's doing.
    pub busy: bool,
    pub discussing: bool,
    pub paused: bool,
    pub activity: Vec<Value>,
    /// When `activity` was heard: its times go on from there.
    pub heard: Option<tokio::time::Instant>,
    pub stopped: Vec<String>,
}

impl State {
    /// What the bot speaking is doing, its times as they are now.
    pub fn doing(&self) -> Vec<Value> {
        let since = self.heard.map_or(0, |heard| heard.elapsed().as_millis() as u64);
        let mut doing = self.activity.clone();
        for step in &mut doing {
            for at in ["/said/elapsed", "/said/line/elapsed"] {
                if let Some(time) = step.pointer_mut(at)
                    && let Some(elapsed) = time.as_u64()
                {
                    *time = (elapsed + since).into();
                }
            }
        }
        doing
    }
}

/// A step without its times, which go on by themselves.
pub(super) fn untimed(mut step: Value) -> Value {
    for at in ["/said", "/said/line"] {
        if let Some(said) = step.pointer_mut(at).and_then(Value::as_object_mut) {
            said.remove("elapsed");
        }
    }
    step
}

fn name_of(members: &[Member], id: &str) -> String {
    members
        .iter()
        .find(|member| member.id == id)
        .map(|member| member.name.clone())
        .unwrap_or_else(|| "A bot".into())
}

pub fn listed(kept: &Kept, bots: &[Member], state: &State) -> Option<Value> {
    listed_at(kept, bots, state, kuvo_store::now_ms())
}

fn listed_at(kept: &Kept, bots: &[Member], state: &State, now: i64) -> Option<Value> {
    if !kept.record.visible() {
        return None;
    }
    let group = &kept.record.group;
    let members: Vec<_> = group
        .members
        .iter()
        .filter_map(|id| bots.iter().find(|bot| &bot.id == id))
        .collect();
    let last = kept
        .messages
        .iter()
        .rev()
        .find(|message| message.kind != Kind::Note);
    let from_bot = kept
        .messages
        .iter()
        .rev()
        .find(|message| message.author.is_some() && message.kind != Kind::Note);
    let unread = from_bot.is_some_and(|message| {
        group
            .viewed
            .as_deref()
            .is_none_or(|viewed| seconds(&message.time) > seconds(viewed))
    });
    let mut value = json!({"id":group.id,"name":group.name,"members":members,"discussing":state.discussing,
        "paused":state.paused || kept.record.restore_review,"unread":unread});
    date_field(&mut value, "created", &group.created);
    if let Some(purpose) = group
        .purpose
        .as_deref()
        .filter(|purpose| !purpose.is_empty())
    {
        value["purpose"] = json!(purpose);
    }
    if let Some(speaking) = &state.speaking {
        value["speaking"] = json!(speaking);
    }
    if kept.record.restore_review {
        value["restoreReview"] = json!(true);
    }
    if let Some(last) = last {
        value["last"] = message_at(last, false, &state.stopped, &|id| name_of(bots, id), now);
        // (As its row says it: "Mira: The build passed.")
        let name = match (&last.author, last.kind) {
            (Some(author), _) => Some(name_of(bots, author)),
            (None, Kind::Message) => Some("You".into()),
            (None, _) => None,
        };
        if let Some(line) = crate::preview::said_by(name.as_deref(), &last.text) {
            value["last"]["line"] = json!(line);
        }
    }
    if let Some(when) = &group.meeting {
        value["meeting"] = meeting(when, now);
    }
    Some(value)
}

/// Names as a sentence has them: "Mira, Scout and Ben".
pub fn joined(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The latest split of the work that waits for the person's yes, as an ask (`kuvo/sessions/<id>/asks`
/// has their shape): `split:<its message>`, answered with that message at `kuvo/groups/<id>/start`.
fn split(kept: &Kept, bots: &[Member]) -> Option<Value> {
    let group = &kept.record.group;
    let message = kept.messages.iter().rev().find(|message| message.tasks.is_some())?;
    let tasks: Vec<_> = message.tasks.iter().flatten().filter(|task| task.state == TaskState::Proposed).collect();
    if tasks.is_empty() || kept.record.restore_review {
        return None;
    }
    let lead = group.members.first()?;
    let name = name_of(bots, lead);
    let (title, line) = ("Start with this split?", format!("{name} leads {}", group.name));
    let changes: Vec<_> = tasks.iter().map(|task| {
        let mut part = json!({"key":task.id,"title":name_of(bots, &task.bot),"style":"line","now":task.task,"editable":false,"bot":task.bot});
        let after: Vec<_> = task.after.iter().flatten().map(|bot| name_of(bots, bot)).collect();
        if !after.is_empty() {
            part["small"] = json!(format!("After {}", joined(&after)));
        }
        part
    }).collect();
    let mut ask = json!({
        "id":format!("split:{}", message.id),"kind":"other","session":group.id,"title":title,"message":line,"dismiss":false,
        "proposal":{"kind":"split","version":message.id,"line":line,"accept":"Start","destructive":false,"changes":changes},
        "shown":{"title":title,"line":line,"about":"split","waits":true,"from":{"name":name,"bot":lead},
            "note":"To change it, say so below.","yes":"Start"},
    });
    if let Some(at) = seconds(&message.time) {
        ask["shown"]["at"] = json!(at * 1000.0);
    }
    Some(ask)
}

pub fn chat(kept: &Kept, bots: &[Member], state: &State, with_messages: bool) -> Option<Value> {
    chat_at(kept, bots, state, with_messages, kuvo_store::now_ms())
}

fn chat_at(
    kept: &Kept,
    bots: &[Member],
    state: &State,
    with_messages: bool,
    now: i64,
) -> Option<Value> {
    if !kept.record.visible() {
        return None;
    }
    let mut value =
        json!({"discussing":state.discussing,"paused":state.paused || kept.record.restore_review});
    if with_messages {
        let recent = &kept.messages[kept.messages.len().saturating_sub(300)..];
        value["messages"] = Value::Array(
            recent
                .iter()
                .map(|each| message_at(each, true, &state.stopped, &|id| name_of(bots, id), now))
                .collect(),
        );
    }
    if let Some(ask) = split(kept, bots) {
        value["asks"] = json!([ask]);
    }
    if let Some(speaking) = &state.speaking {
        value["speaking"] = json!(speaking);
    }
    if kept.record.restore_review {
        value["restoreReview"] = json!(true);
    }
    if state.busy {
        value["busy"] = json!(true);
    }
    if !state.activity.is_empty() {
        value["activity"] = json!(state.doing());
    }
    if !state.stopped.is_empty() {
        value["stopped"] = json!(state.stopped);
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another computer's clock is another: its time goes on here from when it was heard, and a
    /// line that only grew older isn't told again.
    #[tokio::test(start_paused = true)]
    async fn how_long_a_bot_has_been_at_it_goes_on_where_its_shown() {
        let step = |elapsed: u64, step: &str| json!({ "kind": "tool", "call": {}, "said": { "elapsed": elapsed, "line": { "step": step, "timed": "{}", "elapsed": elapsed } } });
        assert_eq!(untimed(step(1_000, "a")), untimed(step(9_000, "a")));
        assert_ne!(untimed(step(1_000, "a")), untimed(step(1_000, "b")));
        let state = State { activity: vec![step(4_000, "a"), json!({ "kind": "writing" })], heard: Some(tokio::time::Instant::now()), ..State::default() };
        tokio::time::advance(std::time::Duration::from_secs(30)).await;
        assert_eq!(state.doing(), [step(34_000, "a"), json!({ "kind": "writing" })]);
    }
    use crate::groups::store::{Record, Status};

    #[test]
    fn a_chat_as_clients_read_it() {
        let now = "2026-10-22T08:05:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        let group = serde_json::from_value(json!({"id":"grp_a","name":"Chat","members":[], "seats":{},"heard":{},
            "created":"2026-10-22T08:00:00Z","viewed":"2026-10-22T08:00:00Z","purpose":null,
            "meeting":{"next":"2026-10-22T10:05:00Z","every":null,"topic":"Plan","at":null,"weekday":null}})).unwrap();
        let messages = serde_json::from_value(json!([
            {"id":"gm_a","text":"Hello","time":"2026-10-22T08:00:00Z","kind":"message","named":"private context","author":null},
            {"id":"gm_b","text":"Hi","time":"2026-10-22T08:01:00Z","kind":"message","author":"bot_a","steps":[{"id":"step"}],
             "tasks":[{"id":"gt_a","bot":"bot_a","task":"Draft","state":"working","started":"2026-10-22T08:01:00Z","lost":true}]},
            {"id":"gm_n","text":"A note","time":"2026-10-22T08:02:00Z","kind":"note"}])).unwrap();
        let mut kept = Kept {
            record: Record::new(group),
            messages,
        };
        let state = State {
            stopped: vec!["bot_a".into()],
            ..State::default()
        };
        let listed = listed_at(&kept, &[], &state, now).unwrap();
        assert_eq!(listed["last"]["id"], "gm_b");
        assert_eq!(
            listed["last"]["time"],
            seconds("2026-10-22T08:01:00Z").unwrap()
        );
        assert_eq!(listed["last"]["timeWords"], "4m ago");
        assert_eq!(listed["last"]["timeShort"], "4m");
        assert_eq!(listed["unread"], true);
        assert_eq!(
            listed["meeting"],
            json!({"next":seconds("2026-10-22T10:05:00Z"),"topic":"Plan","nextWords":"in 2h","nextShort":"2h"})
        );
        assert!(listed.get("purpose").is_none());
        assert_eq!(listed["created"], seconds("2026-10-22T08:00:00Z").unwrap());
        assert!(listed["last"].get("steps").is_none());
        assert!(listed["last"]["tasks"][0].get("lost").is_none());
        assert_eq!(
            listed["last"]["tasks"][0]["title"],
            "Waiting: A bot’s conversation is stopped"
        );
        let shown = chat_at(&kept, &[], &state, true, now).unwrap();
        assert_eq!(shown["messages"].as_array().unwrap().len(), 3);
        assert_eq!(
            shown["messages"][0]["time"],
            seconds("2026-10-22T08:00:00Z").unwrap()
        );
        assert_eq!(shown["messages"][0]["timeWords"], "5m ago");
        assert_eq!(shown["messages"][0]["timeShort"], "5m");
        assert!(shown["messages"][0].get("named").is_none());
        assert!(shown["messages"][0].get("author").is_none());
        assert_eq!(shown["messages"][1]["steps"][0]["id"], "step");
        assert!(
            chat_at(&kept, &[], &state, false, now)
                .unwrap()
                .get("messages")
                .is_none()
        );
        assert!(shown.get("asks").is_none(), "its work has started");
        let tasks = json!([{"id":"gt_a","bot":"bot_a","task":"Draft","state":"proposed"},
            {"id":"gt_b","bot":"bot_b","task":"Check it","state":"proposed","after":["bot_a"]}]);
        kept.record.group.members = vec!["bot_a".into(), "bot_b".into()];
        kept.messages[1].tasks = Some(serde_json::from_value(tasks).unwrap());
        // (Said with every reading: also one that leaves the messages out.)
        let ask = &chat_at(&kept, &[], &state, false, now).unwrap()["asks"][0];
        assert_eq!((&ask["id"], &ask["shown"]["title"]), (&json!("split:gm_b"), &json!("Start with this split?")));
        assert_eq!(ask["shown"]["line"], "A bot leads Chat");
        assert_eq!((&ask["shown"]["waits"], &ask["shown"]["at"]), (&json!(true), &json!(seconds("2026-10-22T08:01:00Z").unwrap() * 1000.0)));
        assert_eq!(ask["proposal"]["changes"][1], json!({"key":"gt_b","title":"A bot","style":"line","now":"Check it","editable":false,"bot":"bot_b","small":"After A bot"}));
        kept.record.status = Status::Held;
        assert!(chat_at(&kept, &[], &state, true, now).is_none());
        kept.record.restore_review = true;
        assert_eq!(chat_at(&kept, &[], &state, true, now).unwrap()["paused"], true);
    }
}
