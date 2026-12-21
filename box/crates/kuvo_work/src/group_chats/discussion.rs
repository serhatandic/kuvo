//! Host transitions. No network or model work runs while changing a group chat.
use super::{rules::require, runner::Host, *};
use crate::work::stalls::SILENT_TURN;
use kuvo_protocol::routes::types::{
    GetKuvoGroupChatsCandidatesStatus200CandidatesItemPersonMember as Pick,
    GetKuvoGroupChatsStatus200GroupChatsItemGroupChat as Address,
};
use sha2::{Digest, Sha256};

fn member_id(p: &Pick) -> MemberId {
    match p {
        Pick::Bot(b) => MemberId::Bot(b.bot.clone()),
        Pick::Session(s) => MemberId::Session(s.session.clone()),
    }
}

impl GroupChat {
    pub(super) fn post(
        &mut self,
        kind: MessageKind,
        author: Option<MemberId>,
        text: String,
    ) -> &mut Message {
        let sequence = self.messages.last().map_or(1, |m| m.sequence + 1);
        self.messages.push(Message {
            sequence,
            kind,
            author,
            text,
            at: self.updated_at,
            mentions: vec![],
            attachments: vec![],
            reply_to: None,
            result_id: None,
        });
        self.messages.last_mut().expect("posted")
    }

    pub(super) fn enqueue(&mut self, id: String, effect: Effect) {
        if !self.outbox.iter().any(|d| d.id == id) {
            self.outbox.push(Delivery {
                id,
                effect,
                status: DeliveryStatus::Pending,
                reason: None,
            });
        }
    }

    fn deadline(&self) -> u64 {
        self.updated_at
            .saturating_add(SILENT_TURN.as_millis() as u64)
    }

    pub(super) fn due(&self) -> Option<u64> {
        if self.state == GroupChatState::Closed {
            return None;
        }
        self.grant
            .iter()
            .map(|g| g.answer_by)
            .chain(self.members.iter().filter_map(|m| m.answer_by))
            .chain(
                self.checks
                    .iter()
                    .filter(|c| c.outcome.is_none())
                    .map(|c| c.wait.needed_by),
            )
            .min()
    }

    fn invite(
        &mut self,
        host: &dyn Host,
        spec: MemberSpec,
        source: Option<WorkSource>,
    ) -> Reply<AdmissionReceipt> {
        let operation = format!(
            "{}_admit_{}_{}",
            self.group_chat.id,
            self.revision,
            self.members.len()
        );
        let mut m = host.member(&self.group_chat, &spec, &operation)?;
        m.spec = spec;
        m.admission.operation = operation.clone();
        m.read_through = 0;
        m.answer_by = None;
        if let Some(id) = &m.admission.member
            && let Some(old) = self.member(id)
        {
            return Ok(old.admission.clone());
        }
        if matches!(m.admission.status, Admission::Starting | Admission::Pending)
            && self.state != GroupChatState::AwaitingPurpose
        {
            m.answer_by = Some(self.deadline());
            self.enqueue(
                operation.clone(),
                Effect::Admit(Invitation {
                    group_chat: self.group_chat.clone(),
                    operation,
                    leader: self.leader.clone(),
                    member: m.admission.member.clone().ok_or(GroupChatError::Missing)?,
                    computer: m.admission.computer.clone().ok_or(GroupChatError::Missing)?,
                    answer_by: self.deadline(),
                    work_source: source,
                }),
            );
        }
        if m.admission.status == Admission::Joined {
            require(
                m.admission.member.is_some()
                    && m.admission.computer.is_some()
                    && m.admission.conversation.is_some(),
                "The member’s conversation couldn’t be verified.",
            )?;
        }
        self.members.push(m.clone());
        Ok(m.admission)
    }

    fn admitted(&mut self, receipt: AdmissionReceipt) -> Reply<()> {
        let m = self
            .members
            .iter_mut()
            .find(|m| m.admission.operation == receipt.operation)
            .ok_or(GroupChatError::Conflict)?;
        if m.answer_by.is_none() {
            return Ok(());
        }
        require(
            matches!(receipt.status, Admission::Joined | Admission::Failed)
                && receipt.member == m.admission.member
                && receipt.computer == m.admission.computer
                && (receipt.status == Admission::Failed
                    || receipt.conversation.as_ref().is_some_and(|s| !s.is_empty())),
            "The invitation no longer matches this member.",
        )?;
        m.answer_by = None;
        m.unavailable = if receipt.status == Admission::Joined {
            None
        } else {
            receipt.reason.clone()
        };
        m.admission = receipt.clone();
        let name = m.name.clone();
        let joined = receipt.status == Admission::Joined;
        let text = if joined {
            format!("{name} joined the group chat.")
        } else {
            format!(
                "{name} couldn’t join. {}",
                receipt.reason.clone().unwrap_or_default()
            )
        };
        if let Some(d) = self.outbox.iter_mut().find(|d| d.id == receipt.operation) {
            d.status = if joined {
                DeliveryStatus::Accepted
            } else {
                DeliveryStatus::Failed
            };
            d.reason = receipt.reason;
        }
        self.post(
            if joined {
                MessageKind::Added
            } else {
                MessageKind::Notice
            },
            receipt.member,
            text,
        );
        Ok(())
    }

    fn revoke_grant(&mut self) {
        if let Some(g) = self.grant.take() {
            self.enqueue(format!("cancel_{}", g.key.grant), Effect::Cancel(g.key));
        }
        for o in self.agenda.iter_mut().flat_map(|p| &mut p.needs) {
            if o.settled.is_none() {
                o.grant = None
            }
        }
        for d in &mut self.outbox {
            if matches!(d.effect, Effect::Prompt(_)) && d.status == DeliveryStatus::Pending {
                d.status = DeliveryStatus::Failed;
                d.reason = Some("You interrupted the discussion.".into());
            }
        }
        self.mentions.clear();
    }

    fn stop_checks(&mut self) {
        for c in &mut self.checks {
            if c.outcome.is_none() {
                c.outcome = Some(CheckOutcome::Cancelled)
            }
        }
        // Closing the group chat retires the Observe deliveries with the other effects.
    }

    fn send(&mut self, host: &dyn Host, text: String, mentions: Vec<MemberId>) -> Reply<u64> {
        require(
            self.state != GroupChatState::Closed && !text.trim().is_empty(),
            "Send a message to an open group chat.",
        )?;
        let first = self.purpose.is_none();
        self.revoke_grant();
        let mut targets = vec![];
        for id in mentions {
            if !targets.contains(&id) {
                targets.push(id)
            }
        }
        let msg = self.post(MessageKind::User, None, text.clone());
        msg.mentions = targets.clone();
        let seq = msg.sequence;
        if first {
            self.purpose = Some(text);
            self.state = GroupChatState::Planning;
            // No deferred admissions run in an empty draft.
            let deferred = std::mem::take(&mut self.members);
            for m in deferred {
                if matches!(m.admission.status, Admission::Pending | Admission::Starting) {
                    self.invite(host, m.spec, None)?;
                } else {
                    self.members.push(m)
                }
            }
        } else {
            self.mentions = targets;
            self.state = if self.agenda.is_empty() {
                GroupChatState::Planning
            } else {
                GroupChatState::Discussing
            };
        }
        Ok(seq)
    }

    fn grant_id(&self) -> String {
        format!("{}_grant_{}", self.group_chat.id, self.revision)
    }

    fn grant(
        &mut self,
        host: &dyn Host,
        id: MemberId,
        kind: GrantKind,
        question: String,
        needs: Vec<Need>,
        grant: String,
    ) -> bool {
        let Some(m) = self.member(&id) else {
            return false;
        };
        if m.admission.status != Admission::Joined {
            return false;
        }
        // Refresh the pinned identity only at the boundary of a new grant.
        // In particular never provision the original fresh spec again.
        let spec = match &id {
            MemberId::Bot(id) => MemberSpec::Bot(id.clone()),
            MemberId::Session(id) => MemberSpec::Session(id.clone()),
        };
        let Ok(owner) = host.member(&self.group_chat, &spec, &m.admission.operation) else {
            return false;
        };
        if owner.admission.member.as_ref() != Some(&id)
            || owner.admission.status != Admission::Joined
            || owner.unavailable.is_some()
        {
            return false;
        }
        let (Some(computer), Some(conversation)) =
            (owner.admission.computer, owner.admission.conversation)
        else {
            return false;
        };
        let m = self
            .members
            .iter_mut()
            .find(|m| m.admission.member.as_ref() == Some(&id))
            .expect("joined member");
        if m.admission.conversation.as_ref() != Some(&conversation) {
            m.read_through = 0;
        }
        m.unavailable = None;
        m.admission.computer = Some(computer.clone());
        m.admission.conversation = Some(conversation.clone());
        m.computer_name = owner.computer_name;
        // A valid engine message ID, stable even across an unknown send
        // outcome. Include the host so two computers cannot share a mark.
        let stamp = ((self.updated_at << 12) | (self.revision & 0xfff)) & 0xffff_ffff_ffff;
        let unique = hex::encode(Sha256::digest(format!("{}:{grant}", self.group_chat.host)));
        let key = GrantKey {
            group_chat: self.group_chat.clone(),
            revision: self.revision,
            prompt: format!("msg_{stamp:012x}{}", &unique[..24]),
            grant: grant.clone(),
            member: id,
            computer,
            conversation,
        };
        let g = Grant {
            key,
            kind,
            question,
            needs,
            answer_by: self.deadline(),
        };
        self.grant = Some(g.clone());
        self.enqueue(grant, Effect::Prompt(g));
        true
    }

    fn drive(&mut self, host: &dyn Host) {
        if self.grant.is_some()
            || matches!(
                self.state,
                GroupChatState::Closed | GroupChatState::AwaitingPurpose | GroupChatState::WaitingForEvidence
            )
            || self.members.iter().any(|m| m.answer_by.is_some())
        {
            return;
        }
        // A combined add and floor reserves the need before admission.
        let reserved = self
            .agenda
            .iter()
            .flat_map(|p| &p.needs)
            .filter(|o| o.settled.is_none() && o.grant.is_some())
            .cloned()
            .collect::<Vec<_>>();
        if let Some(first) = reserved.first() {
            let question = self
                .messages
                .iter()
                .rev()
                .find(|m| m.kind == MessageKind::Question)
                .map(|m| m.text.clone())
                .unwrap_or_default();
            let needs = reserved.iter().map(|o| o.need.clone()).collect();
            if let (Some(member), Some(id)) = (&first.member, &first.grant)
                && self.grant(
                    host,
                    member.clone(),
                    GrantKind::Speak,
                    question,
                    needs,
                    id.clone(),
                )
            {
                return;
            }
            for o in reserved {
                if let Ok(saved) = self.obligation_mut(&o.need) {
                    saved.settled = Some(Disposition::Unavailable(Settlement::Unavailable));
                }
            }
            self.post(
                MessageKind::Notice,
                None,
                "The requested member is unavailable.".into(),
            );
        }
        while !self.mentions.is_empty() {
            let id = self.mentions.remove(0);
            let question = self
                .messages
                .iter()
                .rev()
                .find(|m| m.kind == MessageKind::User)
                .map(|m| m.text.clone())
                .unwrap_or_default();
            if self.grant(
                host,
                id.clone(),
                GrantKind::Mention,
                question,
                vec![],
                self.grant_id(),
            ) {
                return;
            }
            let name = self
                .member(&id)
                .map_or("The person you mentioned", |m| m.name.as_str());
            self.post(MessageKind::Notice, None, format!("{name} is unavailable."));
        }
        let choices = rules::eligible(self);
        let kind = match self.state {
            GroupChatState::Planning => GrantKind::Plan,
            GroupChatState::Discussing if !choices.is_empty() => GrantKind::Choose,
            _ => {
                self.state = GroupChatState::Recording;
                GrantKind::Record
            }
        };
        let mut question = self.purpose.clone().unwrap_or_default();
        if let Some(user) = self
            .messages
            .iter()
            .rev()
            .find(|m| m.kind == MessageKind::User)
            && user.text != question
        {
            question.push('\n');
            question.push_str(&user.text);
        }
        for p in &self.agenda {
            for b in &p.objections {
                question.push_str(&format!("\n{} — {} (message {})", b.id, b.text, b.message));
            }
        }
        if !self.grant(
            host,
            self.leader_id(),
            kind,
            question,
            choices,
            self.grant_id(),
        ) {
            result::partial(self, false, "The leader is unavailable.");
        }
    }

    fn take_grant(&mut self) -> Reply<Grant> {
        let g = self.grant.take().ok_or(GroupChatError::Conflict)?;
        if let Some(d) = self.outbox.iter_mut().find(|d| d.id == g.key.grant) {
            d.status = DeliveryStatus::Accepted
        }
        Ok(g)
    }

    fn record(&mut self, kind: GrantKind, reason: &str) {
        if kind == GrantKind::Record {
            result::partial(self, false, reason)
        } else {
            self.state = GroupChatState::Recording
        }
    }

    fn settle(&mut self, key: &GrantKey, outcome: Settlement) -> Reply<()> {
        if !self.grant.as_ref().is_some_and(|g| g.key == *key) {
            return Ok(());
        }
        let g = self.take_grant()?;
        if outcome != Settlement::Finished && outcome != Settlement::NoReply {
            self.enqueue(format!("cancel_{}", key.grant), Effect::Cancel(key.clone()));
        }
        let name = self
            .member(&key.member)
            .map_or("The speaker", |m| m.name.as_str());
        let reason = match outcome {
            Settlement::Finished | Settlement::NoReply => {
                format!("{name} didn’t leave a public reply.")
            }
            Settlement::Expired | Settlement::Stalled => format!("{name} missed the check-in."),
            Settlement::Cancelled => format!("{name} stopped."),
            Settlement::Unavailable | Settlement::Failed => format!("{name} couldn’t reply."),
        };
        if matches!(
            outcome,
            Settlement::Unavailable
                | Settlement::Failed
                | Settlement::Expired
                | Settlement::Stalled
        ) && let Some(m) = self
            .members
            .iter_mut()
            .find(|m| m.admission.member.as_ref() == Some(&key.member))
        {
            m.unavailable = Some(reason.clone());
        }
        self.post(
            MessageKind::Notice,
            Some(key.member.clone()),
            reason.clone(),
        );
        if matches!(g.kind, GrantKind::Speak | GrantKind::Mention) {
            rules::settle(self, &g, Disposition::Unavailable(outcome), vec![])?;
        } else if matches!(outcome, Settlement::Finished | Settlement::NoReply) {
            self.record(g.kind, &reason);
        } else {
            result::partial(self, false, &reason)
        }
        Ok(())
    }

    fn evidence(&mut self, op: &Evidence, outcome: CheckOutcome) {
        if self.state == GroupChatState::Closed {
            return;
        }
        let Some(c) = self
            .checks
            .iter_mut()
            .find(|c| c.wait.operation == *op && c.outcome.is_none())
        else {
            return;
        };
        let text = match &outcome {
            CheckOutcome::Completed(s) => format!("{} finished. {s}", op.event),
            CheckOutcome::Failed(s) => format!("{} failed. {s}", op.event),
            CheckOutcome::Lost => format!("{} could no longer be checked.", op.event),
            CheckOutcome::Cancelled => format!("{} was cancelled.", op.event),
            CheckOutcome::Overdue => format!("{} missed the check-in.", op.event),
        };
        c.outcome = Some(outcome);
        for d in &mut self.outbox {
            if d.effect == Effect::Observe(c.wait.clone()) {
                d.status = DeliveryStatus::Accepted
            }
        }
        self.post(MessageKind::Notice, None, text);
        self.state = GroupChatState::Discussing;
    }

    pub(super) fn expire(&mut self, host: &dyn Host) -> Reply<()> {
        let now = self.updated_at;
        for i in 0..self.members.len() {
            if self.members[i].answer_by.is_some_and(|by| now >= by) {
                let mut receipt = self.members[i].admission.clone();
                receipt.status = Admission::Failed;
                receipt.reason = Some("The invitation expired.".into());
                self.admitted(receipt)?;
            }
        }
        while let Some(c) = self
            .checks
            .iter()
            .find(|c| c.outcome.is_none() && c.wait.needed_by <= now)
        {
            self.evidence(&c.wait.operation.clone(), CheckOutcome::Overdue);
        }
        if let Some(g) = &self.grant
            && g.answer_by <= now
        {
            self.settle(&g.key.clone(), Settlement::Expired)?
        }
        self.drive(host);
        Ok(())
    }

    fn floor(
        &mut self,
        host: &dyn Host,
        mut f: Floor,
        source: Option<WorkSource>,
        added: bool,
    ) -> Reply<ToolOutcome> {
        let mut admissions = vec![];
        for a in &f.add {
            rules::available(self, &a.need)?;
            let before = self.members.len();
            let receipt = self.invite(host, a.member.clone(), source.clone())?;
            let id = receipt.member.as_ref().ok_or(GroupChatError::Missing)?;
            rules::bind(self, &a.need, id)?;
            if self.members.len() > before && receipt.status == Admission::Joined {
                let name = &self.members.last().expect("invited").name;
                self.post(
                    MessageKind::Added,
                    Some(id.clone()),
                    format!("{name} joined the group chat."),
                );
            }
            if f.member.is_none() && f.needs.contains(&a.need) {
                f.member = Some(id.clone())
            }
            admissions.push(receipt);
        }
        if let Some(d) = &f.decision {
            result::decision(self, d)?;
            require(
                d.point == f.point && f.needs.is_empty() && f.member.is_none(),
                "A decision ends the point.",
            )?;
        }
        let p = self.point_mut(&f.point)?;
        let to = if f.decision.is_some() {
            Stage::Record
        } else {
            f.stage
                .or_else(|| f.needs.first().map(|n| n.stage))
                .unwrap_or(p.stage)
        };
        let advanced = p.advance(to)?;
        if let Some(finding) = f.finding.as_ref().filter(|s| !s.trim().is_empty()) {
            p.findings.push(finding.clone());
        }
        if let Some(d) = &f.decision {
            p.decision = Some(d.clone())
        }
        if let Some(finding) = f.finding.as_ref().filter(|s| !s.trim().is_empty()) {
            self.post(MessageKind::Speech, Some(self.leader_id()), finding.clone());
        }
        if let Some(member) = &f.member {
            require(
                self.member(member).is_some() && !f.needs.is_empty(),
                "Choose a member and an outstanding question.",
            )?;
            let question = f
                .question
                .as_ref()
                .filter(|q| !q.trim().is_empty())
                .ok_or_else(|| GroupChatError::Refused("Give the speaker a question.".into()))?;
            rules::reserve(self, &f, member, &self.grant_id())?;
            let mut text = question.clone();
            for need in &f.needs {
                if let Some(id) = &need.objection
                    && let Some(b) = self
                        .agenda
                        .iter()
                        .find(|p| p.plan.id == f.point)
                        .and_then(|p| p.objections.iter().find(|b| &b.id == id))
                {
                    text.push_str(&format!("\n{}", b.text));
                    if need.rebuttal
                        && let Some(answer) =
                            self.messages.iter().find(|m| Some(m.sequence) == b.answer)
                    {
                        text.push_str(&format!("\n{}", answer.text));
                    }
                }
            }
            self.post(MessageKind::Question, Some(self.leader_id()), text);
        } else {
            require(
                advanced && f.needs.is_empty(),
                "Choose an outstanding question, advance the point or record the result.",
            )?;
        }
        let eligible = rules::eligible(self);
        self.requests.retain(|r| eligible.contains(&r.need));
        Ok(if added {
            ToolOutcome::Added {
                floor: f,
                admissions,
            }
        } else {
            ToolOutcome::Floor {
                floor: f,
                admissions,
            }
        })
    }

    fn wait(&mut self, host: &dyn Host, w: Wait) -> Reply<ToolOutcome> {
        rules::available(self, &w.need)?;
        require(
            w.need.objection.is_none()
                && w.needed_by > self.updated_at
                && !w.operation.event.trim().is_empty()
                && !w.operation.computer.is_empty()
                && !self
                    .checks
                    .iter()
                    .any(|c| c.wait.operation.event == w.operation.event)
                && host.running(self, &w),
            "This check isn’t running or has already been used.",
        )?;
        self.point_mut(&w.need.point)?.advance(w.need.stage)?;
        self.obligation_mut(&w.need)?.settled =
            Some(Disposition::Evidence(w.operation.event.clone()));
        self.checks.push(Check {
            wait: w.clone(),
            outcome: None,
        });
        self.requests.retain(|r| r.need != w.need);
        self.state = GroupChatState::WaitingForEvidence;
        self.enqueue(
            format!("{}_check_{}", self.group_chat.id, self.revision),
            Effect::Observe(w.clone()),
        );
        Ok(ToolOutcome::Waiting { wait: w })
    }

    fn act(&mut self, host: &dyn Host, call: ToolCall, g: &Grant) -> Reply<ToolOutcome> {
        let speaking = matches!(g.kind, GrantKind::Speak | GrantKind::Mention);
        if !speaking && call.member != self.leader_id() {
            return Err(GroupChatError::Conflict);
        }
        match call.tool {
            GroupChatTool::GroupChatSay(s) => {
                require(
                    !s.text.trim().is_empty()
                        && s.reply_to
                            .is_none_or(|seq| self.messages.iter().any(|m| m.sequence == seq)),
                    "Give a public reply to a message in this group chat.",
                )?;
                let msg = self.post(MessageKind::Speech, Some(call.member), s.text);
                msg.reply_to = s.reply_to;
                let sequence = msg.sequence;
                if speaking {
                    rules::settle(self, g, Disposition::Said(sequence), s.objections)?
                } else {
                    self.record(g.kind, "The leader didn’t write a result.")
                }
                Ok(ToolOutcome::Said { sequence })
            }
            GroupChatTool::GroupChatPass {} => {
                self.post(MessageKind::Pass, Some(call.member), String::new());
                if speaking {
                    rules::settle(self, g, Disposition::Passed, vec![])?
                } else {
                    self.record(g.kind, "The leader passed.")
                }
                Ok(ToolOutcome::Passed)
            }
            _ if speaking => Err(GroupChatError::Conflict),
            GroupChatTool::GroupChatFinish(f) => Ok(ToolOutcome::Finished {
                result: result::finish(self, f, host)?,
            }),
            GroupChatTool::GroupChatPlan(plan)
                if g.kind == GrantKind::Plan
                    || (!self.agenda.is_empty() && plan.scope_message.is_some()) =>
            {
                Ok(ToolOutcome::Planned {
                    points: rules::plan(self, plan)?,
                })
            }
            _ if g.kind == GrantKind::Record => Err(GroupChatError::Refused(
                "Only the result is left to write.".into(),
            )),
            GroupChatTool::GroupChatFloor(f) => self.floor(host, f, call.work_source, false),
            GroupChatTool::GroupChatAdd(mut a) => {
                a.floor.add.extend(a.additions);
                self.floor(host, a.floor, call.work_source, true)
            }
            GroupChatTool::GroupChatWait(w) => self.wait(host, w),
            _ => Err(GroupChatError::Conflict),
        }
    }

    fn tool(&mut self, host: &dyn Host, call: ToolCall) -> Reply<ToolOutcome> {
        let m = self.member(&call.member).ok_or(GroupChatError::Conflict)?;
        require(
            m.admission.status == Admission::Joined
                && m.admission.computer.as_ref() == Some(&call.computer)
                && m.admission.conversation.as_ref() == Some(&call.conversation),
            "This conversation isn’t a member of the group chat.",
        )?;
        match &call.tool {
            GroupChatTool::GroupChatRead(read) if read.group_chat == self.group_chat => {
                return Ok(ToolOutcome::Read {
                    page: page(self, &call.member, read.after),
                });
            }
            GroupChatTool::GroupChatRequestFloor(r) if r.group_chat == self.group_chat => {
                require(
                    r.point == r.need.point
                        && !r.reason.trim().is_empty()
                        && rules::eligible(self).contains(&r.need)
                        && rules::available(self, &r.need)?.is_none_or(|id| id == call.member),
                    "Ask about an outstanding question for this member.",
                )?;
                if !self
                    .requests
                    .iter()
                    .any(|old| old.point == r.point && old.reason == r.reason && old.need == r.need)
                    && !self.messages.iter().any(|m| {
                        m.kind == MessageKind::Request
                            && m.author.as_ref() == Some(&call.member)
                            && self
                                .requests
                                .iter()
                                .any(|q| q.point == r.point && q.reason == m.text)
                    })
                {
                    self.post(MessageKind::Request, Some(call.member), r.reason.clone());
                    self.requests.push(r.clone());
                }
                return Ok(ToolOutcome::Requested {
                    need: r.need.clone(),
                });
            }
            _ => {}
        }
        let key = call.grant.as_ref().ok_or(GroupChatError::Conflict)?;
        if self.grant.as_ref().map(|g| &g.key) != Some(key)
            || key.member != call.member
            || key.prompt != call.prompt
            || key.computer != call.computer
            || key.conversation != call.conversation
        {
            return Err(GroupChatError::Conflict);
        }
        let g = self.take_grant()?;
        // Reject an invalid choice atomically. A bad scheduling decision
        // spends the leader's prompt and leaves only recording.
        let mut candidate = self.clone();
        let wait = if let GroupChatTool::GroupChatWait(w) = &call.tool {
            Some(w.clone())
        } else {
            None
        };
        match candidate.act(host, call, &g) {
            Ok(outcome) => {
                *self = candidate;
                Ok(outcome)
            }
            Err(e)
                if !matches!(g.kind, GrantKind::Speak | GrantKind::Mention)
                    && matches!(
                        e,
                        GroupChatError::Refused(_) | GroupChatError::Conflict | GroupChatError::Missing
                    ) =>
            {
                if let Some(w) = wait {
                    let text = format!("Couldn’t wait for {}. {e}", w.operation.event);
                    if rules::available(self, &w.need).is_ok() {
                        self.obligation_mut(&w.need)?.settled =
                            Some(Disposition::Unavailable(Settlement::Unavailable));
                        self.point_mut(&w.need.point)?.findings.push(text.clone());
                    }
                    self.post(MessageKind::Notice, None, text);
                }
                self.record(g.kind, "The leader couldn’t record a valid result.");
                Ok(ToolOutcome::Refused {
                    reason: e.to_string(),
                    end: self.result.as_ref().map(|r| r.end),
                })
            }
            Err(e) => Err(e),
        }
    }

    fn client(
        &mut self,
        host: &dyn Host,
        c: ClientCommand,
        operation: String,
    ) -> Reply<ClientReceipt> {
        let group_chat = Address {
            host: self.group_chat.host.clone(),
            id: self.group_chat.id.to_string(),
        };
        let sequence = match c {
            ClientCommand::Create(c) if c.host == group_chat.host && self.revision == 1 => {
                self.invite(host, MemberSpec::Bot(self.leader.clone()), None)?;
                for pick in c.members.unwrap_or_default() {
                    let spec = match member_id(&pick) {
                        MemberId::Bot(id) => MemberSpec::Bot(id),
                        MemberId::Session(id) => MemberSpec::Session(id),
                    };
                    self.invite(host, spec, None)?;
                }
                None
            }
            ClientCommand::Send(c) if c.group_chat == group_chat => Some(
                self.send(
                    host,
                    c.text,
                    c.mentions.iter().flatten().map(member_id).collect(),
                )?
                .into(),
            ),
            ClientCommand::Stop(c) if c.group_chat == group_chat => {
                if self.state != GroupChatState::Closed {
                    self.revoke_grant();
                    self.stop_checks();
                    result::partial(self, true, "The discussion stopped.");
                }
                None
            }
            ClientCommand::Viewed(c) if c.group_chat == group_chat => {
                let through = c
                    .through
                    .as_u64()
                    .filter(|t| *t <= self.messages.last().map_or(0, |m| m.sequence))
                    .ok_or(GroupChatError::Conflict)?;
                self.viewed_through = self.viewed_through.max(through);
                None
            }
            ClientCommand::StartWork(c)
                if c.group_chat == group_chat
                    && c.revision.as_u64() == Some(self.revision - 1)
                    && self.result.as_ref().is_some_and(|r| r.id == c.result_id) =>
            {
                work::start(self, host, work::Start::User)?;
                None
            }
            _ => return Err(GroupChatError::Conflict),
        };
        Ok(ClientReceipt {
            operation,
            group_chat: Some(group_chat),
            status: DeliveryStatus::Accepted,
            revision: Some(self.revision.into()),
            sequence,
            words: None,
        })
    }

    fn open(&mut self, host: &dyn Host, call: ToolCall, open: Open) -> Reply<ToolOutcome> {
        require(
            !open.purpose.trim().is_empty()
                && !open.name.trim().is_empty()
                && call.computer == self.group_chat.host
                && call.grant.is_none(),
            "Give the group chat a name and a purpose on the leader’s computer.",
        )?;
        self.name = open.name;
        self.purpose = Some(open.purpose);
        self.item = open
            .item
            .map(|number| host.item(&call, number))
            .transpose()?;
        let leader = self.invite(host, MemberSpec::Bot(self.leader.clone()), None)?;
        require(
            leader.member.as_ref() == Some(&call.member)
                && leader.conversation.as_ref() == Some(&call.conversation)
                && leader.computer.as_ref() == Some(&call.computer)
                && leader.status == Admission::Joined,
            "Only the leader can open this group chat.",
        )?;
        for spec in open.members {
            self.invite(host, spec, call.work_source.clone())?;
        }
        Ok(ToolOutcome::Opened {
            link: format!("kuvo://group_chats/{}", self.group_chat.id),
            admissions: self.members.iter().map(|m| m.admission.clone()).collect(),
        })
    }

    fn delivered(&mut self, key: &GrantKey, through: u64) -> Reply<()> {
        if !self.grant.as_ref().is_some_and(|g| g.key == *key) {
            return Ok(());
        }
        require(
            through <= self.messages.last().map_or(0, |m| m.sequence),
            "This message hasn’t been published.",
        )?;
        if let Some(m) = self
            .members
            .iter_mut()
            .find(|m| m.admission.member.as_ref() == Some(&key.member))
        {
            m.read_through = m.read_through.max(through);
        }
        if let Some(d) = self.outbox.iter_mut().find(|d| d.id == key.grant) {
            d.status = DeliveryStatus::Accepted
        }
        Ok(())
    }

    fn delivery(&mut self, d: Delivery) -> Reply<()> {
        let old = self
            .outbox
            .iter_mut()
            .find(|old| old.id == d.id && old.effect == d.effect)
            .ok_or(GroupChatError::Conflict)?;
        if old.status != DeliveryStatus::Pending {
            return Ok(());
        }
        *old = d.clone();
        if d.status == DeliveryStatus::Failed {
            match d.effect {
                Effect::Admit(invitation) => {
                    let mut r = self
                        .member(&invitation.member)
                        .ok_or(GroupChatError::Conflict)?
                        .admission
                        .clone();
                    r.status = Admission::Failed;
                    r.reason = d.reason;
                    self.admitted(r)?;
                }
                Effect::Prompt(g) => self.settle(&g.key, Settlement::Failed)?,
                Effect::Observe(w) => self.evidence(&w.operation, CheckOutcome::Lost),
                Effect::Task(id) => {
                    let mut task = self
                        .tasks
                        .iter()
                        .find(|t| t.id == id)
                        .ok_or(GroupChatError::Conflict)?
                        .clone();
                    task.status = TaskStatus::Refused;
                    task.report = d.reason;
                    work::report(self, task)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn apply(&mut self, host: &dyn Host, c: Command) -> Reply<Outcome> {
        let outcome = match c {
            Command::Client { command, .. } => {
                let operation = client_operation(&command).to_owned();
                Outcome::Receipt(Response::Client(self.client(host, command, operation)?))
            }
            Command::Tool(call) => {
                let operation = call.operation.clone();
                let outcome = match call.tool.clone() {
                    GroupChatTool::GroupChatOpen(open) if self.revision == 1 => {
                        self.open(host, call, open)?
                    }
                    _ => self.tool(host, call)?,
                };
                Outcome::Receipt(Response::Tool(ToolReceipt {
                    operation,
                    group_chat: self.group_chat.clone(),
                    revision: self.revision,
                    outcome,
                }))
            }
            other => {
                match other {
                    Command::Admitted(r) => self.admitted(r)?,
                    Command::Delivered { key, through } => self.delivered(&key, through)?,
                    Command::Settled { key, outcome } => self.settle(&key, outcome)?,
                    Command::Evidence { operation, outcome } => self.evidence(&operation, outcome),
                    Command::Delivery(d) => self.delivery(d)?,
                    Command::Task(task) => work::report(self, task)?,
                    Command::Resume => {}
                    _ => unreachable!(),
                }
                Outcome::Applied
            }
        };
        self.drive(host);
        Ok(outcome)
    }
}

pub(super) fn client_operation(c: &ClientCommand) -> &str {
    match c {
        ClientCommand::Create(c) => &c.operation,
        ClientCommand::Send(c) => &c.operation,
        ClientCommand::Viewed(c) => &c.operation,
        ClientCommand::Stop(c) => &c.operation,
        ClientCommand::StartWork(c) => &c.operation,
    }
}

pub(super) fn new(group_chat: GroupChatRef, c: &Command, now: u64) -> Reply<GroupChat> {
    let (leader, creator, state) = match c {
        Command::Client {
            command: ClientCommand::Create(create),
            ..
        } => (
            create.leader.clone(),
            Creator::User,
            GroupChatState::AwaitingPurpose,
        ),
        Command::Tool(ToolCall {
            member: MemberId::Bot(id),
            tool: GroupChatTool::GroupChatOpen(_),
            ..
        }) => (id.clone(), Creator::Bot(id.clone()), GroupChatState::Planning),
        _ => return Err(GroupChatError::Missing),
    };
    Ok(GroupChat {
        kuvo: 1,
        group_chat,
        creator,
        leader,
        name: "New Group Chat".into(),
        item: None,
        purpose: None,
        created_at: now,
        updated_at: now,
        revision: 0,
        state,
        members: vec![],
        agenda: vec![],
        messages: vec![],
        viewed_through: 0,
        mentions: vec![],
        grant: None,
        requests: vec![],
        checks: vec![],
        result: None,
        tasks: vec![],
        outbox: vec![],
        receipts: vec![],
    })
}

pub fn page(group_chat: &GroupChat, reader: &MemberId, after: u64) -> ReadPage {
    let mut rows = group_chat.messages.iter().filter(|m| m.sequence > after);
    let messages = rows.by_ref().take(100).cloned().collect::<Vec<_>>();
    let through = messages.last().map_or(after, |m| m.sequence);
    let eligible = rules::eligible(group_chat);
    ReadPage {
        group_chat: group_chat.group_chat.clone(),
        revision: group_chat.revision,
        state: group_chat.state,
        purpose: group_chat.purpose.clone(),
        members: group_chat
            .members
            .iter()
            .filter_map(|m| {
                Some(ReaderMember {
                    member: m.admission.member.clone()?,
                    name: m.name.clone(),
                    computer: m.admission.computer.clone()?,
                    available: m.admission.status == Admission::Joined && m.unavailable.is_none(),
                })
            })
            .collect(),
        points: group_chat.agenda.iter().map(|p| p.plan.clone()).collect(),
        question: group_chat.grant.as_ref().map(|g| g.question.clone()),
        requests: group_chat
            .requests
            .iter()
            .filter(|r| reader == &group_chat.leader_id() && eligible.contains(&r.need))
            .cloned()
            .collect(),
        eligible,
        messages,
        through,
        more: rows.next().is_some(),
        result: group_chat.result.clone(),
    }
}

pub fn prompt_page(group_chat: &GroupChat, g: &Grant) -> ReadPage {
    page(
        group_chat,
        &g.key.member,
        group_chat.member(&g.key.member).map_or(0, |m| m.read_through),
    )
}
