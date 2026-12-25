//! A result proposes a whole split. Only the destination can establish that
//! an assignment continues authorized work. No permission comes from speech.
use super::{rules::require, runner::Host, *};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Start {
    Automatic,
    User,
}

/// For a bot on this computer. Call on the recipient's owner, even when
/// the user approved the split. Sessions need separate task evidence.
pub fn accepts_bot(
    home: &std::path::Path,
    leader: &str,
    recipient: &str,
    conversation: &str,
) -> bool {
    let bots = home.join("bots");
    crate::bots::here::BotHere::read(&bots, recipient).is_some_and(|bot| {
        !bot.moving()
            && bot.session == conversation
            && kuvo_engine::work_source(&bots, recipient, conversation, leader)
    })
}

pub(super) fn proposal(group_chat: &GroupChat, result: &GroupChatResult) -> Reply<Vec<Task>> {
    let mut ids = HashMap::new();
    for (index, a) in result.assignments.iter().enumerate() {
        let member = group_chat.member(&a.member);
        if let Some(m) = member.filter(|m| m.admission.status != Admission::Joined) {
            return Err(GroupChatError::Refused(format!("{} hasn’t joined this group chat yet, so it can’t have a task.", m.name)));
        }
        require(
            !a.task.trim().is_empty()
                && member.is_some()
                && ids
                    .insert(a.member.clone(), format!("{}_task_{index}", result.id))
                    .is_none(),
            "Give each member one task and describe the work.",
        )?;
    }
    let mut tasks = vec![];
    for a in &result.assignments {
        let mut seen = HashSet::new();
        let mut depends_on = vec![];
        for other in &a.depends_on {
            require(
                seen.insert(other) && ids.contains_key(other),
                "Name each prerequisite once and include it in the split.",
            )?;
            depends_on.push(ids[other].clone());
        }
        tasks.push(Task {
            id: ids[&a.member].clone(),
            assignment: a.clone(),
            depends_on,
            status: TaskStatus::Proposed,
            report: None,
            stuck: None,
            given: vec![],
        });
    }
    let mut done = HashSet::new();
    while done.len() < tasks.len() {
        let before = done.len();
        for task in &tasks {
            if task.depends_on.iter().all(|d| done.contains(d)) {
                done.insert(task.id.clone());
            }
        }
        require(
            done.len() > before,
            "Two or more tasks depend on each other.",
        )?;
    }
    Ok(tasks)
}

/// The go-ahead for a result is for its work exactly as the result has it: these words, for this
/// member, after these others. Which of its assignments the task is, or none where it's not one. The
/// leader can only change who does it, and says so (`given`).
pub(super) fn covered(recorded: &Recorded, task: &Task) -> Option<usize> {
    let assignments = &recorded.result.assignments;
    let id = |i: usize| format!("{}_task_{i}", recorded.result.id);
    let at = (0..assignments.len()).find(|i| id(*i) == task.id)?;
    let after = assignments[at].depends_on.iter().map(|other| assignments.iter().position(|a| a.member == *other).map(id));
    let mut first = task.assignment.clone();
    if let Some(given) = task.given.first() {
        first.member = given.member.clone();
    }
    (assignments[at] == first && after.eq(task.depends_on.iter().cloned().map(Some))).then_some(at)
}

pub fn can_start(group_chat: &GroupChat, host: &dyn Host, result: &str, mode: Start) -> bool {
    group_chat.recorded(result).is_some_and(|r| {
        !r.tasks.is_empty()
            && !r.result.fallback
            && r.tasks
                .iter()
                .all(|t| t.status == TaskStatus::Proposed && allowed(group_chat, host, t, mode))
    })
}

fn allowed(group_chat: &GroupChat, host: &dyn Host, t: &Task, mode: Start) -> bool {
    group_chat.member(&t.assignment.member).is_some_and(|m| {
        m.admission.status == Admission::Joined
            && m.unavailable.is_none()
            && (mode == Start::User
                || group_chat.wished().is_some()
                || !host.wishes(&group_chat.group_chat).is_empty()
                || (m.admission.computer.as_ref() == Some(&group_chat.group_chat.host)
                    && !matches!(m.spec, MemberSpec::Fresh(_))))
            && host.allows(group_chat, t, mode)
    })
}

pub(super) fn start(group_chat: &mut GroupChat, host: &dyn Host, result: &str, mode: Start) -> Reply<()> {
    require(
        can_start(group_chat, host, result, mode),
        "The work is still proposed. Check each recipient’s permission before starting.",
    )?;
    let i = group_chat.results.iter().position(|r| r.result.id == result).ok_or(GroupChatError::Missing)?;
    let mut wishes = group_chat.wished().unwrap_or_default();
    if mode == Start::Automatic {
        wishes::together(&mut wishes, host.wishes(&group_chat.group_chat));
    }
    group_chat.results[i].wishes = wishes;
    for t in &mut group_chat.results[i].tasks {
        t.status = TaskStatus::Pending;
    }
    schedule(group_chat, i, mode);
    Ok(())
}

/// Within one result. An earlier split keeps its own state.
pub(super) fn schedule(group_chat: &mut GroupChat, result: usize, mode: Start) {
    // The durable delivery ID remembers who gave the go-ahead, including
    // for tasks released by reports after a restart.
    let source = match mode {
        Start::User => "user",
        Start::Automatic => "automatic",
    };
    loop {
        let mut changed = false;
        for i in 0..group_chat.results[result].tasks.len() {
            let t = &group_chat.results[result].tasks[i];
            // (The leader still has to say what becomes of one that can't start there any more.)
            if t.status != TaskStatus::Pending || t.stuck.as_ref().is_some_and(|s| s.why.for_good()) {
                continue;
            }
            let mut ready = true;
            let mut failed = false;
            for dep in &t.depends_on {
                let status = group_chat.results[result]
                    .tasks
                    .iter()
                    .find(|task| task.id == *dep)
                    .map(|t| t.status);
                ready &= status == Some(TaskStatus::Completed);
                failed |= matches!(
                    status,
                    None | Some(TaskStatus::Failed | TaskStatus::Cancelled | TaskStatus::Refused)
                );
            }
            if failed {
                let t = &mut group_chat.results[result].tasks[i];
                t.status = TaskStatus::Cancelled;
                t.stuck = None;
                t.report = Some("the part it waited for didn’t finish.".into());
                changed = true;
            } else if ready {
                let id = t.attempt();
                group_chat.enqueue(format!("{source}_{id}"), Effect::Task(id));
            }
        }
        if !changed {
            break;
        }
    }
    group_chat.close(result);
}

pub fn start_mode(delivery: &Delivery) -> Start {
    if delivery.id.starts_with("user_") {
        Start::User
    } else {
        Start::Automatic
    }
}

pub(super) fn report(group_chat: &mut GroupChat, task: Task) -> Reply<()> {
    let d = group_chat
        .outbox
        .iter_mut()
        .find(|d| d.effect == Effect::Task(task.attempt()))
        .ok_or(GroupChatError::Conflict)?;
    let mode = start_mode(d);
    let (result, saved) = group_chat
        .results
        .iter_mut()
        .enumerate()
        .find_map(|(i, r)| Some((i, r.tasks.iter_mut().find(|t| t.id == task.id)?)))
        .ok_or(GroupChatError::Conflict)?;
    // (It said no, and whatever else its turn came to says nothing.)
    if *saved == task || saved.stuck.as_ref().is_some_and(|s| matches!(s.why, Why::Declined(_))) {
        return Ok(());
    }
    require(
        task.assignment == saved.assignment
            && task.depends_on == saved.depends_on
            && task.given == saved.given
            && (matches!(saved.status, TaskStatus::Pending | TaskStatus::Started)
                // (Stopped, and it had begun after all.)
                || saved.status == TaskStatus::Cancelled && saved.stuck.as_ref().is_some_and(|s| s.on_its_way))
            && !matches!(task.status, TaskStatus::Pending | TaskStatus::Proposed),
        "This task has changed.",
    )?;
    d.status = DeliveryStatus::Accepted;
    *saved = task;
    saved.stuck = None;
    schedule(group_chat, result, mode);
    Ok(())
}
