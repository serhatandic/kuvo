//! A conversation's to-do list as clients draw it (PROTOCOL.md, "A conversation's to-do list"):
//! every agent's to-do tool, and Kuvo's own, folded into one shape (`kuvo_store::todos`), with
//! the words for the dock over the composer, the sidebar's line and the row it folds to in the
//! transcript. Read from the conversation's kept steps each time it's asked for, so a box restart,
//! another computer, or a client that wasn't watching all read the same list.

use serde::Serialize;
use serde_json::{Value, json};

use kuvo_store::todos::{Change, Fold, State};

/// The most rows the dock draws; the rest are counted ("… +2 more").
pub const MOST: usize = 5;
/// Where the box keeps the list the dock's × put away (`metadata.kuvo`).
pub const DISMISSED: &str = "planDismissed";

/// One item, as drawn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Item {
    pub title: String,
    /// What it says while under way; its title where the agent says nothing else.
    pub active: String,
    pub state: State,
    /// Drawn as pending, with `Plan::blocked` after it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
}

/// Where the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shows {
    /// Over the composer, changing in place.
    Dock,
    /// Folded into one row in the transcript, after the message `at` (all done; put away; or a
    /// later turn did some work and ended without bringing it up to date).
    Row,
}

/// The list, with every word a client draws of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Plan {
    /// This list as it stands: what the dock's × names to put it away.
    pub id: String,
    pub items: Vec<Item>,
    pub done: usize,
    pub total: usize,
    pub shows: Shows,
    /// All its items are done.
    pub ended: bool,
    /// Its turn has ended with items open: the dock offers a quiet × to put it away.
    pub stale: bool,
    /// The dock's header: "3 of 5 · Running tests" while it runs (its first item under way, "(+1)"
    /// for each other), "3 of 5 done" while it doesn't, "5 of 5" when every item is done.
    pub title: String,
    /// How far it is, as the sidebar's row says it beside the title ("3/5").
    pub short: String,
    /// What it's doing too, as the sidebar says it under the pointer ("3/5 · Running tests").
    pub line: String,
    /// COMPAT (beta.61): no current app reads `count`, `name`, `from`, `to` or `more`;
    /// beta.61's app requires them to deserialize `Plan`, so the box keeps sending all five.
    pub count: String,
    pub from: usize,
    pub to: usize,
    pub more: Option<String>,
    /// What follows a blocked item's words.
    #[serde(rename = "blockedWord")]
    pub blocked_word: String,
    /// The message it last changed in: its transcript row goes after it.
    pub at: String,
    /// The transcript row's words ("Plan · 5 of 5 done").
    pub row: String,
    /// COMPAT (beta.61): kept for beta.61's app (see `count` above).
    pub name: String,
    /// The dock's ×, said on it.
    pub dismiss: String,
    /// The lists before this one in the conversation, oldest first, each folded into its own row
    /// after the message it last changed in (`shows: row`; never drawn in the dock).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<Plan>,
}

/// What else decides how it's drawn: whether a turn is under way and not waiting on you, and the
/// list the dock's × put away.
pub struct Now<'a> {
    pub working: bool,
    pub running: bool,
    pub dismissed: Option<&'a str>,
}

/// The list the kept `rows` (the agent's, oldest first, each with its place) leave, with `ends`,
/// the places its turns ended, `worked`, the places of the agent's rows with a tool step, and the
/// lists before it; none where they hold no list.
pub fn plan(rows: &[(i64, Value)], ends: &[i64], worked: &[i64], now: &Now<'_>) -> Option<Plan> {
    let mut fold = Fold::default();
    let mut last: Option<(i64, &str, &str)> = None;
    let mut earlier = Vec::new();
    for (position, row) in rows.iter().filter(|(_, row)| row["type"] == "assistant") {
        for step in row["content"].as_array().into_iter().flatten().filter(|step| step["type"] == "tool") {
            let name = step["name"].as_str().unwrap_or_default();
            let before = fold.clone();
            let change = fold.take(name, &step["state"]);
            // (A new list: the one before keeps its own row, where it last changed.)
            if change == Change::Began
                && let Some(last) = last
                && let Some(was) = list(&before, last, ends, worked, None)
            {
                earlier.push(was);
            }
            if change != Change::None {
                last = Some((*position, row["id"].as_str().unwrap_or_default(), step["id"].as_str().unwrap_or_default()));
            }
        }
    }
    let mut plan = list(&fold, last?, ends, worked, Some(now))?;
    plan.earlier = earlier;
    Some(plan)
}

/// One list as drawn: `fold`, last changed at `changed` (its place, message and step); `now`, how
/// the conversation stands, for the list it's at (none: one before it, folded into its row).
fn list(fold: &Fold, (changed, at, step): (i64, &str, &str), ends: &[i64], worked: &[i64], now: Option<&Now<'_>>) -> Option<Plan> {
    let working = now.is_some_and(|now| now.working);
    let items: Vec<Item> = fold
        .items()
        .into_iter()
        .map(|item| Item {
            active: item.active.unwrap_or_else(|| item.title.clone()),
            title: item.title,
            // (No spinner is left spinning once the turn stops, errs or asks you something.)
            state: if item.state == State::InProgress && !working { State::Pending } else { item.state },
            blocked: item.blocked,
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    let total = items.len();
    let done = items.iter().filter(|item| item.state == State::Done).count();
    let ended = done == total;
    let id = format!("{at}/{step}");
    // A later turn that did any work (a tool step) and ended without bringing it up to date has
    // left it behind: it folds as that turn ends. One that only answered in words leaves it. (Its
    // own turn ends first; a message read while a turn went on is no turn of its own.)
    let after: Vec<i64> = ends.iter().copied().filter(|end| *end > changed).collect();
    let left = after.windows(2).any(|turn| worked.iter().any(|at| *at > turn[0] && *at < turn[1]));
    let put_away = now.is_some_and(|now| now.dismissed == Some(id.as_str()));
    let shows = if now.is_none() || ended || left || put_away { Shows::Row } else { Shows::Dock };
    let under_way: Vec<&Item> = items.iter().filter(|item| item.state == State::InProgress).collect();
    let doing = under_way.first().map(|first| match under_way.len() {
        1 => first.active.clone(),
        n => format!("{} (+{})", first.active, n - 1),
    });
    let title = match (&doing, ended) {
        (_, true) => format!("{done} of {total}"),
        (Some(doing), false) => format!("{done} of {total} · {doing}"),
        (None, false) if working => format!("{done} of {total}"),
        (None, false) => format!("{done} of {total} done"),
    };
    let short = format!("{done}/{total}");
    let line = match &doing {
        Some(doing) => format!("{short} · {doing}"),
        None => short.clone(),
    };
    let first_open = items.iter().position(|item| item.state != State::Done).unwrap_or(0);
    let from = first_open.saturating_sub(1).min(total.saturating_sub(MOST));
    let to = (from + MOST).min(total);
    let hidden = total - (to - from);
    Some(Plan {
        id,
        done,
        total,
        shows,
        ended,
        stale: shows == Shows::Dock && now.is_some_and(|now| !now.running) && !ended,
        title,
        short,
        line,
        count: format!("{done} of {total}"),
        from,
        to,
        more: (hidden > 0).then(|| format!("… +{hidden} more")),
        blocked_word: "(blocked)".into(),
        at: at.to_owned(),
        row: format!("Plan · {done} of {total} done"),
        name: "Plan".into(),
        dismiss: "Put the list away".into(),
        earlier: Vec::new(),
        items,
    })
}

impl Plan {
    /// The messages its lists' rows go after in the transcript: each list before it, and it once
    /// it's folded too (a client draws them there; the box ends a group of steps there).
    pub fn rows_after(&self) -> impl Iterator<Item = &str> {
        let own = (self.shows == Shows::Row).then_some(self.at.as_str());
        self.earlier.iter().map(|list| list.at.as_str()).chain(own)
    }
}

impl crate::Engine {
    /// The conversation's to-do list, as clients draw it; none where it has none (or isn't kept
    /// by the coding agents here).
    pub async fn plan(&self, session: &str) -> Option<Plan> {
        let source = self.agent_source()?;
        let (rows, ends, worked) = source.todo_rows(session).await.ok()??;
        if rows.is_empty() {
            return None;
        }
        let running = source.running_changes().is_some_and(|running| running.borrow().contains(session));
        let asking = source.waiting().is_some_and(|waiting| waiting.borrow().iter().any(|ask| ask.session == session));
        let header = source.session(session).await.ok().flatten();
        let dismissed = header.as_ref().and_then(|header| header.get("metadata")?.get("kuvo")?.get(DISMISSED)?.as_str());
        plan(&rows, &ends, &worked, &Now { working: running && !asking, running, dismissed })
    }

    /// Puts away the list `id` (the dock's ×): it folds to its row in the transcript. Whether it was
    /// that list still, with items open and its turn ended.
    pub async fn dismiss_plan(&self, session: &str, id: &str) -> Result<bool, kuvo_server::Refusal> {
        let Some(plan) = self.plan(session).await else { return Ok(false) };
        if plan.id != id || !plan.stale {
            return Ok(false);
        }
        let Some(engine) = self.bot_engine() else { return Ok(false) };
        let id = id.to_owned();
        engine
            .rewrite(session, move |_| {
                Some(crate::NoteEdits { kuvo: [(DISMISSED.into(), Some(json!(id)))].into(), ..Default::default() })
            })
            .await?;
        if let Some(source) = self.agent_source() {
            source.plan_changed(session);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(id: &str, name: &str, input: Value) -> Value {
        json!({"type": "tool", "id": id, "name": name, "state": {"status": "completed", "input": input}})
    }

    fn turn(id: &str, steps: Vec<Value>) -> (i64, Value) {
        (1, json!({"type": "assistant", "id": id, "content": steps}))
    }

    fn five(under_way: &[usize], done: usize) -> Value {
        let todos: Vec<Value> = (0..5)
            .map(|n| {
                let status = if n < done { "completed" } else if under_way.contains(&n) { "in_progress" } else { "pending" };
                json!({"content": format!("Step {n}"), "activeForm": format!("Doing step {n}"), "status": status})
            })
            .collect();
        json!({"todos": todos})
    }

    const WORKING: Now<'static> = Now { working: true, running: true, dismissed: None };

    #[test]
    fn a_running_list_says_how_far_it_is_and_what_it_does() {
        let plan = plan(&[turn("msg_1", vec![step("call_1", "todowrite", five(&[3], 3))])], &[], &[], &WORKING).unwrap();
        assert_eq!((plan.title.as_str(), plan.short.as_str(), plan.line.as_str(), plan.count.as_str()), ("3 of 5 · Doing step 3", "3/5", "3/5 · Doing step 3", "3 of 5"));
        assert_eq!((plan.shows, plan.stale, plan.more.as_deref()), (Shows::Dock, false, None));
        assert_eq!((plan.at.as_str(), plan.id.as_str()), ("msg_1", "msg_1/call_1"));
        let two = super::plan(&[turn("msg_1", vec![step("call_1", "todowrite", five(&[3, 4], 3))])], &[], &[], &WORKING).unwrap();
        assert_eq!(two.title, "3 of 5 · Doing step 3 (+1)");
    }

    #[test]
    fn a_stopped_turn_leaves_nothing_under_way_and_offers_to_put_it_away() {
        let stopped = Now { working: false, running: false, dismissed: None };
        let plan = plan(&[turn("msg_1", vec![step("call_1", "todowrite", five(&[3], 3))])], &[2], &[], &stopped).unwrap();
        assert!(plan.items.iter().all(|item| item.state != State::InProgress));
        assert_eq!((plan.title.as_str(), plan.shows, plan.stale), ("3 of 5 done", Shows::Dock, true));
        let asking = Now { working: false, running: true, dismissed: None };
        let plan = super::plan(&[turn("msg_1", vec![step("call_1", "todowrite", five(&[3], 3))])], &[], &[], &asking).unwrap();
        assert!(plan.items.iter().all(|item| item.state != State::InProgress));
        assert!(!plan.stale);
    }

    #[test]
    fn a_list_all_done_or_left_behind_folds_to_its_row() {
        let rows = [turn("msg_1", vec![step("call_1", "todowrite", five(&[], 5))])];
        let plan = plan(&rows, &[], &[], &WORKING).unwrap();
        assert_eq!((plan.shows, plan.title.as_str(), plan.row.as_str()), (Shows::Row, "5 of 5", "Plan · 5 of 5 done"));
        let open = [turn("msg_1", vec![step("call_1", "todowrite", five(&[], 4))])];
        let idle = Now { working: false, running: false, dismissed: None };
        // Its own turn ended (1 at 2), and a message read mid-turn made no turn of its own: docked, with ×.
        let own = super::plan(&open, &[2], &[], &idle).unwrap();
        assert_eq!((own.shows, own.stale), (Shows::Dock, true));
        // The next turn runs: still docked, nothing to put away while it might bring it up to date.
        let next = super::plan(&open, &[2], &[], &Now { working: true, running: true, dismissed: None }).unwrap();
        assert_eq!((next.shows, next.stale), (Shows::Dock, false));
        // The next turn did some work (a tool step at 4) and ended without touching it: folded as
        // it ended.
        let left = super::plan(&open, &[2, 5], &[4], &idle).unwrap();
        assert_eq!((left.shows, left.row.as_str()), (Shows::Row, "Plan · 4 of 5 done"));
        // One that only answered in words leaves it, however many there are (#5683); a tool step
        // in the list's own turn, before its end, isn't a later turn's.
        assert_eq!(super::plan(&open, &[2, 5, 8], &[1], &idle).unwrap().shows, Shows::Dock);
        // Two turns of words, then one that worked: folded at that one's end.
        assert_eq!(super::plan(&open, &[2, 5, 8], &[7], &idle).unwrap().shows, Shows::Row);
        // A turn end before the list last changed doesn't count.
        assert_eq!(super::plan(&open, &[0, 2], &[], &idle).unwrap().shows, Shows::Dock);
        let put_away = Now { working: false, running: false, dismissed: Some("msg_1/call_1") };
        assert_eq!(super::plan(&open, &[2], &[], &put_away).unwrap().shows, Shows::Row);
    }

    #[test]
    fn a_long_list_draws_five_rows_from_the_first_open_and_counts_the_rest() {
        let todos: Vec<Value> = (0..7).map(|n| json!({"content": format!("Step {n}"), "status": if n == 0 { "in_progress" } else { "pending" }})).collect();
        let plan = plan(&[turn("msg_1", vec![step("call_1", "todowrite", json!({"todos": todos}))])], &[], &[], &WORKING).unwrap();
        assert_eq!((plan.from, plan.to, plan.more.as_deref()), (0, 5, Some("… +2 more")));
        assert_eq!(plan.items[0].active, "Step 0");
    }

    /// Each agent's recorded to-do calls (`box/test/fixtures/todos/agents.json`).
    fn agents() -> Vec<Value> {
        let fixtures: Value = serde_json::from_str(include_str!("../../../test/fixtures/todos/agents.json")).unwrap();
        fixtures["agents"].as_array().unwrap().clone()
    }

    #[test]
    fn every_agents_to_do_tool_maps_into_the_one_shape() {
        for agent in agents() {
            let steps: Vec<Value> = agent["steps"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(n, step)| json!({"type": "tool", "id": format!("call_{n}"), "name": step["name"], "state": step["state"]}))
                .collect();
            let plan = plan(&[turn("msg_1", steps)], &[], &[], &WORKING).unwrap_or_else(|| panic!("{}: no list", agent["agent"]));
            let got: Vec<Value> = plan.items.iter().map(|item| json!([item.title, item.active, item.state, item.blocked])).collect();
            assert_eq!(Value::Array(got), agent["expect"], "{}", agent["agent"]);
        }
    }

    #[tokio::test]
    async fn the_transcript_shows_no_to_do_steps_of_any_agent() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        for agent in agents() {
            let mut steps: Vec<Value> = agent["steps"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(n, step)| json!({"type": "tool", "id": format!("call_{n}"), "name": step["name"], "state": step["state"]}))
                .collect();
            steps.insert(0, json!({"type": "text", "text": "On it."}));
            steps.push(json!({"type": "tool", "id": "call_read", "name": "read", "state": {"status": "completed", "input": {"path": "/a.rs"}}}));
            let rows = engine.shown_rows("ses_plan", vec![turn("msg_1", steps).1]).await;
            let shown: Vec<&str> = rows[0]["content"].as_array().unwrap().iter().map(|step| step["name"].as_str().unwrap_or("words")).collect();
            assert_eq!(shown, ["words", "read"], "{}", agent["agent"]);
        }
    }

    /// The coding agents' kept rows of one conversation, as `crate::plan` reads them.
    struct Kept(Vec<(i64, Value)>);

    impl crate::AgentSessionSource for Kept {
        fn inventory(&self) -> crate::AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn todo_rows<'a>(&'a self, _: &'a str) -> crate::AgentCall<'a, Option<(Vec<(i64, Value)>, Vec<i64>, Vec<i64>)>> {
            let rows = self.0.clone();
            Box::pin(async move { Ok(Some((rows, Vec::new(), Vec::new()))) })
        }
    }

    // A list's row in the transcript ends the group of steps it's in, as the box groups them
    // (#5615): a client draws each group whole, its count above only its own steps.
    #[tokio::test]
    async fn a_lists_row_ends_the_group_of_steps_it_stands_in() {
        let home = tempfile::tempdir().unwrap();
        let list = |id: &str, names: &[&str], status: &str| {
            let todos: Vec<Value> = names.iter().map(|name| json!({"content": name, "status": status})).collect();
            step(id, "todowrite", json!({"todos": todos}))
        };
        let tool = |id: &str, name: &str| step(id, name, json!({"path": "/a.rs", "command": "cargo test"}));
        let at = |n: u64, id: &str, content: Vec<Value>| json!({"type": "assistant", "id": id, "time": {"created": n}, "content": content});
        let read = |rows: &[Value]| {
            let kept = rows.iter().enumerate().map(|(n, row)| (n as i64, row.clone())).collect();
            crate::Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(std::sync::Arc::new(Kept(kept)))
        };
        let groups = |row: &Value| row["metadata"]["kuvo"]["stepGroups"].as_array().cloned().unwrap_or_default();
        let keys = |row: &Value| groups(row).iter().map(|group| group["key"].as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>();

        // A list all done at a message that shows nothing else: a group either side of its row.
        let rows = vec![
            at(1, "msg_1", vec![tool("call_1", "bash"), tool("call_2", "read")]),
            at(2, "msg_2", vec![list("call_3", &["Fix it"], "completed")]),
            at(3, "msg_3", vec![tool("call_4", "bash"), tool("call_5", "read")]),
        ];
        let engine = read(&rows);
        let plan = engine.plan("ses_plan").await;
        assert_eq!(plan.as_ref().map(|plan| (plan.shows, plan.at.as_str())), Some((Shows::Row, "msg_2")));
        let shown = engine.shown_rows_around("ses_plan", rows, plan.as_ref()).await;
        assert_eq!((keys(&shown[0]), keys(&shown[2])), (vec!["msg_1".to_owned()], vec!["msg_3".to_owned()]), "two groups, either side of the list's row");
        // (Each counts its own two steps: the same line on both.)
        let split = groups(&shown[0])[0]["line"].clone();
        assert!(split.is_string());
        assert_eq!(split, groups(&shown[2])[0]["line"]);
        // Without a list there, it's one group across all of them, counting four.
        let rows = vec![
            at(1, "msg_1", vec![tool("call_1", "bash"), tool("call_2", "read")]),
            at(3, "msg_3", vec![tool("call_4", "bash"), tool("call_5", "read")]),
        ];
        let shown = engine.shown_rows_around("ses_plan", rows, None).await;
        assert_eq!((keys(&shown[0]), keys(&shown[1])), (vec!["msg_1".to_owned()], vec!["msg_1".to_owned()]));
        assert_ne!(groups(&shown[0])[0]["line"], split);

        // A page newest first: a list replaced at a message with steps of its own folds to its
        // row after them, and ends their group; the new one, in the dock, has no row and ends none.
        let rows = vec![
            at(3, "msg_3", vec![tool("call_5", "read")]),
            at(2, "msg_2", vec![list("call_3", &["Write docs"], "in_progress"), tool("call_4", "bash")]),
            at(1, "msg_1", vec![tool("call_1", "bash"), tool("call_2", "read"), list("call_0", &["Read", "Fix"], "pending")]),
        ];
        let engine = read(&rows.iter().rev().cloned().collect::<Vec<_>>());
        let plan = engine.plan("ses_plan").await.unwrap();
        assert_eq!((plan.shows, plan.at.as_str()), (Shows::Dock, "msg_2"));
        assert_eq!(plan.earlier.iter().map(|list| list.at.as_str()).collect::<Vec<_>>(), ["msg_1"]);
        let shown = engine.shown_rows_around("ses_plan", rows, Some(&plan)).await;
        assert_eq!(keys(&shown[2]), ["msg_1"]);
        assert_eq!(groups(&shown[2])[0]["parts"], json!([0, 1]));
        assert_eq!((keys(&shown[1]), keys(&shown[0])), (vec!["msg_2".to_owned()], vec!["msg_2".to_owned()]), "one group past the docked list");
    }

    #[test]
    fn a_new_list_leaves_the_one_before_its_own_row_where_it_was() {
        let list = |id: &str, names: &[&str], states: &[&str]| {
            let todos: Vec<Value> = names.iter().zip(states).map(|(name, state)| json!({"content": name, "status": state})).collect();
            step(id, "todowrite", json!({"todos": todos}))
        };
        // The first list, done in its turn (ended at 3); the next turn writes a fresh one.
        let rows = [
            (1, json!({"type": "assistant", "id": "msg_1", "content": [list("call_1", &["Read", "Fix"], &["in_progress", "pending"])]})),
            (2, json!({"type": "assistant", "id": "msg_2", "content": [list("call_2", &["Read", "Fix"], &["completed", "completed"])]})),
            (5, json!({"type": "assistant", "id": "msg_5", "content": [list("call_5", &["Write docs", "Ship"], &["in_progress", "pending"])]})),
        ];
        let plan = plan(&rows, &[3], &[], &WORKING).unwrap();
        assert_eq!((plan.shows, plan.title.as_str(), plan.at.as_str()), (Shows::Dock, "0 of 2 · Write docs", "msg_5"));
        assert_eq!(plan.earlier.len(), 1, "the first list is still there");
        let first = &plan.earlier[0];
        assert_eq!((first.shows, first.ended, first.row.as_str(), first.at.as_str(), first.id.as_str()), (Shows::Row, true, "Plan · 2 of 2 done", "msg_2", "msg_2/call_2"));
        assert!(plan.earlier[0].earlier.is_empty());
        // The second done too: two rows, each where its list last changed.
        let mut both = rows.to_vec();
        both.push((6, json!({"type": "assistant", "id": "msg_6", "content": [list("call_6", &["Write docs", "Ship"], &["completed", "completed"])]})));
        let plan = super::plan(&both, &[3, 7], &[], &WORKING).unwrap();
        assert_eq!((plan.shows, plan.at.as_str()), (Shows::Row, "msg_6"));
        assert_eq!(plan.earlier.iter().map(|list| list.at.as_str()).collect::<Vec<_>>(), ["msg_2"]);
        // A list replaced while still open keeps its row too, as far as it got.
        let replaced = [
            (1, json!({"type": "assistant", "id": "msg_1", "content": [list("call_1", &["Read", "Fix"], &["completed", "in_progress"])]})),
            (2, json!({"type": "assistant", "id": "msg_2", "content": [list("call_2", &["Something else"], &["pending"])]})),
        ];
        let plan = super::plan(&replaced, &[], &[], &WORKING).unwrap();
        assert_eq!(plan.earlier.iter().map(|list| (list.row.as_str(), list.items[1].state)).collect::<Vec<_>>(), [("Plan · 1 of 2 done", State::Pending)]);
    }

    #[test]
    fn a_conversation_without_a_list_has_none() {
        let rows = [turn("msg_1", vec![step("call_1", "read", json!({"path": "/a"}))])];
        assert_eq!(plan(&rows, &[], &[], &WORKING), None);
    }

    #[test]
    fn plan_json_keeps_all_five_fields_required_by_beta_61() {
        let todos: Vec<Value> = (0..7)
            .map(|n| json!({"content": format!("Step {n}"), "status": if n == 0 { "in_progress" } else { "pending" }}))
            .collect();
        let plan = plan(&[turn("msg_1", vec![step("call_1", "todowrite", json!({"todos": todos}))])], &[], &[], &WORKING).unwrap();
        let value = serde_json::to_value(&plan).unwrap();
        for key in ["count", "name", "from", "to", "more"] {
            assert!(value.get(key).is_some(), "missing {key} required by beta.61");
        }
        assert_eq!(value["count"], "0 of 7");
        assert_eq!(value["name"], "Plan");
        assert_eq!(value["from"], 0);
        assert_eq!(value["to"], 5);
        assert_eq!(value["more"], "… +2 more");
    }
}
