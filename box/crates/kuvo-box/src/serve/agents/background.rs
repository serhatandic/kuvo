//! What still runs for each conversation besides its own turn (PROTOCOL.md, "Work › Background
//! work"), as clients read it: from `run/work/background.json`, where each place that runs work
//! keeps what it has going (the coding agents here as `bridge`); and what a command a coding agent
//! left running printed, read through the agents and cut here, so no client reads or cuts it.

mod subagents;

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_agents::background::{AT_WORK_LIMIT, Background, Helper, now};
use kuvo_engine::LocalSessions;
use kuvo_peers::{activity::{Activity, ActivitySession, State}, setup_lists::Reader};
use kuvo_protocol::{display_words::{self, Direction, TimestampUnit, time_fields}, section_lines};
use kuvo_protocol::routes::{
    get_kuvo_work_background as list, get_kuvo_work_background_events as list_events,
    get_kuvo_work_background_session as one,
    get_kuvo_work_background_session_commands_id_output as output,
    get_kuvo_work_background_session_commands_id_output_events as output_events,
    get_kuvo_work_background_session_events as one_events,
    get_kuvo_work_background_session_finished as finished_page,
    get_kuvo_work_subagents_session as panel,
    get_kuvo_work_subagents_session_done as done_page,
    get_kuvo_work_subagents_session_events as panel_events,
};
use super::typed;
use kuvo_server::{Access, JsonLine, Registry, RouteReply};
use serde::Deserialize;
use serde_json::{Value, json};
use kuvo_work::work::bot::{Finished, Older};

/// How much of the end of what it printed is shown, in bytes.
const SHOWN_OUTPUT: u64 = 24_000;
/// How often a followed command's output is read again.
const OUTPUT_EVERY: Duration = Duration::from_secs(1);

#[derive(Default, Deserialize)]
struct Command {
    id: String,
    #[serde(default)]
    command: String,
    /// What its agent said it's for.
    title: Option<String>,
    #[serde(default)]
    started: u64,
    folder: Option<String>,
    ports: Option<Vec<u16>>,
}

#[derive(Default, Deserialize)]
struct Work {
    #[serde(default)]
    commands: Vec<Command>,
    #[serde(default)]
    subagents: Vec<Helper>,
    #[serde(default)]
    tasks: Vec<Helper>,
    /// Those of `tasks` listed with the commands: counted once, as tasks.
    #[serde(default)]
    processes: Vec<Command>,
}

#[derive(Default, Deserialize)]
struct Place {
    #[serde(default)]
    sessions: BTreeMap<String, Work>,
}

fn kept(file: &Path) -> BTreeMap<String, Place> {
    std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Every session here with something running besides its turn: how many of each, and since when.
fn read_list(file: &Path, now: u64) -> Value {
    let counts = |at: u64| now.saturating_sub(at) < AT_WORK_LIMIT;
    let mut sessions: BTreeMap<String, (usize, usize, usize, u64)> = BTreeMap::new();
    for place in kept(file).into_values() {
        for (id, work) in place.sessions {
            let commands: Vec<u64> = work
                .commands
                .iter()
                .map(|each| each.started)
                .filter(|at| counts(*at))
                .collect();
            let subagents: Vec<u64> = work
                .subagents
                .iter()
                .map(|each| each.since)
                .filter(|at| counts(*at))
                .collect();
            let tasks: Vec<u64> = work
                .tasks
                .iter()
                .map(|each| each.since)
                .filter(|at| counts(*at))
                .collect();
            let Some(since) = commands
                .iter()
                .chain(&subagents)
                .chain(&tasks)
                .min()
                .copied()
            else {
                continue;
            };
            let was = sessions.entry(id).or_insert((0, 0, 0, since));
            was.0 += commands.len();
            was.1 += subagents.len();
            was.2 += tasks.len();
            was.3 = was.3.min(since);
        }
    }
    let sessions: serde_json::Map<String, Value> = sessions
        .into_iter()
        .map(|(id, (commands, subagents, tasks, since))| {
            (id, json!({ "commands": commands, "subagents": subagents, "tasks": tasks, "since": since }))
        })
        .collect();
    json!({ "sessions": sessions })
}

/// What runs for `session`, each one, from every place it runs: the commands it left running (a
/// coding agent's marked `agents`) and the tasks its agent lists itself, however long they've run,
/// and the subagents at work under it.
fn read_session(file: &Path, session: &str) -> (Vec<Value>, Vec<Value>) {
    let mut commands = Vec::new();
    let mut subagents = Vec::new();
    for (place, kept) in kept(file) {
        let Some(work) = kept.sessions.get(session) else {
            continue;
        };
        let task_prefix = format!("task:{session}:");
        for command in work.commands.iter().chain(&work.processes) {
            let mut row = json!({
                "id": command.id, "command": command.command, "started": command.started,
                "title": section_lines::command_title(command.title.as_deref(), &command.command),
            });
            if let Some(folder) = &command.folder {
                row["folder"] = json!(folder);
            }
            if let Some(ports) = command.ports.as_ref().filter(|ports| !ports.is_empty()) {
                row["ports"] = json!(ports);
            }
            if place == "bridge" {
                row["agents"] = json!(true);
                if let Some(task) = command.id.strip_prefix(&task_prefix) {
                    row["grokTask"] = json!(task);
                }
            }
            commands.push(row);
        }
        subagents.extend(work.subagents.iter().map(|each| {
            (
                each.since,
                json!({ "session": each.id, "since": each.since }),
            )
        }));
    }
    commands.sort_by_key(|row| row["started"].as_u64());
    subagents.sort_by_key(|(since, _)| *since);
    (
        commands,
        subagents.into_iter().map(|(_, row)| row).collect(),
    )
}

/// How long a command runs before a conversation's list shows it, and how long the list keeps it
/// after it ends (ms): one that ends in moments never shows, so the list doesn't flicker.
const SETTLE: u64 = 1_000;

/// The commands one reader of a conversation's list has been shown: each listed once it has run
/// for [`SETTLE`], and kept for as long again after it ends. A single read has seen none before,
/// so it lists only those that have run long enough. (A command kept after it ended is listed as
/// it was, its uptime still counting, for that second.)
#[derive(Default)]
struct Settled {
    /// Each command shown, by id: its row, and when it was first seen ended.
    shown: BTreeMap<String, (Value, Option<u64>)>,
}

impl Settled {
    /// The commands to list at `now` of those running (`running`, as [`read_session`] gives them),
    /// in the order they started, and when that list next changes by itself (ms since 1970).
    fn settle(&mut self, running: Vec<Value>, now: u64) -> (Vec<Value>, Option<u64>) {
        let mut due: Option<u64> = None;
        let mut soonest = |at: u64| due = Some(due.map_or(at, |due| due.min(at)));
        let mut seen = std::collections::BTreeSet::new();
        for row in running {
            let Some(id) = row["id"].as_str().map(str::to_owned) else { continue };
            seen.insert(id.clone());
            let ready = row["started"].as_u64().unwrap_or_default().saturating_add(SETTLE);
            if now >= ready || self.shown.contains_key(&id) {
                self.shown.insert(id, (row, None));
            } else {
                soonest(ready);
            }
        }
        self.shown.retain(|id, (_, ended)| {
            if seen.contains(id) {
                return true;
            }
            let gone = *ended.get_or_insert(now) + SETTLE;
            if now < gone {
                soonest(gone);
            }
            now < gone
        });
        let mut listed: Vec<Value> = self.shown.values().map(|(row, _)| row.clone()).collect();
        listed.sort_by_key(|row| row["started"].as_u64());
        (listed, due)
    }
}

/// What the session lists say of the sessions a session's bars name: each subagent's title and
/// whether it waits on you, and what's at work under the session (its bot's, when it's one).
#[derive(Clone)]
pub(in crate::serve) struct Listed {
    pub sessions: LocalSessions,
    pub peers: Reader,
    pub bots: PathBuf,
}

impl Listed {
    /// What runs for `session` at `now`, as `settled` has shown it, and when that changes by itself.
    /// One feed for its Activity (#5196): what's at work under it (`activity`, its bot's too when
    /// it's one), what it left running (`commands`), its bot's sessions that ended (`finished`), and
    /// whether anything is at work for it besides its own turn (`atWork`, #5606): a command it left
    /// running as listed here, or a subagent at work by the box's one rule (the Subagents tab's
    /// Active) and not waiting on you. A bot's other sessions are never its own work: they have
    /// rows of their own.
    fn session(&self, file: &Path, session: &str, settled: &mut Settled, now: u64) -> (Value, Option<u64>) {
        let (running, subagents) = read_session(file, session);
        let (mut commands, due) = settled.settle(running, now);
        let list = self.sessions.catalog();
        let bot = self.bot_of(&list, session);
        let activity = self
            .peers
            .view()
            .activity(Some(session), bot, true, self.peers.now());
        let (helping, helping_due) = self.helping(file, session);
        let at_work = !commands.is_empty() || helping;
        let mut finished = bot.map(|bot| self.finished(&list, bot, session, &activity, &Older::default())).unwrap_or_default();
        let subagents: Vec<Value> = subagents
            .into_iter()
            .map(|mut row| {
                let listed = list.row(row["session"].as_str().unwrap_or_default());
                if let Some(title) = listed.and_then(|listed| listed.title()) {
                    row["title"] = json!(title);
                }
                if let Some(listed) = listed {
                    let record = listed.record();
                    if let Some(provider) = kuvo_engine::session_provider::resolve_session_provider(record["provider"].as_str(), None, None)
                        .or_else(|| kuvo_engine::session_provider::work_provider(&record["work"])) {
                        row["provider"] = json!(provider);
                    }
                }
                if listed.is_some_and(|listed| listed.fact("asked").is_some()) {
                    row["asking"] = json!(true);
                }
                row
            })
            .collect();
        let (activity, activity_due) = worded(activity, &mut finished, now as f64);
        let (commands_line, commands_due) = commands_line(&mut commands, now as f64);
        let worded_due = activity_due.into_iter().chain(commands_due).filter_map(|at| u64::try_from(at).ok());
        let due = due.into_iter().chain(helping_due).chain(worded_due).min();
        (json!({ "commands": commands, "commandsLine": commands_line, "activity": activity,
            "subagents": subagents, "atWork": at_work, "finished": finished.rows }), due)
    }

    /// The bot whose own conversation `session` is.
    fn bot_of<'a>(&self, list: &'a kuvo_engine::SessionCatalog, session: &str) -> Option<&'a str> {
        list.row(session).and_then(|row| row.text("bot")).filter(|bot| {
            kuvo_work::bots::here::BotHere::read(&self.bots, bot)
                .is_some_and(|here| here.session == session)
        })
    }

    /// `bot`'s sessions that ended: all counted, and those `older` asks for.
    fn finished(&self, list: &kuvo_engine::SessionCatalog, bot: &str, session: &str, activity: &Activity, older: &Older) -> Finished {
        let run = self.bots.parent().unwrap_or(&self.bots).join("run");
        // (One at work on a computer that can't be reached hasn't ended either.)
        let at_work: HashSet<&str> = activity.sessions.iter().chain(&activity.last_seen_sessions).map(|row| row.session.as_str()).collect();
        kuvo_work::work::bot::finished_sessions(list, &run, bot, session, |id| at_work.contains(id), older)
    }

    /// The next of `session`'s bot's ended sessions, for its Activity's list.
    fn finished_page(&self, session: &str, older: &Older, now: u64) -> Value {
        let list = self.sessions.catalog();
        let mut found = self.bot_of(&list, session).map(|bot| {
            let activity = self.peers.view().activity(Some(session), Some(bot), true, self.peers.now());
            self.finished(&list, bot, session, &activity, older)
        }).unwrap_or_default();
        for row in &mut found.rows {
            time_fields(row, "ended", TimestampUnit::Milliseconds, now as f64, Direction::Past);
        }
        json!({ "finished": found.rows, "more": found.more })
    }
}

/// Its commands, each since when in words, and all of them on one line; and when those words next
/// change (Unix ms).
fn commands_line(commands: &mut [Value], now: f64) -> section_lines::Said {
    let mut due = commands
        .iter_mut()
        .filter_map(|row| time_fields(row, "started", TimestampUnit::Milliseconds, now, Direction::Past))
        .min();
    let running: Vec<(&str, f64)> = commands
        .iter()
        .map(|row| (row["title"].as_str().unwrap_or_default(), row["started"].as_f64().unwrap_or_default()))
        .collect();
    let (line, changes_at) = section_lines::commands(&running, now);
    due = due.into_iter().chain(changes_at).min();
    (line, due)
}

/// `activity` in words, and when they next change (Unix ms): the heading over its sessions, since
/// when each has been at work, which computers can't be reached, and its sessions on one line, with
/// those that ended (`finished`, all of them counted). Its subagents are rows of it too, and counted
/// in their own section.
fn worded(activity: Activity, finished: &mut Finished, now: f64) -> (Value, Option<i64>) {
    let own = |rows: &[ActivitySession]| rows.iter().filter(|row| row.subagent != Some(true)).count();
    let asking = activity.sessions.iter().filter(|row| row.subagent != Some(true) && row.state == State::Asking).count();
    let working = own(&activity.sessions) - asking;
    let words = display_words::at_work(working, asking);
    let mut due: Option<i64> = None;
    let mut soonest = |at: Option<i64>| due = due.into_iter().chain(at).min();
    for row in &mut finished.rows {
        soonest(time_fields(row, "ended", TimestampUnit::Milliseconds, now, Direction::Past));
    }
    let (line, line_due) = section_lines::sessions(section_lines::Sessions {
        working,
        asking,
        away: own(&activity.last_seen_sessions),
        failed: finished.failed,
        ended: finished.all,
        last_ended: finished.last,
        unheard: !activity.pending_computers.is_empty(),
    }, now);
    soonest(line_due);
    let (away_words, away_due) = away_words(&activity, now);
    soonest(away_due);
    let mut activity = json!(activity);
    for rows in ["sessions", "lastSeenSessions"] {
        for row in activity.get_mut(rows).and_then(Value::as_array_mut).into_iter().flatten() {
            soonest(time_fields(row, "since", TimestampUnit::Milliseconds, now, Direction::Past));
        }
    }
    activity["words"] = json!(words);
    activity["line"] = json!(line);
    if let Some(words) = away_words {
        activity["awayWords"] = json!(words);
    }
    (activity, due)
}

/// The computers with work of its that can't be reached now, or haven't answered yet:
/// "windows-pc last seen 2h ago"; and when that changes (Unix ms).
fn away_words(activity: &Activity, now: f64) -> (Option<String>, Option<i64>) {
    match activity.away.as_slice() {
        [] => {}
        [(computer, seen)] => {
            let seen = display_words::age(*seen as f64, now);
            let words = seen.as_ref().map_or_else(|| "away".to_owned(), |seen| format!("last seen {}", seen.words));
            return (Some(format!("{} {words}", computer.name)), seen.and_then(|seen| seen.changes_at));
        }
        [(one, _), (other, _)] => return (Some(format!("{} and {} are away", one.name, other.name)), None),
        more => return (Some(format!("{} computers are away", more.len())), None),
    }
    let words = match activity.pending_computers.as_slice() {
        [] => None,
        [computer] => Some(format!("Checking {}…", computer.name)),
        more => Some(format!("Checking {} computers…", more.len())),
    };
    (words, None)
}

/// What's shown of a stretch read from `cut` into the output: from its first whole line (with none,
/// all but a character the cut left half of), without newlines at either end.
fn end_of(output: &str, cut: bool) -> String {
    let trim = |text: &str| text.trim_matches(['\n', '\r']).to_owned();
    let mut shown = output;
    if cut {
        shown = match output.find(['\n', '\r']) {
            Some(at) if !trim(&output[at + 1..]).is_empty() => &output[at + 1..],
            _ => output.trim_start_matches('\u{FFFD}'),
        };
    }
    trim(shown)
}

/// The command a session lists, or one its agents kept after it ended; none for one not known.
fn command_of(file: &Path, background: &Background, session: &str, id: &str) -> Option<Value> {
    if let Some(mut found) = read_session(file, session)
        .0
        .into_iter()
        .find(|row| row["id"] == id)
    {
        // (The list's: this answer has the command alone.)
        found.as_object_mut()?.remove("title");
        return Some(found);
    }
    let job = background
        .command(id)
        .filter(|job| job.session == session)?;
    Some(json!({ "id": job.id, "command": job.command, "started": job.started, "agents": true }))
}

/// One read of `command`: whether it still runs, and the end of what it printed. One that isn't the
/// agents' (the engine's own) isn't read here yet: what was seen last stands.
async fn read_output(
    background: &Background,
    command: &Option<Value>,
    last: Option<&Value>,
) -> Value {
    let Some(command) = command else {
        return json!({ "command": null, "output": "", "cut": false, "state": "ended" });
    };
    let unread = |state: &str| {
        json!({
            "command": command,
            "output": last.and_then(|last| last["output"].as_str()).unwrap_or_default(),
            "cut": last.is_some_and(|last| last["cut"] == true),
            "state": state,
        })
    };
    let id = command["id"].as_str().unwrap_or_default();
    if command["agents"] != true {
        return unread("unread");
    }
    let Some(job) = background.command(id) else {
        // (A task its agent lists itself: what it prints isn't given here.)
        return unread(if background.is_agent_task(id) { "unread" } else { "ended" });
    };
    let size = background
        .output(id, 0, Some(1))
        .await
        .map_or(0, |read| read.size);
    let start = size.saturating_sub(SHOWN_OUTPUT);
    let stretch = background
        .output(id, start, Some(SHOWN_OUTPUT))
        .await
        .map(|read| read.output)
        .unwrap_or_default();
    json!({
        "command": command,
        "output": end_of(&stretch, start > 0),
        "cut": start > 0,
        "state": if job.running { "running" } else { "ended" },
    })
}

/// A value of a request's query, decoded; none where it isn't given or is empty.
fn asked(path: &str, name: &str) -> Option<String> {
    let (_, value) = path.split_once('?')?.1.split('&').filter_map(|pair| pair.split_once('=')).find(|(key, _)| *key == name)?;
    Some(decoded(Some(value))).filter(|value| !value.is_empty())
}

/// The last row a client has, as it says it (`before=<ms>.<session>`): the next are after it.
fn before(path: &str) -> Option<(u64, String)> {
    let said = asked(path, "before")?;
    let (at, id) = said.split_once('.')?;
    Some((at.parse().ok()?, id.to_owned()))
}

fn decoded(value: Option<&str>) -> String {
    percent_encoding::percent_decode_str(value.unwrap_or_default())
        .decode_utf8_lossy()
        .into_owned()
}

/// Re-read only on the work file or facts it uses changing, or when an actual row ages out.
fn followed<F, T>(
    background: &Background,
    file: PathBuf,
    mut listed: Option<Listed>,
    activity: bool,
    mut read: F,
    cancel: tokio_util::sync::CancellationToken,
) -> impl futures_core::Stream<Item = std::io::Result<T>> + Send + 'static
where
    F: FnMut() -> std::io::Result<(T, Option<u64>)> + Send + 'static,
    T: Clone + PartialEq + Send + 'static,
{
    let mut changes = background.changes();
    let hub = kuvo_os::watch::WatchHub::default();
    let mut files = kuvo_os::watch::FileSet::new(hub.clone());
    files.set_files(vec![file]);
    let mut bots = kuvo_os::watch::FileSet::new(hub);
    if activity && let Some(listed) = &listed { bots.set_child_files(listed.bots.clone(), ["bot.json", "session"]); }
    async_stream::try_stream! {
        let mut previous: Option<T> = None;
        loop {
            let (value, age) = read()?;
            if previous.as_ref() != Some(&value) {
                previous = Some(value.clone());
                yield value;
            }
            let activity_due = listed.as_ref().filter(|_| activity).and_then(|listed| {
                let peer_now = listed.peers.now();
                listed.peers.view().next_activity_change(peer_now)
                    .map(|at| now().saturating_add(at.saturating_sub(peer_now).max(0) as u64))
            });
            let due = age.into_iter().chain(activity_due).min();
            tokio::select! {
                () = cancel.cancelled() => break,
                changed = changes.changed() => if changed.is_err() { break; },
                _ = files.changed() => {},
                _ = bots.changed(), if activity && listed.is_some() => {},
                live = listed_change(&mut listed, activity) => if !live { break; },
                _ = async {
                    match due {
                        Some(at) => timer_fires::sleep(Timer::AgentBackground, Duration::from_millis(at.saturating_sub(now()).max(1))).await,
                        None => std::future::pending().await,
                    }
                } => {},
            }
        }
    }
}

async fn listed_change(listed: &mut Option<Listed>, activity: bool) -> bool {
    let Some(listed) = listed else { return std::future::pending().await; };
    tokio::select! {
        changed = listed.sessions.changed_beyond_moments() => changed,
        changed = listed.peers.changed(), if activity => {
            timer_fires::fired(Timer::WakeBackgroundForPeers);
            changed.is_ok()
        }
    }
}

pub(in crate::serve) fn register(
    home: &Path,
    background: Background,
    listed: Listed,
    routes: &mut Registry,
) {
    let file: PathBuf = home.join("run/work/background.json");
    let here = file.clone();
    routes.register::<list::Spec, _, _>(Access::Any, move |_| {
        let file = here.clone();
        async move { Ok(RouteReply::json::<200>(typed(read_list(&file, now()))?)) }
    });
    let (here, agents) = (file.clone(), background.clone());
    routes.register::<list_events::Spec, _, _>(Access::Any, move |call| {
        let (file, agents) = (here.clone(), agents.clone());
        async move {
            let lines = followed(
                &agents, file.clone(), None, false,
                move || {
                    let value = read_list(&file, now());
                    let due = value["sessions"].as_object().into_iter().flat_map(|rows| rows.values())
                        .filter_map(|row| row["since"].as_u64()).map(|at| at.saturating_add(AT_WORK_LIMIT)).min();
                    Ok((value, due))
                },
                call.cancel.clone(),
            );
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                for await value in lines {
                    yield JsonLine::new(serde_json::from_value(value?)?)?;
                }
            }))
        }
    });
    let (here, lists) = (file.clone(), listed.clone());
    routes.register::<one::Spec, _, _>(Access::Any, move |call| {
        let (file, listed) = (here.clone(), lists.clone());
        async move {
            let session = decoded(call.param("session"));
            let (value, _) = listed.session(&file, &session, &mut Settled::default(), now());
            Ok(RouteReply::json::<200>(typed(value)?))
        }
    });
    let lists = listed.clone();
    routes.register::<finished_page::Spec, _, _>(Access::Any, move |call| {
        let listed = lists.clone();
        async move {
            let session = decoded(call.param("session"));
            let older = Older { before: before(&call.request.path), find: asked(&call.request.path, "find").map(|words| words.trim().to_lowercase()) };
            Ok(RouteReply::json::<200>(typed(listed.finished_page(&session, &older, now()))?))
        }
    });
    let (here, lists) = (file.clone(), listed.clone());
    routes.register::<done_page::Spec, _, _>(Access::Any, move |call| {
        let (file, listed) = (here.clone(), lists.clone());
        async move {
            let session = decoded(call.param("session"));
            Ok(RouteReply::json::<200>(listed.subagents_done(&file, &session, before(&call.request.path).as_ref())))
        }
    });
    let (here, agents, event_lists) = (file.clone(), background.clone(), listed.clone());
    routes.register::<one_events::Spec, _, _>(Access::Any, move |call| {
        let (file, agents, listed) = (here.clone(), agents.clone(), event_lists.clone());
        async move {
            let session = decoded(call.param("session"));
            let mut settled = Settled::default();
            let lines = followed(
                &agents, file.clone(), Some(listed.clone()), true,
                move || Ok(listed.session(&file, &session, &mut settled, now())),
                call.cancel.clone(),
            );
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                for await value in lines {
                    yield JsonLine::new(serde_json::from_value(value?)?)?;
                }
            }))
        }
    });
    let (here, lists) = (file.clone(), listed.clone());
    routes.register::<panel::Spec, _, _>(Access::Any, move |call| {
        let (file, listed) = (here.clone(), lists.clone());
        async move {
            let session = decoded(call.param("session"));
            Ok(RouteReply::json::<200>(listed.subagents(&file, &session).map_err(|error| kuvo_server::Refusal::new(http::StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?.0))
        }
    });
    let (here, agents) = (file.clone(), background.clone());
    routes.register::<panel_events::Spec, _, _>(Access::Any, move |call| {
        let (file, agents, listed) = (here.clone(), agents.clone(), listed.clone());
        async move {
            let session = decoded(call.param("session"));
            let lines = followed(&agents, file.clone(), Some(listed.clone()), false,
                move || listed.subagents(&file, &session), call.cancel.clone());
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                for await value in lines {
                    yield JsonLine::new(value?)?;
                }
            }))
        }
    });
    let (here, agents) = (file.clone(), background.clone());
    routes.register::<output::Spec, _, _>(Access::Any, move |call| {
        let (file, agents) = (here.clone(), agents.clone());
        async move {
            let session = decoded(call.param("session"));
            let id = decoded(call.param("id"));
            let command = command_of(&file, &agents, &session, &id);
            Ok(RouteReply::json::<200>(typed(
                read_output(&agents, &command, None).await,
            )?))
        }
    });
    routes.register::<output_events::Spec, _, _>(Access::Any, move |call| {
        let (file, agents) = (file.clone(), background.clone());
        async move {
            let session = decoded(call.param("session"));
            let id = decoded(call.param("id"));
            let command = command_of(&file, &agents, &session, &id);
            let cancel = call.cancel.clone();
            let mut changes = agents.changes();
            let mut output = agents.output_changes();
            let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            files.set_files(vec![file.clone()]);
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut last: Option<Value> = None;
                loop {
                    let now = read_output(&agents, &command, last.as_ref()).await;
                    let ended = now["state"] == "ended";
                    // Claude's live get_task_output has no pushed bytes/file until the result.
                    let read_live = now["state"] == "running" && !agents.output_is_pushed(&id);
                    if last.as_ref() != Some(&now) {
                        yield JsonLine::new(serde_json::from_value(now.clone())?)?;
                    }
                    last = Some(now);
                    if ended { break; }
                    tokio::select! {
                        () = cancel.cancelled() => break,
                        changed = changes.changed() => if changed.is_err() { break; },
                        changed = output.changed() => if changed.is_err() { break; },
                        _ = files.changed() => {},
                        () = timer_fires::sleep(Timer::AgentOutputFollow, OUTPUT_EVERY), if read_live => {},
                    }
                }
            }))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_peers::activity::ActivitySession;

    #[test]
    fn a_stretch_cut_from_the_output_shows_from_its_first_whole_line() {
        assert_eq!(
            end_of("\nCompiling\nFinished\n", false),
            "Compiling\nFinished"
        );
        assert_eq!(end_of("ling\nFinished\n", true), "Finished");
        assert_eq!(end_of("\u{FFFD}half a line", true), "half a line");
    }

    /// The heading over a conversation's sessions counts them and not its subagents, which have a
    /// section of their own; with no session at work it says nothing, and says so.
    #[test]
    fn the_sessions_heading_counts_its_sessions_and_not_its_subagents() {
        let row = |state: State, subagent: Option<bool>| ActivitySession {
            session: "ses_a".into(), title: "Check the forms".into(), state, computer: None, subagent, last_seen: None, asking: None, provider: None, since: None,
        };
        let words = |sessions: Vec<ActivitySession>| {
            let count = |state: State| sessions.iter().filter(|row| row.state == state).count();
            worded(Activity { working: count(State::Working), asking: count(State::Asking), sessions, last_seen_sessions: vec![], pending_computers: vec![], away: vec![] }, &mut Finished::default(), 1e12).0
        };
        assert_eq!(words(vec![])["words"], json!([]));
        assert_eq!(words(vec![row(State::Working, Some(true)), row(State::Asking, Some(true))])["words"], json!([]), "only subagents");
        assert_eq!(words(vec![row(State::Working, None), row(State::Working, None)])["words"], json!([{ "text": "2 at work" }]));
        let mixed = words(vec![row(State::Working, None), row(State::Asking, None), row(State::Working, Some(true))]);
        assert_eq!(mixed["words"], json!([{ "text": "1 waiting on you", "short": "1 waiting", "attention": true }, { "text": " · 1 at work" }]));
        assert_eq!((&mixed["working"], &mixed["asking"], mixed["sessions"].as_array().map(Vec::len)), (&json!(2), &json!(1), Some(3)), "its counts and rows stay");
        // (As the route's own type takes it: a field it doesn't list is refused.)
        typed::<one::Status200>(json!({ "commands": [], "subagents": [], "activity": mixed })).map_err(|_| "off the route's shape").unwrap();
    }

    /// Work on a computer that can't be reached is said to be away, with when it was last heard from,
    /// and never taken for work that ended; since when each is at work comes in words.
    #[test]
    fn a_session_out_of_reach_is_away_and_not_finished() {
        let now = 1_800_000_000_000_i64;
        let hour = 3_600_000;
        let row = |session: &str, last_seen: Option<i64>| ActivitySession {
            session: session.into(), title: "Check the forms".into(), state: State::Working, computer: last_seen.map(|_| "far".into()),
            subagent: None, last_seen, asking: None, provider: None, since: Some(now - 3 * hour),
        };
        let computer = |name: &str| kuvo_peers::lists::Computer { id: name.into(), name: name.into() };
        let activity = |sessions: Vec<ActivitySession>| Activity {
            working: sessions.len(), asking: 0, sessions, last_seen_sessions: vec![row("ses_far", Some(now - 2 * hour))],
            pending_computers: vec![], away: vec![(computer("windows-pc"), now - 2 * hour)],
        };
        let mut finished = Finished {
            rows: vec![json!({ "session": "ses_old", "state": "finished", "ended": now - 5 * hour })],
            all: 1, last: Some((now - 5 * hour) as f64), ..Finished::default()
        };
        let (said, due) = worded(activity(vec![]), &mut finished, now as f64);
        assert_eq!(said["line"], json!({ "words": [{ "text": "1 away" }], "count": 2 }));
        assert_eq!(said["awayWords"], "windows-pc last seen 2h ago");
        assert_eq!(said["lastSeenSessions"][0]["sinceShort"], "3h");
        assert_eq!(finished.rows[0]["endedWords"], "5h ago");
        assert_eq!(due, Some(now + hour), "the words are said again when the first of them changes");
        let (said, _) = worded(activity(vec![row("ses_near", None)]), &mut finished, now as f64);
        assert_eq!(said["line"], json!({ "words": [{ "text": "1 at work" }, { "text": ", 1 away" }], "count": 3, "mark": "working" }));
        // Several at once are only counted: the foot has one line.
        let mut several = activity(vec![]);
        several.away = ["windows-pc", "mini", "nas"].map(|name| (computer(name), now - hour)).into();
        assert_eq!(worded(several, &mut Finished::default(), now as f64).0["awayWords"], "3 computers are away");
        // One that hasn't answered yet leaves no "none at work" behind.
        let mut unheard = activity(vec![]);
        (unheard.last_seen_sessions, unheard.away, unheard.pending_computers) = (vec![], vec![], vec![computer("mini")]);
        let (said, _) = worded(unheard, &mut Finished::default(), now as f64);
        assert_eq!((&said["line"]["words"][0]["text"], &said["awayWords"]), (&json!("checking…"), &json!("Checking mini…")));
    }

    /// The sessions' line counts every one that ended, whatever the feed lists.
    #[test]
    fn the_sessions_line_counts_all_that_ended_not_those_listed() {
        let activity = Activity { working: 0, asking: 0, sessions: vec![], last_seen_sessions: vec![], pending_computers: vec![], away: vec![] };
        let mut finished = Finished { all: 2_134, failed: 3, more: true, ..Finished::default() };
        let line = worded(activity, &mut finished, 1e12).0["line"].clone();
        assert_eq!((&line["count"], &line["words"][0]["text"]), (&json!(2_134), &json!("3 failed")));
    }

    #[test]
    fn a_page_is_asked_for_after_the_last_row_a_client_has() {
        assert_eq!(before("kuvo/x/finished?find=a&before=1700.ses_1"), Some((1_700, "ses_1".into())));
        assert_eq!((before("kuvo/x/finished"), before("kuvo/x/finished?before=junk")), (None, None));
        assert_eq!(asked("kuvo/x?find=the%20cart%20%26%20more", "find").as_deref(), Some("the cart & more"));
    }

    /// The commands' line and rows say what each is for and how long it has run.
    #[test]
    fn a_command_is_named_by_what_its_agent_said_it_is_for() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("background.json");
        let now = 1_800_000_000_000_u64;
        std::fs::write(&file, json!({ "bridge": { "sessions": { "ses_a": { "commands": [
            { "id": "shl_1", "command": "tail -f a.log | rg merged", "title": "Follow the merge log", "started": now - 24 * 60_000 },
            { "id": "shl_2", "command": "npm run dev", "started": now - 60_000 },
        ] } } } }).to_string()).unwrap();
        let mut rows = read_session(&file, "ses_a").0;
        let (line, due) = commands_line(&mut rows, now as f64);
        assert_eq!(rows.iter().map(|row| (row["title"].as_str().unwrap(), row["startedShort"].as_str().unwrap())).collect::<Vec<_>>(),
            [("Follow the merge log", "24m"), ("npm run dev", "1m")]);
        assert_eq!(json!(line), json!({ "words": [{ "text": "2 running" }, { "text": ", longest 24m" }], "count": 2, "mark": "working" }));
        assert_eq!(due, Some(now as i64 + 60_000));
    }

    /// A conversation's list shows a command once it has run for a second and keeps it a second
    /// after it ends; one that ends in moments never shows, so the activity card doesn't flicker.
    #[test]
    fn a_command_shows_after_a_second_and_stays_a_second_after_it_ends() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("background.json");
        let write = |commands: Value| {
            std::fs::write(&file, json!({ "engine": { "sessions": { "ses_a": { "commands": commands } } } }).to_string()).unwrap();
        };
        let listed = |settled: &mut Settled, now: u64| {
            let (commands, due) = settled.settle(read_session(&file, "ses_a").0, now);
            (commands.iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), due)
        };
        let t = 1_000_000;
        let mut settled = Settled::default();

        // Two start: neither is listed yet; the list says when the first is due.
        write(json!([{ "id": "ls", "command": "ls", "started": t }, { "id": "dev", "command": "npm run dev", "started": t + 200 }]));
        assert_eq!(listed(&mut settled, t + 50), (vec![], Some(t + SETTLE)));
        // `ls` ends at once and never shows.
        write(json!([{ "id": "dev", "command": "npm run dev", "started": t + 200 }]));
        assert_eq!(listed(&mut settled, t + 300), (vec![], Some(t + 200 + SETTLE)));
        // `dev` has run a second: listed, nothing more due.
        assert_eq!(listed(&mut settled, t + 1_300), (vec!["dev".to_owned()], None));
        // It ends: kept a second more, then gone.
        write(json!([]));
        assert_eq!(listed(&mut settled, t + 2_000), (vec!["dev".to_owned()], Some(t + 2_000 + SETTLE)));
        assert_eq!(listed(&mut settled, t + 2_500), (vec!["dev".to_owned()], Some(t + 2_000 + SETTLE)));
        assert_eq!(listed(&mut settled, t + 3_000), (vec![], None));

        // A single read lists only what has run a second.
        write(json!([{ "id": "old", "command": "make", "started": t }, { "id": "new", "command": "ls", "started": t + 4_900 }]));
        assert_eq!(listed(&mut Settled::default(), t + 5_000), (vec!["old".to_owned()], Some(t + 4_900 + SETTLE)));
    }

    #[test]
    fn the_lists_count_each_place_and_leave_out_what_ran_out() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("background.json");
        let now = 10 * AT_WORK_LIMIT;
        std::fs::write(&file, json!({
            "bridge": { "sessions": { "ses_a": { "commands": [{ "id": "shl_1", "command": "npm run dev", "started": now - 5 }], "subagents": [], "tasks": [{ "id": "t", "since": now - AT_WORK_LIMIT }] } } },
            "engine": { "sessions": { "ses_a": { "commands": [{ "id": "c2", "command": "make", "started": now - 9, "folder": "/w", "ports": [5173] }], "subagents": [{ "id": "ses_sub", "since": now - 2 }], "tasks": [] } } }
        }).to_string()).unwrap();
        assert_eq!(
            read_list(&file, now),
            json!({ "sessions": { "ses_a": { "commands": 2, "subagents": 1, "tasks": 0, "since": now - 9 } } })
        );
        let (commands, subagents) = read_session(&file, "ses_a");
        assert_eq!(
            commands,
            [
                json!({ "id": "c2", "command": "make", "title": "make", "started": now - 9, "folder": "/w", "ports": [5173] }),
                json!({ "id": "shl_1", "command": "npm run dev", "title": "npm run dev", "started": now - 5, "agents": true }),
            ]
        );
        assert_eq!(
            subagents,
            [json!({ "session": "ses_sub", "since": now - 2 })]
        );
    }

    /// A task its agent lists itself is a row under its own session, beside the commands, until it
    /// ends; a task with no row of its own (Claude Code's other work) stays only counted.
    #[test]
    fn an_agents_own_tasks_are_listed_under_their_session_until_they_end() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("background.json");
        let task = |session: &str, command: &str| json!({
            "commands": [],
            "tasks": [{ "id": "bg1", "since": 20 }],
            "processes": [{ "id": format!("task:{session}:bg1"), "command": command, "started": 20 }],
        });
        let mut a = task("ses_a", "npm run dev");
        a["commands"] = json!([{ "id": "shl_1", "command": "make", "started": 10 }]);
        let b = task("ses_b", "cargo watch");
        let c = json!({ "tasks": [{ "id": "monitor", "since": 20 }] });
        std::fs::write(&file, json!({ "bridge": { "sessions": { "ses_a": a, "ses_b": b, "ses_c": c } } }).to_string()).unwrap();
        let rows = |session: &str| read_session(&file, session).0;
        assert_eq!(rows("ses_a"), [
            json!({ "id": "shl_1", "command": "make", "title": "make", "started": 10, "agents": true }),
            json!({ "id": "task:ses_a:bg1", "command": "npm run dev", "title": "npm run dev", "started": 20, "agents": true, "grokTask": "bg1" }),
        ]);
        assert_eq!(rows("ses_b"), [json!({ "id": "task:ses_b:bg1", "command": "cargo watch", "title": "cargo watch", "started": 20, "agents": true, "grokTask": "bg1" })]);
        assert!(rows("ses_c").is_empty());
        // Counted once, though it's listed too.
        assert_eq!(read_list(&file, 30)["sessions"]["ses_a"], json!({ "commands": 1, "subagents": 0, "tasks": 1, "since": 10 }));

        // The first session's ends: its command and the other session's task stay.
        let ended = json!({ "commands": [{ "id": "shl_1", "command": "make", "started": 10 }] });
        std::fs::write(&file, json!({ "bridge": { "sessions": { "ses_a": ended, "ses_b": task("ses_b", "cargo watch") } } }).to_string()).unwrap();
        assert_eq!(rows("ses_a").len(), 1);
        assert_eq!(rows("ses_b").len(), 1);
    }
}
