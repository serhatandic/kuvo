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

pub(super) fn proposal(room: &Room, result: &RoomResult) -> Reply<Vec<Task>> {
    let mut ids = HashMap::new();
    for (index, a) in result.assignments.iter().enumerate() {
        require(
            !a.task.trim().is_empty()
                && room
                    .member(&a.member)
                    .is_some_and(|m| m.admission.status == Admission::Joined)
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

pub fn can_start(room: &Room, host: &dyn Host, mode: Start) -> bool {
    !room.tasks.is_empty()
        && room.result.as_ref().is_some_and(|r| !r.fallback)
        && room
            .tasks
            .iter()
            .all(|t| t.status == TaskStatus::Proposed && allowed(room, host, t, mode))
}

fn allowed(room: &Room, host: &dyn Host, t: &Task, mode: Start) -> bool {
    room.member(&t.assignment.member).is_some_and(|m| {
        m.admission.status == Admission::Joined
            && m.unavailable.is_none()
            && (mode == Start::User
                || (m.admission.computer.as_ref() == Some(&room.room.host)
                    && !matches!(m.spec, MemberSpec::Fresh(_))))
            && host.allows(room, t, mode)
    })
}

pub(super) fn start(room: &mut Room, host: &dyn Host, mode: Start) -> Reply<()> {
    require(
        can_start(room, host, mode),
        "The work is still proposed. Check each recipient’s permission before starting.",
    )?;
    for t in &mut room.tasks {
        t.status = TaskStatus::Pending;
    }
    schedule(room, mode);
    Ok(())
}

fn schedule(room: &mut Room, mode: Start) {
    // The durable delivery ID remembers which authorization to recheck,
    // including for tasks released by reports after a restart.
    let source = match mode {
        Start::User => "user",
        Start::Automatic => "automatic",
    };
    loop {
        let mut changed = false;
        for i in 0..room.tasks.len() {
            let t = &room.tasks[i];
            if t.status != TaskStatus::Pending {
                continue;
            }
            let mut ready = true;
            let mut failed = false;
            for dep in &t.depends_on {
                let status = room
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
                room.tasks[i].status = TaskStatus::Cancelled;
                changed = true;
            } else if ready {
                let id = t.id.clone();
                room.enqueue(format!("{source}_{id}"), Effect::Task(id));
            }
        }
        if !changed {
            break;
        }
    }
}

pub fn start_mode(delivery: &Delivery) -> Start {
    if delivery.id.starts_with("user_") {
        Start::User
    } else {
        Start::Automatic
    }
}

/// Check again immediately before dispatch. A receiving computer must
/// also check its own records before accepting this exact task ID.
pub fn dispatch_allowed(room: &Room, host: &dyn Host, d: &Delivery) -> bool {
    let Effect::Task(id) = &d.effect else {
        return false;
    };
    let mode = start_mode(d);
    room.outbox.contains(d)
        && d.status == DeliveryStatus::Pending
        && room
            .tasks
            .iter()
            .any(|t| t.id == *id && t.status == TaskStatus::Pending)
        && room
            .tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Pending)
            .all(|t| allowed(room, host, t, mode))
}

pub(super) fn report(room: &mut Room, task: Task) -> Reply<()> {
    let d = room
        .outbox
        .iter_mut()
        .find(|d| d.effect == Effect::Task(task.id.clone()))
        .ok_or(RoomError::Conflict)?;
    let mode = start_mode(d);
    let saved = room
        .tasks
        .iter_mut()
        .find(|t| t.id == task.id)
        .ok_or(RoomError::Conflict)?;
    if *saved == task {
        return Ok(());
    }
    require(
        task.assignment == saved.assignment
            && task.depends_on == saved.depends_on
            && matches!(saved.status, TaskStatus::Pending | TaskStatus::Started)
            && !matches!(task.status, TaskStatus::Pending | TaskStatus::Proposed),
        "This task has changed.",
    )?;
    d.status = DeliveryStatus::Accepted;
    *saved = task;
    schedule(room, mode);
    Ok(())
}
