//! The only sources of new needs are a plan, a change of user scope and
//! objections raised before resolution. Reservations survive admission.
use super::*;
use std::collections::HashSet;

pub(super) fn require(valid: bool, why: &str) -> Reply<()> {
    if valid {
        Ok(())
    } else {
        Err(GroupChatError::Refused(why.into()))
    }
}

fn obligation(need: Need, member: Option<MemberId>) -> Obligation {
    Obligation {
        need,
        member,
        grant: None,
        settled: None,
    }
}

fn rank(stage: Stage) -> u8 {
    match stage {
        Stage::Gather => 0,
        Stage::Propose => 1,
        Stage::Resolve => 2,
        Stage::Record => 3,
    }
}

pub(super) fn plan(group_chat: &mut GroupChat, mut plan: Plan) -> Reply<Vec<Point>> {
    let scope = group_chat
        .messages
        .iter()
        .rev()
        .find(|m| m.kind == MessageKind::User)
        .map(|m| m.sequence);
    if !group_chat.agenda.is_empty() {
        require(
            scope.is_some()
                && scope == plan.scope_message
                && !group_chat.agenda.iter().any(|p| p.scope_message == scope),
            "Only a new message from you can change the agenda.",
        )?;
    }
    if plan.points.is_empty() {
        require(group_chat.agenda.is_empty(), "Name the points that changed.")?;
        plan.points.push(Point {
            id: "main".into(),
            question: group_chat.purpose.clone().unwrap_or_default(),
            sources: group_chat
                .members
                .iter()
                .filter_map(|m| {
                    let member = m.admission.member.clone()?;
                    if member == group_chat.leader_id() {
                        return None;
                    }
                    Some(Source {
                        id: m.admission.operation.clone(),
                        member: Some(member),
                        role: m.name.clone(),
                        essential: false,
                    })
                })
                .collect(),
        });
    }
    let mut ids = HashSet::new();
    for point in &plan.points {
        require(
            !point.id.trim().is_empty()
                && ids.insert(&point.id)
                && !point.question.trim().is_empty(),
            "Each point needs a different ID and a question.",
        )?;
        let mut sources = HashSet::new();
        let mut needs = vec![];
        for source in &point.sources {
            require(
                !source.id.trim().is_empty()
                    && sources.insert(&source.id)
                    && !source.role.trim().is_empty()
                    && source
                        .member
                        .as_ref()
                        .is_none_or(|m| group_chat.member(m).is_some()),
                "Give each source a different ID and a role. Only name members of this group chat.",
            )?;
            for stage in [Stage::Gather, Stage::Propose] {
                needs.push(obligation(
                    Need {
                        point: point.id.clone(),
                        stage,
                        source: source.id.clone(),
                        objection: None,
                        rebuttal: false,
                    },
                    source.member.clone(),
                ));
            }
        }
        let entry = AgendaPoint {
            plan: point.clone(),
            scope_message: scope,
            stage: Stage::Gather,
            needs,
            findings: vec![],
            objections: vec![],
            decision: None,
        };
        if let Some(previous) = group_chat.agenda.iter_mut().find(|p| p.plan.id == point.id) {
            *previous = entry;
            group_chat.requests.retain(|r| r.point != point.id);
        } else {
            group_chat.agenda.push(entry);
        }
    }
    if let Some(name) = plan.name.filter(|n| !n.trim().is_empty()) {
        group_chat.name = name
    }
    group_chat.state = GroupChatState::Discussing;
    Ok(plan.points)
}

impl AgendaPoint {
    fn available(&self, o: &Obligation) -> bool {
        o.grant.is_none()
            && o.settled.is_none()
            && rank(o.need.stage) >= rank(self.stage)
            && (!o.need.rebuttal
                || self
                    .objections
                    .iter()
                    .any(|b| Some(&b.id) == o.need.objection.as_ref() && b.answer.is_some()))
    }

    pub(super) fn advance(&mut self, to: Stage) -> Reply<bool> {
        require(
            rank(to) >= rank(self.stage) && self.stage != Stage::Record,
            "This point has moved on.",
        )?;
        let changed = to != self.stage;
        self.stage = to;
        Ok(changed)
    }
}

pub fn eligible(group_chat: &GroupChat) -> Vec<Need> {
    if matches!(
        group_chat.state,
        GroupChatState::Closed | GroupChatState::Recording | GroupChatState::WaitingForEvidence
    ) {
        return vec![];
    }
    group_chat.agenda
        .iter()
        .flat_map(|p| {
            p.needs
                .iter()
                .filter(|o| p.available(o))
                .map(|o| o.need.clone())
        })
        .collect()
}

pub(super) fn available(group_chat: &GroupChat, need: &Need) -> Reply<Option<MemberId>> {
    group_chat.agenda
        .iter()
        .find(|p| p.plan.id == need.point)
        .and_then(|p| p.needs.iter().find(|o| o.need == *need && p.available(o)))
        .map(|o| o.member.clone())
        .ok_or_else(|| GroupChatError::Refused("That question is no longer available.".into()))
}

pub(super) fn bind(group_chat: &mut GroupChat, need: &Need, member: &MemberId) -> Reply<()> {
    available(group_chat, need)?;
    require(
        !need.rebuttal,
        "Only the person who objected can reply to the answer.",
    )?;
    let point = group_chat.point_mut(&need.point)?;
    if let Some(source) = point.plan.sources.iter_mut().find(|s| s.id == need.source) {
        source.member = Some(member.clone());
    }
    for o in &mut point.needs {
        if o.need.source == need.source
            && o.settled.is_none()
            && !o.need.rebuttal
            && (o.need.objection.is_none() || o.need == *need)
        {
            o.member = Some(member.clone());
        }
    }
    Ok(())
}

pub(super) fn reserve(group_chat: &mut GroupChat, floor: &Floor, member: &MemberId, id: &str) -> Reply<()> {
    for need in &floor.needs {
        let binding = available(group_chat, need)?;
        require(
            need.point == floor.point
                && need.stage == group_chat.point_mut(&floor.point)?.stage
                && binding.as_ref().is_none_or(|m| m == member),
            "Choose one speaker and available questions at the same stage.",
        )?;
        let o = group_chat.obligation_mut(need)?;
        o.member = Some(member.clone());
        o.grant = Some(id.to_owned());
    }
    group_chat.requests.retain(|r| !floor.needs.contains(&r.need));
    Ok(())
}

pub(super) fn settle(
    group_chat: &mut GroupChat,
    grant: &Grant,
    disposition: Disposition,
    objections: Vec<String>,
) -> Reply<()> {
    for need in &grant.needs {
        let o = group_chat.obligation_mut(need)?;
        require(
            o.grant.as_ref() == Some(&grant.key.grant) && o.settled.is_none(),
            "This reply has already been recorded.",
        )?;
        o.settled = Some(disposition.clone());
        if let (Some(id), Disposition::Said(seq)) = (&need.objection, &disposition) {
            let point = group_chat.point_mut(&need.point)?;
            let b = point
                .objections
                .iter_mut()
                .find(|b| &b.id == id)
                .ok_or(GroupChatError::Conflict)?;
            if need.rebuttal {
                b.rebuttal = Some(*seq)
            } else {
                b.answer = Some(*seq)
            }
        }
    }
    if let (Some(need), Disposition::Said(sequence)) = (grant.needs.first(), disposition)
        && matches!(need.stage, Stage::Gather | Stage::Propose)
    {
        // One bundle per contribution. Resolution replies can only fill
        // the two slots created here, even if they include objections.
        let text = objections
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            let point = group_chat.point_mut(&need.point)?;
            let id = format!("objection_{sequence}");
            let author = grant.key.member.clone();
            point.objections.push(Objection {
                id: id.clone(),
                author: author.clone(),
                message: sequence,
                text,
                answer: None,
                rebuttal: None,
            });
            for rebuttal in [false, true] {
                point.needs.push(obligation(
                    Need {
                        stage: Stage::Resolve,
                        objection: Some(id.clone()),
                        rebuttal,
                        ..need.clone()
                    },
                    rebuttal.then(|| author.clone()),
                ));
            }
        }
    }
    Ok(())
}

impl GroupChat {
    pub fn leader_id(&self) -> MemberId {
        MemberId::Bot(self.leader.clone())
    }

    pub fn member(&self, id: &MemberId) -> Option<&Member> {
        self.members
            .iter()
            .find(|m| m.admission.member.as_ref() == Some(id))
    }
    pub(super) fn point_mut(&mut self, id: &str) -> Reply<&mut AgendaPoint> {
        self.agenda
            .iter_mut()
            .find(|p| p.plan.id == id)
            .ok_or_else(|| GroupChatError::Refused("Choose a point on the agenda.".into()))
    }
    pub(super) fn obligation_mut(&mut self, need: &Need) -> Reply<&mut Obligation> {
        self.point_mut(&need.point)?
            .needs
            .iter_mut()
            .find(|o| o.need == *need)
            .ok_or(GroupChatError::Conflict)
    }
}
