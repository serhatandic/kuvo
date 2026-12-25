//! A bot's work, as every client shows it (`GET kuvo/work?bot=<id>`): its sessions and where each
//! stands, the asks it answered for them, what it started today and the limits you set, read from
//! the session list as it keeps each session's work beside its row.

use std::{collections::HashMap, path::Path};

use serde_json::{Value, json};

use super::Work;
use crate::bots::{here::BotHere, list::limits_from};

fn read(file: &Path) -> Value {
    kuvo_store::files::text_of(file)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn num(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

impl Work {
    /// The midnight that starts today, in your time zone.
    fn midnight(&self) -> f64 {
        let zone = self
            .setup
            .time_zone()
            .and_then(|(zone, _)| jiff::tz::TimeZone::get(&zone).ok());
        // Use the full timestamp in the selected calendar zone.
        let today =
            jiff::Timestamp::now().to_zoned(zone.unwrap_or_else(jiff::tz::TimeZone::system));
        today
            .start_of_day()
            .map_or(0.0, |start| start.timestamp().as_millisecond() as f64)
    }

    /// What each session waiting on you asks, in a few words: the first asked.
    fn open_asks(&self) -> HashMap<String, String> {
        let kept = read(&self.home.join("run/glance/asks.json"));
        let mut asks: Vec<&Value> = kept["asks"]
            .as_object()
            .into_iter()
            .flat_map(|asks| asks.values())
            .collect();
        asks.sort_by(|a, b| num(&a["at"]).total_cmp(&num(&b["at"])));
        let mut first = HashMap::new();
        for ask in asks
            .into_iter()
            .filter(|ask| ask["at"].is_number() && ask["asks"]["kind"].is_string())
        {
            if let (Some(session), Some(summary)) =
                (ask["session"].as_str(), ask["asks"]["summary"].as_str())
            {
                first
                    .entry(session.to_owned())
                    .or_insert_with(|| summary.to_owned());
            }
        }
        first
    }

    /// `kuvo/work?bot=`: its work, or a status and why not.
    pub fn bot_work(&self, bot: &str) -> Result<Value, (u16, String)> {
        if bot.is_empty() {
            return Err((400, "Name the bot: kuvo/work?bot=<id>.".into()));
        }
        let here =
            BotHere::read(&self.bots, bot).ok_or((404, "There's no such bot here.".to_owned()))?;
        let catalog = self.sessions.catalog();
        let activity =
            self.peers
                .view()
                .activity(Some(&here.session), Some(bot), false, self.peers.now());
        let activity = serde_json::to_value(&activity).unwrap_or_default();
        let state = |id: &str| {
            list(&activity["sessions"])
                .find(|row| row["session"] == id)
                .map(|row| row["state"].clone())
        };
        // (Only the bot's work's rows, as the list keeps them.)
        let rows = Value::Object(
            catalog
                .work_by_bot(bot)
                .iter()
                .filter_map(|id| Some((id.clone(), catalog.row(id)?.record())))
                .collect(),
        );
        let rows = &rows;
        let mut ids: Vec<&str> = catalog
            .work_by_bot(bot)
            .iter()
            .map(String::as_str)
            .filter(|id| *id != here.session && rows[*id].is_object())
            .collect();
        ids.sort_by(|a, b| {
            num(&rows[*b]["facts"]["created"])
                .total_cmp(&num(&rows[*a]["facts"]["created"]))
                .then(b.cmp(a))
        });
        let (asks, stopped, midnight) = (
            self.open_asks(),
            read(&self.records.folder().join("stopped.json")),
            self.midnight(),
        );
        let (mut sessions, mut answered, mut recent, mut ended) = (Vec::new(), Vec::new(), 0, 0);
        let mut today =
            json!({"started": 0, "answered": 0, "working": activity["working"], "tokens": 0});
        let mut cost = 0.0;
        for id in &ids {
            let (facts, work) = (&rows[*id]["facts"], &rows[*id]["work"]);
            if num(&facts["created"]) >= midnight {
                today["started"] = json!(num(&today["started"]) as u64 + 1);
                today["tokens"] = json!(num(&today["tokens"]) as u64 + num(&work["tokens"]) as u64);
                cost += num(&work["cost"]);
            }
            for answer in list(&work["answered"]) {
                if num(&answer["at"]) >= midnight {
                    today["answered"] = json!(num(&today["answered"]) as u64 + 1);
                }
                let mut answer = answer.clone();
                answer["session"] = json!(id);
                answered.push(answer);
            }
            let state = state(id);
            if state.is_none() {
                if ended_state(work, &facts["unread"], &stopped[*id]) != "idle" {
                    ended += 1;
                }
                recent += 1;
                if recent > 60 {
                    continue;
                }
            }
            let project = rows[*id]["facts"]["project"]
                .as_str()
                .or(facts["directory"].as_str())
                .unwrap_or_default();
            let mut row = work_row(
                id,
                facts,
                work,
                catalog.project_name(project),
            );
            if let Some(provider) = rows[*id]["provider"].as_str() {
                if let Some(provider) = kuvo_engine::session_provider::resolve_session_provider(Some(provider), None, None) {
                    row["provider"] = json!(provider);
                }
            }
            row["state"] = match &state {
                Some(state) => state.clone(),
                None => json!(ended_state(work, &facts["unread"], &stopped[*id])),
            };
            if state.as_ref().is_some_and(|state| state == "asking") {
                row["asks"] = json!(asks.get(*id).map_or(kuvo_protocol::display_words::WAITING_ON_YOU, String::as_str));
            }
            sessions.push(row);
        }
        for row in
            list(&activity["sessions"]).filter(|row| !ids.iter().any(|id| row["session"] == *id))
        {
            // (What Activity alone says of one, as since when it's at work, isn't in these rows.)
            let mut row = json!({ "session": row["session"], "title": row["title"], "state": row["state"], "provider": row["provider"] });
            if row["provider"].is_null() {
                row.as_object_mut().expect("a row").remove("provider");
            }
            row["folder"] = json!(
                catalog
                    .row(row["session"].as_str().unwrap_or_default())
                    .map_or("", |listed| listed.directory())
            );
            for (key, value) in [
                ("startedBy", json!("")),
                ("depth", json!(1)),
                ("started", json!(0)),
                ("tokens", json!(0)),
            ] {
                row[key] = value;
            }
            sessions.push(row);
        }
        if cost > 0.0 {
            today["cost"] = json!(cost);
        }
        answered.sort_by(|a, b| num(&b["at"]).total_cmp(&num(&a["at"])));
        answered.truncate(100);
        let projects = kuvo_store::projects::ProjectList::<Value>::read(&self.home.join("box/projects.json"))
            .inspect_err(|error| eprintln!("{error}")).ok().flatten().unwrap_or_default();
        let limits = here
            .described
            .get("work")
            .and_then(|work| limits_from(work.get("limits")));
        Ok(json!({
            "bot": bot, "activity": activity, "sessions": sessions, "ended": ended, "today": today, "answered": answered,
            "limits": limits,
            "asks": self.asks().into_iter().filter(|ask| ask["bot"] == bot).collect::<Vec<_>>(),
            "projects": projects.projects.iter().filter(|each| each["removed"] != true && each["madeBy"]["bot"] == bot).collect::<Vec<_>>(),
        }))
    }
}

/// Where a session that's no longer at work ended up: stopped where you stopped it after its last
/// turn ended (`stopped`, from `stopped.json`), else as its work says. `unread`: that fact of it.
fn ended_state(work: &Value, unread: &Value, stopped: &Value) -> &'static str {
    if stopped.is_number() && num(ended(work, unread)) < num(stopped) {
        "stopped"
    } else {
        finished(work, unread)
    }
}

/// How many of a bot's ended sessions its conversation's Activity lists at once: the rest are
/// read as they're scrolled to (`kuvo/work/background/<session>/finished`).
pub const FINISHED_PAGE: usize = 60;

/// Which of a bot's ended sessions are read: the latest, or those older than one.
#[derive(Clone, Debug, Default)]
pub struct Older {
    /// When the last one read ended (ms), and its id: those after it in the list.
    pub before: Option<(u64, String)>,
    /// Words in their titles, lowercase.
    pub find: Option<String>,
}

/// A bot's sessions that ended: some of them as rows, and what's so of all of them.
#[derive(Clone, Debug, Default)]
pub struct Finished {
    pub rows: Vec<Value>,
    /// There are more of those asked for after these.
    pub more: bool,
    /// How many ended, whatever `rows` has.
    pub all: usize,
    /// How many of them failed since you last looked, at them or at the bot.
    pub failed: usize,
    /// How many ended since you last looked at the bot, without those that failed.
    pub since: usize,
    /// When the last of them ended (ms).
    pub last: Option<f64>,
}

/// One that ended, before its row is read whole.
struct Ended<'a> {
    id: &'a str,
    title: &'a str,
    state: &'static str,
    /// Nobody has looked at it since it ended, nor at its bot.
    unseen: bool,
    /// It ended since you last looked at its bot.
    since: bool,
    at: f64,
}

impl Ended<'_> {
    fn failed_unseen(&self) -> bool {
        self.unseen && self.state == "failed"
    }
}

/// `ended` counted whole, and those `older` asks for, the last to end first, cut to a page
/// (each row still to be read, by its place in `ended`).
fn page<'a>(mut ended: Vec<Ended<'a>>, older: &Older) -> (Finished, Vec<Ended<'a>>) {
    let mut found = Finished {
        all: ended.len(),
        failed: ended.iter().filter(|one| one.failed_unseen()).count(),
        since: ended.iter().filter(|one| one.since && !one.failed_unseen()).count(),
        last: ended.iter().map(|one| one.at).filter(|at| *at > 0.0).max_by(f64::total_cmp),
        ..Finished::default()
    };
    ended.retain(|one| {
        older.before.as_ref().is_none_or(|(at, id)| (one.at as u64, one.id) < (*at, id.as_str()))
            && older.find.as_ref().is_none_or(|words| one.title.to_lowercase().contains(words))
    });
    ended.sort_unstable_by(|a, b| (b.at as u64, b.id).cmp(&(a.at as u64, a.id)));
    found.more = ended.len() > FINISHED_PAGE;
    let rest = ended.split_off(ended.len().min(FINISHED_PAGE));
    // (One that failed is said from the start, however long ago it was.)
    if older.before.is_none() && older.find.is_none() {
        ended.splice(0..0, rest.into_iter().filter(|one| one.failed_unseen()).take(FINISHED_PAGE));
    }
    (found, ended)
}

/// A bot's sessions that ended (finished, failed or stopped), the last to end first, as its
/// conversation's Activity lists them (`finished` in `kuvo/work/background/<session>`, #5196):
/// each as `kuvo/work?bot=` lists it, with the `group` of the list it's in (`failed`, `new`:
/// since you last looked at the bot, or `earlier`). Its conversation (`conversation`) and those still at work
/// (`at_work`) aren't among them. `run` is the box's `run` folder. All are counted from what the
/// list has in memory: only the rows given are read whole.
pub fn finished_sessions(
    catalog: &kuvo_engine::SessionCatalog,
    run: &Path,
    bot: &str,
    conversation: &str,
    at_work: impl Fn(&str) -> bool,
    older: &Older,
) -> Finished {
    let stopped = read(&run.join("work/stopped.json"));
    // (One you never came to has nothing that's new since.)
    let looked = crate::bots::seen::before_visit(run, bot).map_or(f64::INFINITY, |at| at as f64);
    let ended = catalog
        .work_by_bot(bot)
        .iter()
        .filter(|id| *id != conversation && !at_work(id))
        .filter_map(|id| {
            let row = catalog.row(id)?;
            let (work, unread) = (row.work().unwrap_or(&Value::Null), row.fact("unread"));
            let known = unread.unwrap_or(&Value::Null);
            let state = ended_state(work, known, &stopped[id.as_str()]);
            // (The idle time goes once the session is looked at: it last changed when it ended.)
            let at = Some(num(ended(work, known))).filter(|at| *at > 0.0).unwrap_or(row.updated() as f64);
            // (The catalog keeps the unread timestamp only until the session is viewed.)
            (state != "idle").then(|| Ended { id, title: row.title().unwrap_or("New Session"), state, unseen: unread.is_some() || at > looked, since: at > looked, at })
        })
        .collect();
    let (mut found, cut) = page(ended, older);
    found.rows = cut
        .into_iter()
        .filter_map(|one| {
            let record = catalog.row(one.id)?.record();
            let (facts, work) = (&record["facts"], &record["work"]);
            let project = facts["project"].as_str().or(facts["directory"].as_str()).unwrap_or_default();
            let mut row = work_row(one.id, facts, work, catalog.project_name(project));
            if let Some(provider) = record["provider"].as_str()
                .and_then(|provider| kuvo_engine::session_provider::resolve_session_provider(Some(provider), None, None))
            {
                row["provider"] = json!(provider);
            }
            if one.state == "failed" && !one.unseen {
                row["acknowledged"] = json!(true);
            }
            row["state"] = json!(one.state);
            row["group"] = json!(match one.state {
                _ if one.failed_unseen() => "failed",
                _ if one.since => "new",
                _ => "earlier",
            });
            if one.at > 0.0 {
                row["ended"] = json!(one.at);
            }
            Some(row)
        })
        .collect();
    found
}

/// When its last turn ended.
fn ended<'a>(work: &'a Value, unread: &'a Value) -> &'a Value {
    if work["idle"].is_null() {
        unread
    } else {
        &work["idle"]
    }
}

/// Where a session's last turn ended up, as its work says.
fn finished(work: &Value, unread: &Value) -> &'static str {
    let ended = ended(work, unread);
    match work["outcome"].as_str() {
        Some("failed") => "failed",
        Some("interrupted") => "stopped",
        Some("succeeded") => "finished",
        _ if num(ended) != 0.0 => "finished",
        _ => "idle",
    }
}

/// One of a bot's sessions as its work lists it (its state is the caller's).
fn work_row(id: &str, facts: &Value, work: &Value, project_name: Option<&str>) -> Value {
    let directory = facts["directory"].as_str().unwrap_or_default();
    let line = facts["line"].as_array();
    let mut row = json!({
        "session": id,
        "title": facts["title"].as_str().filter(|title| !title.is_empty()).unwrap_or("New Session"),
        "folder": directory,
        "startedBy": work["starter"].as_str().or_else(|| line?.last()?.as_str()).unwrap_or_default(),
        "depth": work["depth"].as_u64().or_else(|| Some(line?.len() as u64)).unwrap_or(1),
        "started": facts["created"],
        "tokens": num(&work["tokens"]) as u64,
    });
    let project = project_name
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let path = Path::new(facts["project"].as_str().unwrap_or(directory));
            Some(path.file_name()?.to_string_lossy().into_owned())
        });
    if let Some(project) = project.filter(|_| facts["kind"] != "chat") {
        row["project"] = json!(project);
    }
    if let Some(provider) = kuvo_engine::session_provider::work_provider(work) {
        row["provider"] = json!(provider);
    }
    for key in ["model", "mode", "cost"] {
        if !work[key].is_null() && work[key] != 0 {
            row[key] = work[key].clone();
        }
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `count` sessions, the first the oldest; every tenth failed unseen, and the oldest ended last.
    fn ended(ids: &[String]) -> Vec<Ended<'_>> {
        ids.iter().enumerate().map(|(at, id)| Ended {
            id, title: if at % 7 == 0 { "Check the Cart" } else { "Other" },
            state: if at % 10 == 0 { "failed" } else { "finished" }, unseen: true, since: true, at: if at == 0 { 9e9 } else { 1e9 + (at / 2) as f64 },
        }).collect()
    }

    fn ids(count: usize) -> Vec<String> {
        (0..count).map(|at| format!("ses_{at:05}")).collect()
    }

    /// Every page after the one before, to the end.
    fn walk(ids: &[String], find: Option<&str>) -> (Vec<String>, Vec<usize>) {
        let (mut all, mut pages, mut older) = (Vec::new(), Vec::new(), Older { before: None, find: find.map(str::to_owned) });
        loop {
            let (found, cut) = page(ended(ids), &older);
            assert_eq!(found.all, ids.len(), "the number is of all of them, on every page");
            // (Failed ones from further back are over the first page, and in their place too.)
            let cut = &cut[cut.len().saturating_sub(FINISHED_PAGE)..];
            pages.push(cut.len());
            older.before = cut.last().map(|last| (last.at as u64, last.id.to_owned()));
            all.extend(cut.iter().map(|one| one.id.to_owned()));
            if !found.more { return (all, pages); }
        }
    }

    #[test]
    fn a_bots_ended_sessions_are_all_counted_and_all_reached_a_page_at_a_time() {
        for count in [0, 1, FINISHED_PAGE, 61, 2_345] {
            let ids = ids(count);
            let (found, cut) = page(ended(&ids), &Older::default());
            let failed = cut.iter().filter(|one| one.state == "failed").count();
            assert_eq!((found.all, found.more), (count, count > FINISHED_PAGE));
            assert!(failed == count.div_ceil(10) || failed > FINISHED_PAGE, "those that failed are there from the start: {failed}");
            assert_eq!(found.since, count - count.div_ceil(10));
            assert_eq!(found.failed, count.div_ceil(10), "one that failed is said however old it is");
            assert_eq!(found.last, (count > 0).then_some(9e9), "an old one that ended last is the last");
            let mut newest_first = ids.clone();
            newest_first[count.min(1)..].reverse();
            assert_eq!(walk(&ids, None).0, newest_first, "{count}: each once, the last to end first, ones that ended together too");
        }
    }

    #[test]
    fn a_search_reads_only_what_its_words_are_in_however_old() {
        let ids = ids(2_345);
        let (found, pages) = walk(&ids, Some("cart"));
        assert_eq!((found.len(), found.last().unwrap().as_str(), pages.len()), (335, "ses_00007", 6));
    }
}
