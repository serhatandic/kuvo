//! A result is a dated fact the leader writes, and never an end. The group chat
//! rests after it and can write another, which says what changed. Its tasks and
//! deliveries carry its ID, and their progress never edits a saved decision.
use super::{rules::require, runner::Host, *};

fn citations(group_chat: &GroupChat, c: &Citations) -> Reply<()> {
    require(
        c.messages
            .iter()
            .all(|s| group_chat.messages.iter().any(|m| m.sequence == *s))
            && c.evidence.iter().all(|id| {
                group_chat.checks.iter().any(|check| {
                    check.wait.operation.event == *id
                        && matches!(
                            check.outcome,
                            Some(CheckOutcome::Completed(_) | CheckOutcome::Failed(_))
                        )
                })
            }),
        "Cite a message or check result that the group chat has received.",
    )
}

pub(super) fn decision(group_chat: &GroupChat, d: &Decision) -> Reply<()> {
    require(
        !d.text.trim().is_empty() && !d.why.trim().is_empty(),
        "Include the decision and its reason.",
    )?;
    citations(group_chat, &d.cites)
}

fn missing(group_chat: &GroupChat, p: &AgendaPoint) -> Vec<String> {
    let mut reasons = vec![];
    for source in &p.plan.sources {
        if !source.essential {
            continue;
        }
        for o in p
            .needs
            .iter()
            .filter(|o| o.need.source == source.id && o.need.objection.is_none())
        {
            match &o.settled {
                Some(Disposition::Passed) => reasons.push(source.role.clone()),
                None if !o.missed.is_empty() => reasons.push(source.role.clone()),
                Some(Disposition::Evidence(id))
                    if !group_chat.checks.iter().any(|c| {
                        c.wait.operation.event == *id
                            && matches!(
                                c.outcome,
                                Some(CheckOutcome::Completed(_) | CheckOutcome::Failed(_))
                            )
                    }) =>
                {
                    reasons.push(format!("{} ({id})", source.role))
                }
                _ => {}
            }
        }
    }
    reasons.dedup();
    reasons
}

/// Adds what the leader left out: who is missing, objections nobody answered and
/// points it didn't name. Points an earlier result recorded are left alone.
fn fill(group_chat: &GroupChat, r: &mut GroupChatResult) {
    for p in group_chat.agenda.iter().filter(|p| p.recorded.is_none()) {
        if let Some(d) = &p.decision
            && !r.decided.contains(d)
        {
            r.decided.push(d.clone())
        }
        let gaps = missing(group_chat, p);
        let mut positions = p.findings.clone();
        let mut messages = vec![];
        for objection in p.objections.iter().filter(|o| o.answer.is_none()) {
            positions.push(objection.text.clone());
            messages.push(objection.message);
        }
        let decided = r.decided.iter().any(|d| d.point == p.plan.id);
        if let Some(open) = r.open.iter_mut().find(|q| q.point == p.plan.id) {
            if !gaps.is_empty() && open.missing.is_none() {
                open.missing = Some(gaps.join(", "))
            }
            for pos in positions {
                if !open.positions.contains(&pos) {
                    open.positions.push(pos)
                }
            }
            for seq in messages {
                if !open.cites.messages.contains(&seq) {
                    open.cites.messages.push(seq)
                }
            }
        } else if !decided || !gaps.is_empty() {
            r.open.push(OpenPoint {
                point: p.plan.id.clone(),
                question: p.plan.question.clone(),
                missing: (!gaps.is_empty()).then(|| gaps.join(", ")),
                positions,
                suggestions: vec![],
                for_you: false,
                before_work: false,
                cites: Citations { messages, evidence: vec![] },
            });
        }
    }
}

pub(super) fn finish(group_chat: &mut GroupChat, f: Finish, host: &dyn Host) -> Reply<GroupChatResult> {
    require(
        !f.summary.trim().is_empty(),
        "Write a summary for the group chat.",
    )?;
    let known = |id: &str| {
        !id.trim().is_empty()
            && (group_chat.agenda.is_empty() || group_chat.agenda.iter().any(|p| p.plan.id == id))
    };
    for (i, d) in f.decided.iter().enumerate() {
        decision(group_chat, d)?;
        require(
            known(&d.point)
                && !f.decided[..i].iter().any(|old| old.point == d.point)
                && !group_chat.agenda.iter().any(|p| {
                    p.plan.id == d.point
                        && p.recorded.is_none()
                        && p.decision.as_ref().is_some_and(|old| old != d)
                }),
            "Record each point once and keep earlier decisions.",
        )?;
    }
    for q in &f.open {
        require(
            known(&q.point) && !q.question.trim().is_empty(),
            "Name the open question.",
        )?;
        citations(group_chat, &q.cites)?;
        require(
            q.suggestions.iter().all(|s| {
                !s.text.trim().is_empty() && s.by.as_ref().is_none_or(|by| group_chat.member(by).is_some())
            }),
            "Give each suggestion a short text and, as by, the member who suggests it.",
        )?;
        require(
            q.for_you || !q.before_work,
            "Only a question for the person can hold back the work. Say for_you too, or ask a member.",
        )?;
    }
    for p in &group_chat.agenda {
        rules::settled(group_chat, &p.plan.id, &[])?;
        let unanswered = p.recorded.is_none() && p.objections.iter().any(|o| o.answer.is_none());
        require(
            !unanswered || f.open.iter().any(|q| q.point == p.plan.id),
            "Not yet. An objection has no answer. Ask someone to answer it, or record the point as open.",
        )?;
    }
    let unfinished = |a: &Assignment| group_chat.tasks().any(|t| {
        matches!(t.status, TaskStatus::Pending | TaskStatus::Started) && t.assignment.task.trim() == a.task.trim()
    });
    require(
        !f.assignments.iter().any(unfinished),
        "This work is handed out already and hasn’t ended. Use group_chat_part to give it to someone else.",
    )?;
    let count = group_chat.results.len();
    let mut r = GroupChatResult {
        id: if count == 0 {
            format!("result_{}", group_chat.group_chat.id)
        } else {
            format!("result_{}_{}", group_chat.group_chat.id, count + 1)
        },
        end: EndKind::Decided,
        fallback: false,
        summary: f.summary,
        next: f.next.filter(|next| !next.trim().is_empty()),
        decided: f.decided,
        open: f.open,
        assignments: f.assignments.into_iter().map(|a| Assignment { from: None, ..a }).collect(),
    };
    fill(group_chat, &mut r);
    if !r.open.is_empty() {
        r.end = EndKind::Open
    }
    let tasks = work::proposal(group_chat, &r)?;
    for d in &r.decided {
        if let Ok(point) = group_chat.point_mut(&d.point) {
            point.decision = Some(d.clone());
        }
    }
    record(group_chat, r.clone(), tasks);
    let held = r.open.iter().any(|q| q.for_you && q.before_work);
    group_chat.forget(&host.gone(&group_chat.group_chat));
    if f.go && !held && work::can_start(group_chat, host, &r.id, work::Start::Automatic) {
        work::start(group_chat, host, &r.id, work::Start::Automatic)?;
        // Whoever was asked for it tells the person once, when it's done.
        for d in &mut group_chat.outbox {
            if let Effect::Card { result, tell, .. } = &mut d.effect && *result == r.id {
                *tell = false;
            }
        }
    }
    Ok(r)
}

fn record(group_chat: &mut GroupChat, r: GroupChatResult, tasks: Vec<Task>) {
    group_chat.requests.clear();
    group_chat.go_without(|_| true);
    group_chat.alone = 0;
    group_chat.scopes.clear();
    group_chat.leader_due = false;
    for point in &mut group_chat.agenda {
        point.stage = Stage::Record;
        point.recorded.get_or_insert_with(|| r.id.clone());
    }
    let told = group_chat.results.is_empty().then(|| group_chat.asked_of.clone()).flatten();
    let author = Some(group_chat.leader_id());
    group_chat.post(MessageKind::Result, author, r.summary.clone())
        .result_id = Some(r.id.clone());
    for i in 0..group_chat.members.len() {
        let member = &group_chat.members[i].admission;
        if member.status == Admission::Joined
            && let Some(member) = member.member.clone()
        {
            let tell = told.as_ref() == Some(&member);
            group_chat.enqueue(
                format!("{}_card_{i}", r.id),
                Effect::Card { member, result: r.id.clone(), tell },
            );
        }
    }
    if let Some(item) = group_chat.item.clone() {
        group_chat.enqueue(format!("{}_note", r.id), Effect::Note { item, result: r.id.clone() });
    }
    group_chat.results.push(Recorded {
        result: r,
        at: group_chat.updated_at,
        leader: group_chat.leader.clone(),
        tasks,
        answers: vec![],
        aside: false,
        allowed: vec![],
        wishes: vec![],
        closed: None,
    });
    let leader = group_chat.leader_id();
    group_chat.settle_down(RestReason::Result, Some(leader));
}

impl GroupChat {
    /// The latest one.
    pub fn result(&self) -> Option<&GroupChatResult> {
        self.results.last().map(|r| &r.result)
    }

    pub fn recorded(&self, id: &str) -> Option<&Recorded> {
        self.results.iter().find(|r| r.result.id == id)
    }

    pub fn tasks(&self) -> impl Iterator<Item = &Task> {
        self.results.iter().flat_map(|r| &r.tasks)
    }

    pub fn task(&self, id: &str) -> Option<(&Recorded, &Task)> {
        self.results.iter().find_map(|r| Some((r, r.tasks.iter().find(|t| t.id == id || t.attempt() == id)?)))
    }
}

/// A result as the leader's message: the conclusion, what happens now and what's the person's to say,
/// with what nobody could settle. What's decided and why stays in the record.
pub(super) fn words(group_chat: &GroupChat, r: &GroupChatResult) -> String {
    let said = |title: &str, all: Vec<String>| match &all[..] {
        [] => None,
        [one] => Some(format!("**{title}:** {one}")),
        all => Some(format!("**{title}:**\n\n{}", all.iter().map(|one| format!("- {one}")).collect::<Vec<_>>().join("\n"))),
    };
    let work = || r.assignments.iter().map(|a| {
        let name = group_chat.member(&a.member).map_or("A member", |m| &m.name);
        format!("{name}: {}", a.task.trim())
    }).collect();
    let next = r.next.as_ref().map_or_else(work, |next| vec![next.trim().to_owned()]);
    let (yours, open): (Vec<_>, Vec<_>) = r.open.iter().partition(|q| q.for_you);
    let open = open.into_iter().map(|q| match &q.missing {
        Some(missing) => format!("{} Missing: {}.", q.question.trim(), missing.trim().trim_end_matches('.')),
        None => q.question.trim().to_owned(),
    });
    let parts = [
        Some(r.summary.trim().to_owned()),
        said("What happens now", next),
        said("Still open", open.collect()),
        said("Your call", yours.into_iter().map(|q| q.question.trim().to_owned()).collect()),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join("\n\n")
}

/// Who suggests what, and what else was said about it.
pub(super) fn positions(group_chat: &GroupChat, q: &OpenPoint) -> Vec<String> {
    let suggested = q.suggestions.iter().map(|s| match s.by.as_ref().and_then(|by| group_chat.member(by)) {
        Some(m) => format!("{}: {}", m.name, s.text),
        None => s.text.clone(),
    });
    suggested.chain(q.positions.iter().cloned()).collect()
}

/// Readable even on releases without Group chats.
pub fn note(group_chat: &GroupChat, id: &str) -> Reply<String> {
    let r = &group_chat.recorded(id).ok_or(GroupChatError::Missing)?.result;
    let end = match r.end {
        EndKind::Stopped => "Stopped",
        EndKind::Incomplete => "Incomplete",
        EndKind::Decided => "Decided",
        EndKind::Open => "Open",
    };
    let mut lines = vec![
        format!("{} — {end}", group_chat.name),
        format!("Group Chat {}", group_chat.group_chat.id),
        r.summary.clone(),
    ];
    lines.extend(r.next.iter().map(|next| format!("Next — {next}")));
    for d in &r.decided {
        let label = if d.recommendation {
            "Recommendation"
        } else {
            "Decision"
        };
        lines.push(format!("{label} — {} ({})", d.text, d.why));
    }
    for q in &r.open {
        lines.push(format!("Open — {}", q.question));
        if let Some(m) = &q.missing {
            lines.push(format!("Missing — {m}"))
        }
        lines.extend(positions(group_chat, q));
    }
    let name = |id: &MemberId| group_chat.member(id).map(|m| m.name.clone()).unwrap_or_default();
    for a in &r.assignments {
        let deps = a.depends_on.iter().map(name).collect::<Vec<_>>();
        let after = if deps.is_empty() {
            String::new()
        } else {
            format!(" (after {})", deps.join(", "))
        };
        lines.push(format!(
            "Proposed for {}{after} — {}",
            name(&a.member),
            a.task
        ));
    }
    if r.assignments.is_empty() {
        lines.push("No work assigned.".into())
    }
    Ok(lines.join("\n"))
}
