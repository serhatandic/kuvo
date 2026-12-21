//! Both normal and partial results use one terminal write. The outbox
//! contains only references. Its progress never edits a saved decision.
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
                Some(Disposition::Passed | Disposition::Unavailable(_)) => {
                    reasons.push(source.role.clone())
                }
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

fn fill(group_chat: &GroupChat, r: &mut GroupChatResult) {
    for p in &group_chat.agenda {
        if let Some(d) = &p.decision
            && !r.decided.contains(d)
        {
            r.decided.push(d.clone())
        }
        let mut gaps = missing(group_chat, p);
        let mut positions = p.findings.clone();
        let mut cites = Citations::default();
        for objection in &p.objections {
            if r.fallback || objection.answer.is_none() {
                positions.push(objection.text.clone());
                cites.messages.push(objection.message);
                cites.messages.extend(objection.answer);
                cites.messages.extend(objection.rebuttal);
            }
        }
        if r.fallback {
            for c in group_chat
                .checks
                .iter()
                .filter(|c| c.wait.need.point == p.plan.id)
            {
                let event = &c.wait.operation.event;
                match &c.outcome {
                    Some(CheckOutcome::Completed(text) | CheckOutcome::Failed(text)) => {
                        cites.evidence.push(event.clone());
                        positions.push(format!("{event} — {text}"));
                    }
                    _ => gaps.push(event.clone()),
                }
            }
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
            for seq in cites.messages {
                if !open.cites.messages.contains(&seq) {
                    open.cites.messages.push(seq)
                }
            }
        } else if !decided || !gaps.is_empty() || p.objections.iter().any(|o| o.answer.is_none()) {
            r.open.push(OpenPoint {
                point: p.plan.id.clone(),
                question: p.plan.question.clone(),
                missing: (!gaps.is_empty()).then(|| gaps.join(", ")),
                positions,
                cites,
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
                    p.plan.id == d.point && p.decision.as_ref().is_some_and(|old| old != d)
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
    }
    let mut r = GroupChatResult {
        id: format!("result_{}", group_chat.group_chat.id),
        end: EndKind::Decided,
        fallback: false,
        summary: f.summary,
        decided: f.decided,
        open: f.open,
        assignments: f.assignments,
    };
    fill(group_chat, &mut r);
    if !r.open.is_empty() {
        r.end = EndKind::Open
    }
    group_chat.tasks = work::proposal(group_chat, &r)?;
    for d in &r.decided {
        if let Ok(point) = group_chat.point_mut(&d.point) {
            point.decision = Some(d.clone());
        }
    }
    close(group_chat, r.clone());
    if f.go && work::can_start(group_chat, host, work::Start::Automatic) {
        work::start(group_chat, host, work::Start::Automatic)?;
    }
    Ok(r)
}

pub(super) fn partial(group_chat: &mut GroupChat, stopped: bool, reason: &str) {
    if group_chat.state == GroupChatState::Closed {
        return;
    }
    if group_chat.purpose.is_none() {
        group_chat.state = GroupChatState::Closed;
        return;
    }
    let mut r = GroupChatResult {
        id: format!("result_{}", group_chat.group_chat.id),
        end: if stopped {
            EndKind::Stopped
        } else {
            EndKind::Incomplete
        },
        fallback: true,
        summary: if stopped {
            "Stopped by you".into()
        } else {
            format!("Partial record. {reason}")
        },
        decided: vec![],
        open: vec![],
        assignments: vec![],
    };
    fill(group_chat, &mut r);
    if group_chat.agenda.is_empty() {
        r.open.push(OpenPoint {
            point: "main".into(),
            question: group_chat.purpose.clone().unwrap_or_default(),
            missing: Some(reason.into()),
            positions: vec![],
            cites: Citations::default(),
        });
    }
    close(group_chat, r);
}

fn close(group_chat: &mut GroupChat, r: GroupChatResult) {
    group_chat.state = GroupChatState::Closed;
    group_chat.requests.clear();
    group_chat.mentions.clear();
    for point in &mut group_chat.agenda {
        point.stage = Stage::Record;
    }
    for m in &mut group_chat.members {
        if m.answer_by.take().is_some() {
            m.admission.status = Admission::Failed;
            m.admission.reason = Some("The group chat ended before this member joined.".into());
        }
    }
    for d in &mut group_chat.outbox {
        if matches!(
            d.effect,
            Effect::Admit(_) | Effect::Prompt(_) | Effect::Observe(_)
        ) && d.status == DeliveryStatus::Pending
        {
            d.status = DeliveryStatus::Failed;
            d.reason = Some("The group chat ended.".into());
        }
    }
    let author = (!r.fallback).then(|| group_chat.leader_id());
    group_chat.post(MessageKind::Result, author, r.summary.clone())
        .result_id = Some(r.id.clone());
    for i in 0..group_chat.members.len() {
        let member = &group_chat.members[i].admission;
        if member.status == Admission::Joined
            && let Some(id) = member.member.clone()
        {
            group_chat.enqueue(format!("{}_card_{i}", r.id), Effect::Card(id));
        }
    }
    if let Some(item) = group_chat.item.clone() {
        group_chat.enqueue(format!("{}_note", r.id), Effect::Note(item));
    }
    group_chat.result = Some(r);
}

/// Readable even on releases without Group chats.
pub fn note(group_chat: &GroupChat) -> Reply<String> {
    let r = group_chat.result.as_ref().ok_or(GroupChatError::Missing)?;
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
        lines.extend(q.positions.clone());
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
