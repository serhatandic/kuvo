//! Which of the files that changed during a turn its agent changed, for Undo and Edit: no agent
//! says it of all of them (a command's), so it's told by when each was changed last. While a tool
//! of the agent's ran, or of a subagent's of it, that was the agent; at any other time it was
//! someone else: the person, or another agent in the same folder.

use super::{SessionStore, TRANSCRIPT, read_agent, snapshot_notes::Note};
use kuvo_store::{files, now_ms_u64 as now, sqlite};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How far a tool's times and a file's can be apart: the box hears of a tool a moment late, and
/// some disks keep whole seconds.
const SLACK: u64 = 1000;
/// How far behind the clock a file's own time can be, on Linux.
const BEHIND: u64 = 20;
const WAITS: &str = "askWaits";

/// What a turn's end splits what changed into.
#[derive(Default)]
pub(super) struct Split {
    pub agents: Vec<String>,
    pub others: Vec<String>,
}

/// While something of the agent's ran that can change files, in milliseconds.
type Span = (u64, u64);

/// A tool waited for the person to allow it: nothing of it ran, however long that took.
#[derive(Clone, Deserialize, Serialize)]
struct Wait {
    from: u64,
    /// Not answered yet, or never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call: Option<String>,
}

/// What a tool's row says of when it ran.
struct Ran {
    call: String,
    name: String,
    created: Option<u64>,
    ran: Option<u64>,
    completed: Option<u64>,
    /// The conversation of the subagent it started.
    child: Option<String>,
}

/// Tools that change no files of their own. (A subagent's own tools are in its conversation.)
fn only_looks(name: &str) -> bool {
    crate::permissions::looks(name) || matches!(name, "webfetch" | "skill" | "sleep" | "think")
}

impl Ran {
    /// When it can have changed files, `waits` taken out.
    fn spans(&self, waits: &[Wait], end: u64) -> Vec<Span> {
        let Some(ran) = self.ran.filter(|_| !only_looks(&self.name)) else {
            return Vec::new();
        };
        // One first heard of as it ended ran since it was announced.
        let from = match (self.completed, self.created) {
            (Some(completed), Some(created)) if completed.saturating_sub(ran) < 50 => created.min(ran),
            _ => ran,
        };
        let mut spans = vec![(from.saturating_sub(SLACK), self.completed.unwrap_or(end).saturating_add(SLACK))];
        for wait in waits {
            // (An ask that doesn't say for which tool can be this one's.)
            let to = wait.to.map_or(u64::MAX, |to| to.saturating_sub(BEHIND));
            let from = match &wait.call {
                Some(call) if *call == self.call => 0,
                Some(_) => continue,
                None => wait.from,
            };
            spans = spans.into_iter()
                .flat_map(|(start, end)| [(start, end.min(from)), (start.max(to), end)])
                .filter(|(start, end)| start < end)
                .collect();
        }
        spans
    }
}

fn milliseconds(time: io::Result<SystemTime>) -> Option<u64> {
    time.ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis().try_into().ok()
}

/// When a file that changed since `since` was changed last. One gone: when something was last
/// made or removed in the folder it was in.
fn changed_at(top: &Path, path: &str, since: u64) -> Option<u64> {
    let target = top.join(path);
    let mut there = target.ancestors().take_while(|path| path.starts_with(top));
    let meta = there.find_map(|path| std::fs::symlink_metadata(path).ok())?;
    let modified = milliseconds(meta.modified());
    if modified.is_some_and(|at| at.saturating_add(SLACK) >= since) {
        return modified;
    }
    // Moved or copied there with the time it had: when it came there.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        u64::try_from(meta.ctime().saturating_mul(1000).saturating_add(meta.ctime_nsec() / 1_000_000)).ok()
    }
    #[cfg(not(unix))]
    {
        milliseconds(meta.created())
    }
}

/// The tools in the conversation in `folder`, from the first of `messages` on (all, with none).
fn tools(folder: &Path, messages: &BTreeSet<String>) -> io::Result<Vec<Ran>> {
    let db = folder.join(TRANSCRIPT);
    if !db.try_exists()? {
        // COMPAT(2027-03-11): An older release's transcript, not taken into the database yet.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        let rows: Vec<Value> = files::read_json(&folder.join("messages.json"))?.unwrap_or_default();
        let first = rows.iter().position(|row| row["id"].as_str().is_some_and(|id| messages.contains(id))).unwrap_or(0);
        return Ok(rows[first..].iter().filter_map(|row| row["content"].as_array()).flatten()
            .filter(|part| part["type"] == "tool")
            .map(|part| {
                let (words, time) = (|value: &Value| value.as_str().map(str::to_owned), &part["time"]);
                Ran {
                    call: words(&part["id"]).unwrap_or_default(),
                    name: words(&part["name"]).unwrap_or_default(),
                    created: time["created"].as_u64(),
                    ran: time["ran"].as_u64(),
                    completed: time["completed"].as_u64(),
                    child: words(&part["state"]["metadata"]["sessionID"]),
                }
            })
            .collect());
    }
    let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
    let messages = serde_json::to_string(messages)?;
    let mut statement = db.prepare(
        "SELECT json_extract(part.value, '$.id'), json_extract(part.value, '$.name'),
                json_extract(part.value, '$.time.created'), json_extract(part.value, '$.time.ran'),
                json_extract(part.value, '$.time.completed'), json_extract(part.value, '$.state.metadata.sessionID')
         FROM message, json_each(message.body, '$.content') AS part
         WHERE position >= IFNULL((SELECT MIN(position) FROM message WHERE id IN (SELECT value FROM json_each(?1))), 0)
           AND json_extract(part.value, '$.type') = 'tool'",
    ).map_err(io::Error::other)?;
    let tools = statement.query_map([messages], |row| Ok(Ran {
        call: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
        name: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        created: row.get(2)?,
        ran: row.get(3)?,
        completed: row.get(4)?,
        child: row.get(5)?,
    })).map_err(io::Error::other)?.collect::<Result<_, _>>().map_err(io::Error::other);
    tools
}

impl SessionStore {
    /// The person is asked whether `call` may go on: noted until they answered, where the turn's
    /// files are kept.
    pub(crate) async fn wait_begins(&self, session: &str, call: Option<String>) -> Option<u64> {
        let from = now();
        let wait = Wait { from, to: None, call };
        self.change_waits(session, move |waits| waits.push(wait)).await.then_some(from)
    }
    pub(crate) async fn wait_ends(&self, session: &str, from: u64, call: Option<String>) {
        self.change_waits(session, move |waits| {
            if let Some(wait) = waits.iter_mut().find(|wait| wait.from == from && wait.call == call) {
                wait.to = Some(now());
            }
        }).await;
    }
    async fn change_waits(&self, session: &str, change: impl FnOnce(&mut Vec<Wait>) + Send + 'static) -> bool {
        let noted = self.mutate_existing_with(session, move |folder| {
            let mut agent = read_agent(folder)?;
            if !super::snapshot_notes::notes(&agent).values().any(Note::is_open) {
                return Ok(false);
            }
            let mut waits = agent.get(WAITS).and_then(|waits| Vec::deserialize(waits).ok()).unwrap_or_default();
            change(&mut waits);
            agent.insert(WAITS.into(), json!(waits));
            files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            Ok(true)
        }).await;
        match noted {
            Ok(noted) => noted.unwrap_or(false),
            Err(error) => {
                eprintln!("Kuvo could not note that a tool waits in {session}: {error}");
                false
            }
        }
    }
    /// Those of a turn that's over.
    pub(super) fn forget_waits(agent: &mut serde_json::Map<String, Value>) {
        agent.remove(WAITS);
    }

    /// While tools of `session`, or of its subagents, ran that can change files, from the first
    /// of `messages` on.
    pub(super) async fn at_work(&self, session: &str, messages: BTreeSet<String>) -> io::Result<Vec<Span>> {
        let headers = self.listing().await?;
        let mut family = vec![session.to_owned()];
        let mut at = 0;
        while let Some(parent) = family.get(at).cloned() {
            for header in headers.iter().filter(|header| header.parent() == Some(parent.as_str())) {
                if !family.iter().any(|known| known == header.id()) {
                    family.push(header.id().to_owned());
                }
            }
            at += 1;
        }
        let folders: Vec<PathBuf> = family.iter().filter_map(|id| self.folder(id)).collect();
        tokio::task::spawn_blocking(move || {
            let waits: Vec<Wait> = folders.first().map(|folder| read_agent(folder)).transpose()?
                .and_then(|agent| Vec::deserialize(agent.get(WAITS)?).ok())
                .unwrap_or_default();
            let end = now();
            let mut spans = Vec::new();
            for (at, folder) in folders.iter().enumerate() {
                let messages = if at == 0 { messages.clone() } else { BTreeSet::new() };
                for tool in tools(folder, &messages)? {
                    if tool.child.as_ref().is_none_or(|child| !family.contains(child)) {
                        spans.extend(tool.spans(&waits, end));
                    }
                }
            }
            Ok(spans)
        }).await?
    }
}

/// `paths` of the repository at `top`, changed since `since`: the agent's, which were changed last
/// in one of `spans`, and everyone else's.
pub(super) async fn split(top: PathBuf, paths: Vec<String>, since: u64, spans: Vec<Span>) -> io::Result<Split> {
    Ok(tokio::task::spawn_blocking(move || {
        let (agents, others) = paths.into_iter().partition(|path| {
            changed_at(&top, path, since)
                .is_some_and(|at| spans.iter().any(|(from, to)| (*from..=*to).contains(&at)))
        });
        Split { agents, others }
    }).await?)
}

/// An Undo there already, which another goes on from.
pub(super) struct Staged {
    /// What the files it put back are now.
    pub before: String,
    /// What there was before it.
    pub now: String,
    pub files: BTreeSet<String>,
}

impl SessionStore {
    /// What Undo and Edit do with the files of the turns `turns` (in order), which are `now`: those
    /// only the agent changed go back; one that someone else changed too, during a turn, between
    /// two or since, stays as it is.
    pub(super) async fn apart(&self, directory: &Path, turns: &[&Note], now: &str, staged: Option<Staged>) -> io::Result<Split> {
        let mut agents: BTreeSet<String> = turns.iter().filter_map(|note| note.files.as_ref()).flatten().cloned().collect();
        let mut stay: BTreeSet<String> = turns.iter().flat_map(|note| &note.others).cloned().collect();
        let mut since = BTreeSet::new();
        for (at, note) in turns.iter().enumerate() {
            // COMPAT(2027-03-11): A note from before these were kept says nothing of what changed
            // since. Goes when supported upgrades, restores and rollbacks no longer need the old records.
            let (Some(after), Some(until)) = (&note.after, note.until) else { continue };
            let next = turns[at + 1..].iter().find(|next| next.before.is_some());
            match next {
                // (Read during the same turn, which ended for both at once.)
                Some(next) if next.at.is_some_and(|at| at < until) => {}
                Some(next) => since.extend(self.snapshots.changed(directory, after, next.before.as_deref().expect("a tree")).await?),
                None => match &staged {
                    None => since.extend(self.snapshots.changed(directory, after, now).await?),
                    Some(staged) => {
                        since.extend(self.snapshots.changed(directory, after, &staged.now).await?);
                        since.extend(self.snapshots.changed(directory, after, now).await?.into_iter().filter(|path| !staged.files.contains(path)));
                        since.extend(self.snapshots.changed(directory, &staged.before, now).await?.into_iter().filter(|path| staged.files.contains(path)));
                    }
                },
            }
        }
        stay.extend(agents.intersection(&since).cloned());
        agents.retain(|path| !stay.contains(path));
        Ok(Split { agents: agents.into_iter().collect(), others: stay.into_iter().collect() })
    }
}

/// The conversation is taken back to `cut`, a message read during a turn: what's left of that turn
/// ended there, as the files went back to what they were then.
pub(super) fn ends_at(notes: &mut BTreeMap<String, Note>, cut: &str) {
    let Some(Note { before: Some(before), at, until: Some(until), .. }) = notes.get(cut).cloned() else { return };
    for note in notes.values_mut().filter(|note| note.until == Some(until)) {
        note.after = Some(before.clone());
        note.until = at;
    }
}

/// What's said before Undo or Edit of the files that stay.
pub(super) fn staying(paths: &[String]) -> Option<String> {
    const NAMED: usize = 3;
    let named = paths.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>();
    Some(match (named.as_slice(), paths.len().saturating_sub(NAMED)) {
        ([], _) => return None,
        ([one], _) => format!("{one} stays as it is now: it has changes the agent didn’t make."),
        ([first @ .., last], 0) => format!("{} and {last} stay as they are now: they have changes the agent didn’t make.", first.join(", ")),
        (_, more) => format!("{} and {more} more stay as they are now: they have changes the agent didn’t make.", named.join(", ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(name: &str, created: u64, ran: u64, completed: Option<u64>) -> Ran {
        Ran { call: "call".into(), name: name.into(), created: Some(created), ran: Some(ran), completed, child: None }
    }

    #[test]
    fn a_tool_can_have_changed_files_only_while_it_ran() {
        let waits = |waits: Value| Vec::<Wait>::deserialize(waits).unwrap();
        assert_eq!(ran("shell", 10_000, 20_000, Some(30_000)).spans(&[], 0), [(19_000, 31_000)]);
        assert_eq!(ran("shell", 10_000, 20_000, None).spans(&[], 50_000), [(19_000, 51_000)], "still running");
        assert_eq!(ran("edit", 10_000, 30_000, Some(30_000)).spans(&[], 0), [(9_000, 31_000)], "heard of as it ended");
        assert!(ran("read", 10_000, 20_000, Some(30_000)).spans(&[], 0).is_empty(), "it only reads");
        let asked = waits(json!([{"from": 20_000, "to": 29_000, "call": "call"}]));
        assert_eq!(ran("shell", 10_000, 20_000, Some(30_000)).spans(&asked, 0), [(28_980, 31_000)], "waited to be allowed");
        let another = waits(json!([{"from": 20_000, "to": 29_000, "call": "another"}]));
        assert_eq!(ran("shell", 10_000, 20_000, Some(30_000)).spans(&another, 0), [(19_000, 31_000)]);
        let unknown = waits(json!([{"from": 22_000, "to": 25_000}]));
        assert_eq!(ran("shell", 10_000, 20_000, Some(30_000)).spans(&unknown, 0), [(19_000, 22_000), (24_980, 31_000)]);
        let never = waits(json!([{"from": 20_000, "call": "call"}]));
        assert!(ran("shell", 10_000, 20_000, Some(30_000)).spans(&never, 0).is_empty(), "never allowed");
    }

    // While a subagent works, only its own tools count, not the whole time its agent waits for it;
    // and only what ran from the message on.
    #[tokio::test]
    async fn a_subagents_tools_count_in_place_of_the_step_that_waits_for_it() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().join("agents/sessions"));
        let folder = |id: &str, parent: Option<&str>| {
            let folder = home.path().join("agents/sessions").join(id);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("session.json"), json!({"id": id, "parentID": parent, "location": {"directory": home.path()},
                "time": {"created": 1, "updated": 1}}).to_string()).unwrap();
            folder
        };
        let step = |id: &str, tools: Value| json!({"type": "assistant", "id": id, "time": {"created": 1}, "content": tools});
        let tool = |name: &str, ran: u64, completed: u64, child: Value| json!({"type": "tool", "id": name, "name": name,
            "state": {"status": "completed", "metadata": {"sessionID": child}}, "time": {"created": ran, "ran": ran, "completed": completed}});
        let rows = vec![
            step("before", json!([tool("shell", 2_000, 3_000, Value::Null)])),
            json!({"type": "user", "id": "msg_here", "text": "Go", "time": {"created": 9_000}}),
            step("after", json!([tool("subagent", 10_000, 90_000, json!("ses_child")), tool("subagent", 91_000, 95_000, json!("ses_unknown"))])),
        ];
        let parent = folder("ses_parent", None);
        folder("ses_child", Some("ses_parent"));
        assert!(store.write_messages("ses_child", vec![step("own", json!([tool("edit", 20_000, 21_000, Value::Null)]))]).await.unwrap());
        // (As an older release kept it, and in the database.)
        std::fs::write(parent.join("messages.json"), json!(rows).to_string()).unwrap();
        let mut spans = store.at_work("ses_parent", BTreeSet::from(["msg_here".into()])).await.unwrap();
        spans.sort_unstable();
        assert_eq!(spans, [(19_000, 22_000), (90_000, 96_000)]);
        std::fs::remove_file(parent.join("messages.json")).unwrap();
        assert!(store.write_messages("ses_parent", rows).await.unwrap());
        let mut spans = store.at_work("ses_parent", BTreeSet::from(["msg_here".into()])).await.unwrap();
        spans.sort_unstable();
        assert_eq!(spans, [(19_000, 22_000), (90_000, 96_000)]);
    }

    #[test]
    fn the_files_that_stay_are_named_up_to_three() {
        let words = |names: &[&str]| staying(&names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>());
        assert_eq!(words(&[]), None);
        assert_eq!(words(&["a"]).unwrap(), "a stays as it is now: it has changes the agent didn’t make.");
        assert_eq!(words(&["a", "b", "c"]).unwrap(), "a, b and c stay as they are now: they have changes the agent didn’t make.");
        assert_eq!(words(&["a", "b", "c", "d", "e"]).unwrap(), "a, b, c and 2 more stay as they are now: they have changes the agent didn’t make.");
    }
}
