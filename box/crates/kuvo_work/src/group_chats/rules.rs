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
        missed: vec![],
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

/// `fresh` is a plan the leader makes in a turn of its own, outside the group chat.
pub(super) fn plan(group_chat: &mut GroupChat, mut plan: Plan, fresh: bool) -> Reply<Vec<Point>> {
    let scope = plan.scope_message;
    if !group_chat.agenda.is_empty() {
        require(
            fresh || scope.is_some_and(|scope| group_chat.scopes.contains(&scope)),
            "Only a new message can change what is discussed. Give its sequence as scope_message.",
        )?;
    }
    if let Some(scope) = scope {
        group_chat.scopes.retain(|s| *s > scope);
    }
    group_chat.alone = 0;
    group_chat.again = None;
    if plan.points.is_empty() && !group_chat.agenda.is_empty() {
        // Taken up again as it stands.
        plan.points = group_chat.agenda.iter().filter(|p| fresh && p.recorded.is_none()).map(|p| p.plan.clone()).collect();
        require(!plan.points.is_empty(), "Name the points that changed.")?;
    } else if plan.points.is_empty() {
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
    for point in &mut plan.points {
        require(
            !point.id.trim().is_empty()
                && ids.insert(point.id.clone())
                && !point.question.trim().is_empty(),
            "Each point needs a different ID and a question.",
        )?;
        // Named again from a turn of its own, a point that's still open goes on where it was.
        let open = group_chat.agenda.iter().find(|p| p.plan.id == point.id && p.recorded.is_none())
            .filter(|p| fresh && (scope.is_none() || kuvo_engine::folded(&p.plan.question) == kuvo_engine::folded(&point.question)))
            .cloned();
        if let Some(open) = &open {
            open.name_as_before(point);
        }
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
            recorded: None,
        };
        let entry = match open {
            Some(open) => open.taken_up(entry),
            None => {
                group_chat.go_without(|r| r.needs.iter().any(|n| n.point == point.id));
                group_chat.requests.retain(|r| r.point != point.id);
                entry
            }
        };
        if let Some(previous) = group_chat.agenda.iter_mut().find(|p| p.plan.id == point.id) {
            *previous = entry;
        } else {
            group_chat.agenda.push(entry);
        }
    }
    if let Some(name) = plan.name.filter(|n| !group_chat.named && !n.trim().is_empty()) {
        group_chat.name = name
    }
    Ok(plan.points)
}

impl AgendaPoint {
    /// Who was asked for what `source` is to say or said it, else who it's kept for.
    fn whose<'a>(&'a self, source: &'a Source) -> Option<&'a MemberId> {
        self.asked_for(&source.id).and_then(|o| o.member.as_ref()).or(source.member.as_ref())
    }

    fn asked_for(&self, source: &str) -> Option<&Obligation> {
        self.needs.iter().find(|o| o.need.source == source && o.need.objection.is_none() && (o.grant.is_some() || o.settled.is_some()))
    }

    /// `point` names this one again. A source is the one its member had here, whatever it's called
    /// now, else the one of that name nobody else spoke for. One that was asked stays though it
    /// isn't named.
    fn name_as_before(&self, point: &mut Point) {
        let mut before = self.plan.sources.clone();
        let mut take = |source: &mut Source, same: &dyn Fn(&Source, &Source) -> bool| {
            let Some(at) = before.iter().position(|old| same(old, source)) else { return false };
            let old = before.remove(at);
            source.id = old.id;
            source.member = source.member.take().or(old.member);
            true
        };
        let theirs = |old: &Source, new: &Source| new.member.is_some() && self.whose(old) == new.member.as_ref();
        let open = |old: &Source, new: &Source| old.id == new.id && (new.member.is_none() || self.asked_for(&old.id).is_none());
        let mut new = vec![];
        for source in &mut point.sources {
            if !take(source, &|old, new| old.id == new.id && theirs(old, new)) && !take(source, &theirs) {
                new.push(source);
            }
        }
        new.retain_mut(|source| !take(source, &open));
        for source in new {
            while self.plan.sources.iter().any(|old| old.id == source.id) {
                source.id.push_str("_new");
            }
        }
        let begun = |source: &Source| self.needs.iter().any(|o| o.need.source == source.id && (o.grant.is_some() || o.settled.is_some() || !o.missed.is_empty()));
        point.sources.extend(before.into_iter().filter(begun));
    }

    /// This point as `named` has it now, with who was asked and what they said. Whoever didn't
    /// answer can be asked again, and someone new is asked before it goes on.
    fn taken_up(mut self, named: Self) -> Self {
        self.needs.retain(|o| named.plan.sources.iter().any(|source| source.id == o.need.source));
        for o in self.needs.iter_mut().filter(|o| o.settled.is_none()) {
            o.missed.iter_mut().for_each(|missed| missed.again = true);
        }
        for new in named.needs {
            match self.needs.iter_mut().find(|o| o.need == new.need) {
                Some(o) if o.grant.is_none() && o.settled.is_none() => o.member = new.member,
                Some(_) => {}
                None => {
                    self.needs.push(new);
                    self.stage = Stage::Gather;
                    self.decision = None;
                }
            }
        }
        self.plan = named.plan;
        self.scope_message = named.scope_message.or(self.scope_message);
        self
    }

    fn available(&self, o: &Obligation) -> bool {
        o.grant.is_none()
            && o.settled.is_none()
            && !(o.need.rebuttal && o.missed.iter().any(|missed| !missed.again))
            // One question at a time for each source.
            && !(o.need.objection.is_none()
                && self.needs.iter().any(|other| {
                    other.need.source == o.need.source
                        && other.need.objection.is_none()
                        && other.grant.is_some()
                        && other.settled.is_none()
                }))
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
            "This point has moved on. Choose one of the eligible questions.",
        )?;
        let changed = to != self.stage;
        self.stage = to;
        Ok(changed)
    }
}

pub fn eligible(group_chat: &GroupChat) -> Vec<Need> {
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

/// What a question to `member` is for where the leader didn't say: the need at that stage that's
/// theirs, else the only one that's nobody's yet.
pub(super) fn asked_of(group_chat: &GroupChat, point: &str, stage: Option<Stage>, member: &MemberId) -> Option<Need> {
    let p = group_chat.agenda.iter().find(|p| p.plan.id == point)?;
    let open = || {
        p.needs.iter().filter(|o| p.available(o) && o.need.objection.is_none() && o.need.stage == stage.unwrap_or(p.stage))
    };
    let mut nobodys = open().filter(|o| o.member.is_none());
    open()
        .find(|o| o.member.as_ref() == Some(member))
        .or_else(|| nobodys.next().filter(|_| nobodys.next().is_none()))
        .map(|o| o.need.clone())
}

/// Why a question can't be asked without its need, with the ones there are.
pub(super) fn which_need(group_chat: &GroupChat, point: &str) -> String {
    let open: Vec<Need> = eligible(group_chat).into_iter().filter(|need| need.point == point).collect();
    if open.is_empty() {
        return "Nothing is left to ask on this point. Move it on with stage, record a decision, or write the result.".into();
    }
    format!("Say in needs which of these the question is for: {}", serde_json::to_string(&open).unwrap_or_default())
}

pub(super) fn available(group_chat: &GroupChat, need: &Need) -> Reply<Option<MemberId>> {
    group_chat.agenda
        .iter()
        .find(|p| p.plan.id == need.point)
        .and_then(|p| p.needs.iter().find(|o| o.need == *need && p.available(o)))
        .map(|o| o.member.clone())
        .ok_or_else(|| GroupChatError::Refused("That question is no longer available. Choose one of the eligible ones.".into()))
}

/// What a point still needs before it moves on, is decided or goes in a result.
/// The same list serves all three. `asking` is what this very choice asks.
/// An answer, a pass, evidence or someone who didn't answer all settle it: the
/// gap is recorded, and one contribution is never asked for twice.
pub(super) fn outstanding(group_chat: &GroupChat, point: &str, asking: &[Need]) -> Vec<String> {
    let Some(p) = group_chat.agenda.iter().find(|p| p.plan.id == point) else {
        return vec![];
    };
    if p.recorded.is_some() {
        return vec![];
    }
    let mut left = vec![];
    for source in p.plan.sources.iter().filter(|s| s.essential) {
        let needs = || {
            p.needs
                .iter()
                .filter(|o| o.need.source == source.id && o.need.objection.is_none())
        };
        if needs().any(|o| {
            o.settled.is_some() || !o.missed.is_empty() || asking.contains(&o.need)
        }) {
            continue;
        }
        let asked = needs().any(|o| o.grant.is_some());
        let what = if asked { "hasn’t answered yet" } else { "hasn’t been asked yet" };
        left.push(format!("{} {what}.", source.role));
    }
    for o in p.needs.iter().filter(|o| o.need.rebuttal) {
        let answered = p
            .objections
            .iter()
            .any(|b| Some(&b.id) == o.need.objection.as_ref() && b.answer.is_some());
        if answered && o.settled.is_none() && o.missed.is_empty() && !asking.contains(&o.need) {
            let name = o.member.as_ref().and_then(|m| group_chat.member(m)).map_or("Whoever objected", |m| &m.name);
            left.push(format!("{name} can still reply to the answer to its objection."));
        }
    }
    for c in &group_chat.checks {
        if c.outcome.is_none() && c.wait.need.point == point {
            left.push(format!("The check {} is still running.", c.wait.operation.event));
        }
    }
    left
}

pub(super) fn settled(group_chat: &GroupChat, point: &str, asking: &[Need]) -> Reply<()> {
    let left = outstanding(group_chat, point, asking);
    require(left.is_empty(), &format!("Not yet. {}", left.join(" ")))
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
    let said = group_chat
        .messages
        .iter()
        .rev()
        .find(|m| m.kind == MessageKind::User)
        .map_or(0, |m| m.sequence);
    for need in &floor.needs {
        let binding = available(group_chat, need)?;
        require(
            !group_chat
                .obligation_mut(need)?
                .missed
                .iter()
                .any(|m| m.member.as_ref() == Some(member) && m.message >= said && !m.again),
            "That member didn’t answer this. Ask someone else, or record the question as open.",
        )?;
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

/// They didn't answer. The question stays open for someone else, and for them too where they did and
/// it couldn't be posted (`again`).
pub(super) fn miss(group_chat: &mut GroupChat, needs: &[Need], member: &MemberId, how: Settlement, again: bool) {
    let message = group_chat.messages.last().map_or(0, |m| m.sequence);
    if !needs.is_empty() && group_chat.alone < discussion::ALONE {
        group_chat.alone = (group_chat.alone + 1).min(discussion::ALONE - 1);
    }
    for need in needs {
        if let Ok(o) = group_chat.obligation_mut(need) {
            o.grant = None;
            o.missed.push(Miss { member: Some(member.clone()), how, message, again });
        }
        let Ok(point) = group_chat.point_mut(&need.point) else {
            continue;
        };
        if need.rebuttal {
            continue;
        }
        if let Some(source) = point.plan.sources.iter_mut().find(|s| s.id == need.source) {
            source.member = None;
        }
        for o in &mut point.needs {
            if o.need.source == need.source && o.settled.is_none() && !o.need.rebuttal {
                o.member = None;
            }
        }
    }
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
    /// An agent may call a member by its name or its conversation's address, as when it opened the
    /// chat. Where that's only one of them it becomes that member's ID; else it stays as it was.
    pub(super) fn pin_members(&self, tool: &mut GroupChatTool) {
        let named: Vec<&mut MemberId> = match tool {
            GroupChatTool::GroupChatPlan(plan) => {
                plan.points.iter_mut().flat_map(|point| &mut point.sources).filter_map(|source| source.member.as_mut()).collect()
            }
            GroupChatTool::GroupChatFloor(floor) => floor.member.iter_mut().collect(),
            GroupChatTool::GroupChatAdd(add) => add.floor.member.iter_mut().collect(),
            GroupChatTool::GroupChatPart(part) => part.to.iter_mut().collect(),
            GroupChatTool::GroupChatFinish(finish) => {
                let suggested = finish.open.iter_mut().flat_map(|open| &mut open.suggestions).filter_map(|said| said.by.as_mut());
                suggested.chain(finish.assignments.iter_mut().flat_map(|part| std::iter::once(&mut part.member).chain(&mut part.depends_on))).collect()
            }
            _ => vec![],
        };
        for id in named {
            if self.member(id).is_some() {
                continue;
            }
            let (MemberId::Bot(given) | MemberId::Session(given)) = &*id;
            let called = kuvo_engine::folded(given);
            let mut found = self.members.iter()
                .filter(|m| m.admission.conversation.as_deref() == Some(given.trim()) || kuvo_engine::folded(&m.name) == called)
                .filter_map(|m| m.admission.member.as_ref());
            if let (Some(one), None) = (found.next(), found.next()) {
                *id = one.clone();
            }
        }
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
