//! The only sources of new needs are a plan, a change of user scope and
//! objections raised before resolution. Reservations survive admission.
use super::*;
use std::collections::HashSet;

pub(super) fn require(valid: bool, why: &str) -> Reply<()> {
    if valid {
        Ok(())
    } else {
        Err(RoomError::Refused(why.into()))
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

pub(super) fn plan(room: &mut Room, mut plan: Plan) -> Reply<Vec<Point>> {
    let scope = room
        .messages
        .iter()
        .rev()
        .find(|m| m.kind == MessageKind::User)
        .map(|m| m.sequence);
    if !room.agenda.is_empty() {
        require(
            scope.is_some()
                && scope == plan.scope_message
                && !room.agenda.iter().any(|p| p.scope_message == scope),
            "Only a new message from you can change the agenda.",
        )?;
    }
    if plan.points.is_empty() {
        require(room.agenda.is_empty(), "Name the points that changed.")?;
        plan.points.push(Point {
            id: "main".into(),
            question: room.purpose.clone().unwrap_or_default(),
            sources: room
                .members
                .iter()
                .filter_map(|m| {
                    let member = m.admission.member.clone()?;
                    if member == room.leader_id() {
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
                        .is_none_or(|m| room.member(m).is_some()),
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
        if let Some(previous) = room.agenda.iter_mut().find(|p| p.plan.id == point.id) {
            *previous = entry;
            room.requests.retain(|r| r.point != point.id);
        } else {
            room.agenda.push(entry);
        }
    }
    if let Some(name) = plan.name.filter(|n| !n.trim().is_empty()) {
        room.name = name
    }
    room.state = RoomState::Discussing;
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

pub fn eligible(room: &Room) -> Vec<Need> {
    if matches!(
        room.state,
        RoomState::Closed | RoomState::Recording | RoomState::WaitingForEvidence
    ) {
        return vec![];
    }
    room.agenda
        .iter()
        .flat_map(|p| {
            p.needs
                .iter()
                .filter(|o| p.available(o))
                .map(|o| o.need.clone())
        })
        .collect()
}

pub(super) fn available(room: &Room, need: &Need) -> Reply<Option<MemberId>> {
    room.agenda
        .iter()
        .find(|p| p.plan.id == need.point)
        .and_then(|p| p.needs.iter().find(|o| o.need == *need && p.available(o)))
        .map(|o| o.member.clone())
        .ok_or_else(|| RoomError::Refused("That question is no longer available.".into()))
}

pub(super) fn bind(room: &mut Room, need: &Need, member: &MemberId) -> Reply<()> {
    available(room, need)?;
    require(
        !need.rebuttal,
        "Only the person who objected can reply to the answer.",
    )?;
    let point = room.point_mut(&need.point)?;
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

pub(super) fn reserve(room: &mut Room, floor: &Floor, member: &MemberId, id: &str) -> Reply<()> {
    for need in &floor.needs {
        let binding = available(room, need)?;
        require(
            need.point == floor.point
                && need.stage == room.point_mut(&floor.point)?.stage
                && binding.as_ref().is_none_or(|m| m == member),
            "Choose one speaker and available questions at the same stage.",
        )?;
        let o = room.obligation_mut(need)?;
        o.member = Some(member.clone());
        o.grant = Some(id.to_owned());
    }
    room.requests.retain(|r| !floor.needs.contains(&r.need));
    Ok(())
}

pub(super) fn settle(
    room: &mut Room,
    grant: &Grant,
    disposition: Disposition,
    objections: Vec<String>,
) -> Reply<()> {
    for need in &grant.needs {
        let o = room.obligation_mut(need)?;
        require(
            o.grant.as_ref() == Some(&grant.key.grant) && o.settled.is_none(),
            "This reply has already been recorded.",
        )?;
        o.settled = Some(disposition.clone());
        if let (Some(id), Disposition::Said(seq)) = (&need.objection, &disposition) {
            let point = room.point_mut(&need.point)?;
            let b = point
                .objections
                .iter_mut()
                .find(|b| &b.id == id)
                .ok_or(RoomError::Conflict)?;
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
            let point = room.point_mut(&need.point)?;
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

impl Room {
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
            .ok_or_else(|| RoomError::Refused("Choose a point on the agenda.".into()))
    }
    pub(super) fn obligation_mut(&mut self, need: &Need) -> Reply<&mut Obligation> {
        self.point_mut(&need.point)?
            .needs
            .iter_mut()
            .find(|o| o.need == *need)
            .ok_or(RoomError::Conflict)
    }
}
