//! Host transitions. No network or model work runs while changing a group chat.
use super::{rules::require, runner::Host, *};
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

/// How many turns in a row a chat gives its leader while nobody answers. Whatever the leader
/// tries, it then waits for the person.
pub(super) const ALONE: u32 = 5;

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
            files: vec![],
            reply_to: None,
            result_id: None,
            answers: None,
            turn: None,
        });
        self.messages.last_mut().expect("posted")
    }

    pub(super) fn enqueue(&mut self, id: String, effect: Effect) {
        if !self.outbox.iter().any(|d| d.id == id) {
            self.outbox.push(Delivery {
                id,
                effect,
                title: None,
                status: DeliveryStatus::Pending,
                reason: None,
            });
        }
    }

    /// Only a check the leader waits for has a time of its own.
    pub(super) fn due(&self) -> Option<u64> {
        self.checks
            .iter()
            .filter(|c| c.outcome.is_none())
            .map(|c| c.wait.needed_by)
            .min()
    }

    fn last(&self) -> u64 {
        self.messages.last().map_or(0, |m| m.sequence)
    }

    pub(super) fn name_of(&self, id: &MemberId) -> &str {
        self.member(id).map(|m| m.name.as_str()).filter(|name| !name.is_empty()).unwrap_or("The member")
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
        m.invited_at = None;
        // A session that couldn't start is the same member when it's invited again, though each
        // invitation reserves another conversation for it.
        let known = self.members.iter().position(|old| {
            old.admission.member.is_some() && old.admission.member == m.admission.member
                || old.admission.status == Admission::Failed
                    && matches!(old.spec, MemberSpec::Fresh(_))
                    && old.spec == m.spec
        });
        if let Some(i) = known
            && self.members[i].admission.status != Admission::Failed
        {
            return Ok(self.members[i].admission.clone());
        }
        if matches!(m.admission.status, Admission::Starting | Admission::Pending)
            && self.state != GroupChatState::AwaitingPurpose
        {
            m.invited_at = Some(self.updated_at);
            self.enqueue(
                operation.clone(),
                Effect::Admit(Invitation {
                    group_chat: self.group_chat.clone(),
                    operation,
                    leader: self.leader.clone(),
                    member: m.admission.member.clone().ok_or(GroupChatError::Missing)?,
                    computer: m.admission.computer.clone().ok_or(GroupChatError::Missing)?,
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
        // One that couldn't join before is invited anew, in its old place.
        match known {
            Some(i) => {
                let old = std::mem::replace(&mut self.members[i], m.clone());
                self.renamed(&old.admission.member, &m.admission.member);
            }
            None => self.members.push(m.clone()),
        }
        Ok(m.admission)
    }

    /// What's said of a member stays true of it under its new conversation.
    fn renamed(&mut self, old: &Option<MemberId>, new: &Option<MemberId>) {
        let missed = self.agenda.iter_mut().flat_map(|p| &mut p.needs).flat_map(|o| &mut o.missed).map(|m| &mut m.member);
        for id in missed.chain(self.messages.iter_mut().map(|m| &mut m.author)) {
            if id.is_some() && id == old {
                id.clone_from(new);
            }
        }
    }

    fn joined(&self) -> impl Iterator<Item = &MemberId> {
        self.members.iter()
            .filter(|m| m.admission.status == Admission::Joined)
            .filter_map(|m| m.admission.member.as_ref())
    }

    fn admitted(&mut self, receipt: AdmissionReceipt) -> Reply<()> {
        let m = self
            .members
            .iter_mut()
            .find(|m| m.admission.operation == receipt.operation)
            .ok_or(GroupChatError::Conflict)?;
        if m.invited_at.is_none() {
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
        m.invited_at = None;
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
            receipt.member.clone(),
            text,
        );
        if let (false, Some(member)) = (joined, receipt.member) {
            self.release(&member, Settlement::Unavailable);
        }
        Ok(())
    }

    /// Questions kept for someone who won't join go back to the leader.
    pub(super) fn release(&mut self, member: &MemberId, how: Settlement) {
        let (gone, kept): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.reserved).into_iter().partition(|r| r.member == *member);
        self.reserved = kept;
        for r in &gone {
            rules::miss(self, &r.needs, member, how, false);
            self.leader_due = true;
        }
        self.asked.retain_mut(|a| {
            let before = a.to.len();
            a.to.retain(|id| id != member);
            self.leader_due |= a.to.len() != before;
            before == 0 || !a.to.is_empty()
        });
    }

    /// Questions kept for someone still joining that the leader no longer waits for.
    pub(super) fn go_without(&mut self, which: impl Fn(&Reserved) -> bool) {
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.reserved).into_iter().partition(which);
        self.reserved = kept;
        for r in gone {
            rules::miss(self, &r.needs, &r.member, Settlement::Skipped, false);
            let text = format!("The chat went on without {}.", self.name_of(&r.member));
            self.post(MessageKind::Notice, Some(r.member), text);
        }
    }

    /// Asked by you or the leader, and still on its way into the chat: it's waited for.
    pub(super) fn joining(&self) -> impl Iterator<Item = &Member> {
        self.asked.iter().flat_map(|a| &a.to)
            .chain(self.reserved.iter().map(|r| &r.member))
            .filter_map(|id| self.member(id))
            .filter(|m| m.invited_at.is_some())
            .chain(self.leader_joining())
    }

    /// The leader's computer hasn't answered yet: whatever is due waits for it.
    fn leader_joining(&self) -> Option<&Member> {
        self.member(&self.leader_id()).filter(|m| m.invited_at.is_some())
    }

    fn cancel_grant(&mut self) -> Option<Grant> {
        let g = self.grant.take()?;
        if g.key.member == self.leader_id() {
            self.again = None;
        }
        if g.work {
            self.work_untold();
        }
        if let Some(d) = self.outbox.iter_mut().find(|d| d.id == g.key.grant && d.status == DeliveryStatus::Pending) {
            d.status = DeliveryStatus::Failed;
            d.reason = Some("The turn was taken back.".into());
        }
        self.enqueue(format!("cancel_{}", g.key.grant), Effect::Cancel(g.key.clone()));
        Some(g)
    }

    fn stop(&mut self, host: &dyn Host) {
        self.stop_work(host);
        self.wishes.clear();
        self.unheard = None;
        if self.state == GroupChatState::Resting {
            return;
        }
        let waited = self.grant.as_ref().map(|g| g.key.member.clone())
            .or_else(|| self.joining().next().and_then(|m| m.admission.member.clone()))
            .or_else(|| self.reserved.first().map(|r| r.member.clone()));
        self.cancel_grant();
        for r in std::mem::take(&mut self.reserved) {
            for need in &r.needs {
                if let Ok(o) = self.obligation_mut(need) {
                    o.grant = None
                }
            }
        }
        for o in self.agenda.iter_mut().flat_map(|p| &mut p.needs) {
            if o.settled.is_none() {
                o.grant = None
            }
        }
        self.asked.clear();
        self.requests.clear();
        self.leader_due = false;
        for c in &mut self.checks {
            if c.outcome.is_none() {
                c.outcome = Some(CheckOutcome::Cancelled)
            }
        }
        for m in &mut self.members {
            if m.invited_at.take().is_some() {
                m.admission.status = Admission::Failed;
                m.admission.reason = Some("You stopped the chat before this member joined.".into());
            }
        }
        for d in &mut self.outbox {
            if matches!(d.effect, Effect::Admit(_) | Effect::Prompt(_) | Effect::Observe(_))
                && d.status == DeliveryStatus::Pending
            {
                d.status = DeliveryStatus::Failed;
                d.reason = Some("You stopped the chat.".into());
            }
        }
        if self.purpose.is_some() {
            let text = match &waited {
                Some(id) => format!("You stopped the chat before {} answered.", self.name_of(id)),
                None => "You stopped the chat.".into(),
            };
            self.post(MessageKind::Notice, None, text);
        }
        self.settle_down(RestReason::Stopped, None);
    }

    /// The person goes on without whoever `waiting` names. Settled meanwhile, it changes nothing.
    fn go_on(&mut self, waiting: &str) -> Reply<()> {
        if let Some(g) = self.grant.as_ref().filter(|g| g.key.grant == waiting) {
            require(g.key.member != self.leader_id(), "Choose who leads instead.")?;
            return self.settle(&g.key.clone(), Settlement::Skipped.into(), None);
        }
        let joining = self.joining()
            .find(|m| m.admission.operation == waiting)
            .and_then(|m| Some((m.name.clone(), m.admission.member.clone()?)));
        if let Some((name, member)) = joining {
            // It can still join and be asked later.
            self.post(MessageKind::Notice, Some(member.clone()), format!("You went on without {name}."));
            self.release(&member, Settlement::Skipped);
        }
        Ok(())
    }

    /// Who could lead instead: bots that joined and are thought to be there.
    pub(super) fn leaders(&self) -> impl Iterator<Item = &MemberId> {
        self.members.iter()
            .filter(|m| m.admission.status == Admission::Joined && m.unavailable.is_none())
            .filter_map(|m| m.admission.member.as_ref())
            .filter(|id| matches!(id, MemberId::Bot(bot) if *bot != self.leader))
    }

    /// The person has another bot lead from here. What was agreed, asked and handed out stays.
    fn lead(&mut self, member: MemberId, waiting: Option<&str>) -> Reply<()> {
        let old = self.leader_id();
        let turn = self.grant.as_ref().filter(|g| g.key.member == old).map(|g| g.key.grant.clone());
        let waits = |w| self.grant.as_ref().is_some_and(|g| g.key.grant == w)
            || self.leader_joining().is_some_and(|m| m.admission.operation == w);
        if member == old || waiting.is_some_and(|w| !waits(w)) {
            return Ok(());
        }
        require(self.leaders().any(|id| *id == member), "Choose a bot that’s in this group chat.")?;
        let MemberId::Bot(leader) = &member else { return Err(GroupChatError::Missing) };
        self.leader.clone_from(leader);
        let text = format!("You made {} the leader.", self.name_of(&member));
        self.post(MessageKind::Notice, Some(member), text);
        // What the old one left undone is the new one's: its turn, or what it stopped at.
        let stuck = self.rest.as_ref().is_some_and(|r| {
            matches!(r.reason, RestReason::NoAnswer | RestReason::Failed | RestReason::Unavailable)
        });
        let about_work = self.grant.as_ref().is_some_and(|g| g.work);
        if turn.is_some() {
            self.cancel_grant();
        }
        self.leader_due |= turn.is_some() && !about_work || stuck;
        Ok(())
    }

    pub(super) fn settle_down(&mut self, reason: RestReason, member: Option<MemberId>) {
        self.state = GroupChatState::Resting;
        self.rest = Some(Rest { reason, at: self.updated_at, member, stopped: false });
    }

    pub(super) fn send(&mut self, host: &dyn Host, text: String, mentions: Vec<MemberId>, files: Vec<SharedFile>) -> Reply<u64> {
        require(!text.trim().is_empty() || !files.is_empty(), "Write a message first.")?;
        let first = self.purpose.is_none();
        let mut targets = vec![];
        for id in mentions {
            if !targets.contains(&id) {
                targets.push(id)
            }
        }
        let msg = self.post(MessageKind::User, None, text);
        msg.mentions = targets.clone();
        msg.files = files;
        let (seq, words) = (msg.sequence, files::said(msg));
        self.unheard = Some(seq);
        if first {
            self.purpose = Some(words);
            self.leader_due = true;
            self.state = GroupChatState::Planning;
            // The leader plans anyway.
            targets.retain(|id| *id != self.leader_id());
            if !targets.is_empty() {
                self.asked.push(Asked { message: seq, to: targets });
            }
        } else {
            // Whoever has a turn keeps it. This is next, before the leader's own plans.
            self.asked.push(Asked { message: seq, to: targets });
            self.scopes.push(seq);
        }
        self.invite_deferred(host)?;
        Ok(seq)
    }

    /// Nobody of another computer is invited before the person writes: not in an empty draft, nor
    /// in a chat that came from an earlier version.
    fn invite_deferred(&mut self, host: &dyn Host) -> Reply<()> {
        for mut m in std::mem::take(&mut self.members) {
            if m.invited_at.is_some() || !matches!(m.admission.status, Admission::Pending | Admission::Starting) {
                self.members.push(m);
                continue;
            }
            match self.invite(host, m.spec.clone(), None) {
                Ok(_) => {
                    if let Some(invited) = self.members.last_mut() {
                        invited.read_through = m.read_through;
                    }
                }
                // Nobody has said yet where it is. The next message asks again.
                Err(_) if m.admission.computer.is_none() => {
                    m.unavailable = None;
                    self.members.push(m);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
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
        own: Option<String>,
        work: bool,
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
            || (owner.admission.status != Admission::Joined && owner.unavailable.is_none())
        {
            return false;
        }
        // Its computer can be away. The question then waits for it there.
        let computer = owner.admission.computer.or_else(|| m.admission.computer.clone());
        let conversation = owner.admission.conversation.or_else(|| m.admission.conversation.clone());
        let (Some(computer), Some(conversation)) = (computer, conversation) else {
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
            prompt: own.unwrap_or_else(|| format!("msg_{stamp:012x}{}", &unique[..24])),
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
            since: self.updated_at,
            through: self.last(),
            work,
        };
        self.grant = Some(g.clone());
        self.rest = None;
        self.state = match kind {
            GrantKind::Plan => GroupChatState::Planning,
            GrantKind::Record => GroupChatState::Recording,
            _ => GroupChatState::Discussing,
        };
        self.enqueue(grant, Effect::Prompt(g));
        true
    }

    fn text_of(&self, sequence: u64) -> String {
        self.messages
            .iter()
            .find(|m| m.sequence == sequence)
            .map(|m| match &m.answers {
                Some(question) => format!("The person’s answer to “{question}”: {}", m.text),
                None => files::said(m),
            })
            .unwrap_or_default()
    }

    /// Gives the next turn, or none. The person's messages come first, then
    /// questions the leader already gave, then the leader if something is new.
    /// With nothing due nobody is asked, so a receipt or a restart starts nothing.
    fn drive(&mut self, host: &dyn Host) {
        if self.grant.is_some() || self.state == GroupChatState::AwaitingPurpose {
            return;
        }
        let next = |chat: &Self| chat.asked.iter().enumerate().find_map(|(i, a)| {
            let n = a.to.iter().position(|id| chat.member(id).is_none_or(|m| m.invited_at.is_none()))?;
            Some((i, n))
        });
        while let Some((i, n)) = next(self) {
            let (id, message) = (self.asked[i].to.remove(n), self.asked[i].message);
            if self.asked[i].to.is_empty() {
                self.asked.remove(i);
                self.leader_due = true;
            }
            let question = self.text_of(message);
            if self.grant(host, id.clone(), GrantKind::Mention, question, vec![], self.grant_id(), None, false) {
                return;
            }
            let text = format!("{} is unavailable.", self.name_of(&id));
            self.post(MessageKind::Notice, None, text);
        }
        while let Some(i) = self.reserved.iter().position(|r| {
            self.member(&r.member).is_none_or(|m| m.admission.status == Admission::Joined)
        }) {
            let r = self.reserved.remove(i);
            if self.grant(host, r.member.clone(), GrantKind::Speak, r.question, r.needs.clone(), r.id, None, false) {
                return;
            }
            let text = format!("{} is unavailable.", self.name_of(&r.member));
            self.post(MessageKind::Notice, Some(r.member.clone()), text);
            rules::miss(self, &r.needs, &r.member, Settlement::Unavailable, false);
            self.leader_due = true;
        }
        // Whoever you asked answers before the leader goes on, also when they're still joining.
        let first = self.asked.iter().any(|a| !a.to.is_empty()) || self.leader_joining().is_some();
        let due = !first && (self.leader_due || !self.asked.is_empty());
        if due && self.alone < ALONE {
            let choices = rules::eligible(self);
            let settled = self.agenda.iter().all(|p| p.recorded.is_some());
            let kind = if self.agenda.is_empty() || settled {
                GrantKind::Plan
            } else if !choices.is_empty() || !self.reserved.is_empty() || !self.asked.is_empty() {
                GrantKind::Choose
            } else {
                GrantKind::Record
            };
            let mut question = self.purpose.clone().unwrap_or_default();
            let failed = self.unheard.filter(|_| self.unanswered());
            for message in self.asked.iter().map(|a| a.message).chain(failed) {
                question.push_str(&format!("\n{} (message {message})", self.text_of(message)));
            }
            for p in self.agenda.iter().filter(|p| p.recorded.is_none()) {
                for b in &p.objections {
                    question.push_str(&format!("\n{} — {} (message {})", b.id, b.text, b.message));
                }
            }
            for kept in &self.unposted {
                let name = self.name_of(&kept.member);
                question.push_str(&format!("\n{name} answered, and it couldn’t be posted: {} Nobody else has read it. Say what matters of it, or ask {name} again. It wrote:\n{}", kept.why, kept.text));
            }
            question.push_str(match self.again {
                Some(Again::Cut) => "\nYour last turn here was cut off before it was done. Go on from there, and don’t repeat what you already said or asked.",
                Some(Again::Undecided) => "\nYour last turn here ended without asking anyone or writing the result, so the group chat stands still. Do one of them now, or use group_chat_pass if it waits for the person. No other turn comes by itself.",
                None => "",
            });
            self.alone += 1;
            if self.alone == ALONE {
                question.push_str("\nNobody has answered for a while. Write the result now with what there is. You get no other turn until something new comes in.");
            }
            let leader = self.leader_id();
            self.leader_due = false;
            if self.grant(host, leader.clone(), kind, question, choices, self.grant_id(), None, false) {
                self.unposted.clear();
                return;
            }
            self.asked.clear();
            self.settle_down(RestReason::Unavailable, Some(leader));
        }
        // What it handed out waits for the discussion, never the other way around.
        while !first && !due && self.reserved.is_empty()
            && let Some((news, brief)) = self.work_brief()
        {
            self.work_told(news);
            if self.grant(host, self.leader_id(), GrantKind::Plan, brief, vec![], self.grant_id(), None, true) {
                return;
            }
            // A bot that moves or has only just started is there again soon.
            if news == parts::News::Parts && !self.waited_out() {
                self.work_untold();
                break;
            }
            self.work_heard();
        }
        if self.checks.iter().any(|c| c.outcome.is_none()) {
            self.rest = None;
            self.state = GroupChatState::WaitingForEvidence;
        } else if first || !self.reserved.is_empty() {
            self.rest = None;
            self.state = GroupChatState::Discussing;
        } else if self.state != GroupChatState::Resting {
            if due {
                self.leader_due = false;
                self.post(MessageKind::Notice, None, "Nobody answered several times in a row, so the chat waits for you.".into());
            }
            let leader = self.leader_id();
            self.settle_down(RestReason::NoAnswer, Some(leader));
        }
    }

    fn take_grant(&mut self) -> Reply<Grant> {
        let g = self.grant.take().ok_or(GroupChatError::Conflict)?;
        if g.key.member == self.leader_id() {
            self.again = None;
        }
        if g.work {
            self.work_heard();
        }
        if let Some(d) = self.outbox.iter_mut().find(|d| d.id == g.key.grant) {
            d.status = DeliveryStatus::Accepted
        }
        Ok(g)
    }

    /// What the leader had in front of it is dealt with, whatever it made of it.
    /// Anything newer gets a turn of its own.
    fn dealt_with(&mut self, g: &Grant) {
        let read = self.read_by(g);
        self.asked.retain(|a| !a.to.is_empty() || a.message > read);
    }

    /// The leader is through with what the person wrote. One that plans or asks someone isn't yet.
    fn heard_you(&mut self, g: &Grant) {
        let read = self.read_by(g);
        if g.key.member == self.leader_id() {
            self.unheard = self.unheard.filter(|seq| *seq > read);
        }
    }

    /// Whether the leader's turn about what the person wrote failed, and work waits for that.
    pub(super) fn unanswered(&self) -> bool {
        self.grant.is_none() && self.state == GroupChatState::Resting && self.alone < ALONE
            // (Not one that was stopped.)
            && self.rest.as_ref().is_some_and(|r| matches!(r.reason, RestReason::Failed | RestReason::Unavailable))
            && self.unheard.is_some() && self.asked.is_empty()
            && self.tasks().any(|t| t.status == TaskStatus::Pending)
    }

    fn read_by(&self, g: &Grant) -> u64 {
        self.member(&g.key.member).map_or(0, |m| m.read_through).max(g.through)
    }

    /// Nothing else gives the leader a turn after this one: nobody is asked or about to join, nothing
    /// came in that it hasn't read, and no check runs.
    fn stands_still(&self, g: &Grant) -> bool {
        self.asked.iter().all(|a| a.to.is_empty() && a.message <= self.read_by(g)) && self.reserved.is_empty()
            && self.checks.iter().all(|c| c.outcome.is_some())
    }

    fn settle(&mut self, key: &GrantKey, end: TurnEnd, unposted: Option<Unposted>) -> Reply<()> {
        if !self.grant.as_ref().is_some_and(|g| g.key == *key) {
            return Ok(());
        }
        let TurnEnd { outcome, cut } = end;
        let before = self.again;
        if cut && self.alone < ALONE && self.grant.as_ref().is_some_and(|g| g.work) {
            // Its parts aren't given up for that. It's told of them again.
            self.alone += 1;
            self.work_untold();
        }
        let g = self.take_grant()?;
        if key.opens() {
            if outcome == Settlement::Cancelled && !cut {
                self.rests_after(key, RestReason::NoAnswer, true);
                return Ok(());
            }
            // It opened the chat and didn't plan. It's asked to, once.
            self.leader_due = true;
            self.again = (outcome == Settlement::NoReply).then_some(Again::Undecided);
            return Ok(());
        }
        if outcome != Settlement::NoReply {
            self.enqueue(format!("cancel_{}", key.grant), Effect::Cancel(key.clone()));
        }
        if g.work {
            if outcome == Settlement::NoReply {
                self.alone = 0;
                self.heard_you(&g);
            }
            self.settle_down(RestReason::Result, Some(key.member.clone()));
            return Ok(());
        }
        // (Only where it ended by itself. Stopped, or gone on without, that's what happened.)
        let unposted = unposted.filter(|_| matches!(outcome, Settlement::NoReply | Settlement::Failed));
        let name = self.name_of(&key.member);
        let not_posted = unposted.as_ref().map(|u| format!("{name}’s answer couldn’t be posted: {}", u.why));
        if matches!(g.kind, GrantKind::Speak | GrantKind::Mention) {
            let text = match outcome {
                _ if not_posted.is_some() => not_posted.unwrap_or_default(),
                Settlement::NoReply => format!("{name} didn’t leave a public reply."),
                Settlement::Cancelled if cut => format!("{name}’s turn was cut off before it answered."),
                Settlement::Cancelled => format!("{name} stopped."),
                Settlement::Skipped => format!("You went on without {name}."),
                Settlement::Unavailable | Settlement::Failed => format!("{name} couldn’t reply."),
            };
            let text_of_it = unposted.and_then(|u| Some(Kept { member: key.member.clone(), text: u.text?, why: u.why }));
            rules::miss(self, &g.needs, &key.member, outcome, cut || text_of_it.is_some());
            self.unposted.extend(text_of_it);
            self.post(MessageKind::Notice, Some(key.member.clone()), text);
            self.leader_due = true;
            return Ok(());
        }
        if let Some(text) = not_posted {
            self.post(MessageKind::Notice, Some(key.member.clone()), text);
        }
        let spoke = self.messages.iter().any(|m| {
            m.kind == MessageKind::Speech && m.turn.as_ref().is_some_and(|t| t.prompt == key.prompt)
        });
        // (What it said of a part of the work is a decision too.)
        let decided = self.receipts.iter().any(|r| matches!(&r.response, Response::Tool(tool)
            if tool.revision > key.revision && matches!(tool.outcome, ToolOutcome::Part { .. })));
        let answered = (spoke || decided) && self.agenda.iter().all(|p| p.recorded.is_some());
        // Cut off, it goes on in another turn. One that ended and left everything standing still
        // gets one more by itself, then the person hears of it.
        let again = match outcome {
            _ if self.alone >= ALONE => None,
            Settlement::Cancelled if cut => Some(before.unwrap_or(Again::Cut)),
            Settlement::NoReply if before != Some(Again::Undecided) && !answered && self.stands_still(&g) => Some(Again::Undecided),
            _ => None,
        };
        // What the person wrote is in the next turn too, unless it was answered.
        if again.is_none() || spoke && !cut {
            self.dealt_with(&g);
            if outcome == Settlement::NoReply {
                self.heard_you(&g);
            }
        }
        if again.is_some() {
            self.again = again;
            self.leader_due = true;
            return Ok(());
        }
        // The plan and its questions stay.
        let reason = match outcome {
            _ if answered => RestReason::Answered,
            // (Its agent can stop by itself. Only `stop` is the person stopping the chat.)
            Settlement::NoReply | Settlement::Skipped | Settlement::Cancelled => RestReason::NoAnswer,
            Settlement::Failed => RestReason::Failed,
            Settlement::Unavailable => RestReason::Unavailable,
        };
        self.rests_after(key, reason, outcome == Settlement::Cancelled);
        Ok(())
    }

    /// Nothing is due after that turn, which was `stopped` or ended by itself.
    fn rests_after(&mut self, key: &GrantKey, reason: RestReason, stopped: bool) {
        self.settle_down(reason, Some(key.member.clone()));
        if let Some(rest) = &mut self.rest {
            rest.stopped = stopped;
        }
    }

    fn evidence(&mut self, op: &Evidence, outcome: CheckOutcome) {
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
        self.alone = 0;
        for d in &mut self.outbox {
            if d.effect == Effect::Observe(c.wait.clone()) {
                d.status = DeliveryStatus::Accepted
            }
        }
        self.post(MessageKind::Notice, None, text);
        self.leader_due = true;
    }

    pub(super) fn expire(&mut self, host: &dyn Host) -> Reply<()> {
        let now = self.updated_at;
        while let Some(c) = self
            .checks
            .iter()
            .find(|c| c.outcome.is_none() && c.wait.needed_by <= now)
        {
            self.evidence(&c.wait.operation.clone(), CheckOutcome::Overdue);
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
            let before: Vec<_> = self.joined().cloned().collect();
            let receipt = self.invite(host, a.member.clone(), source.clone())?;
            let id = receipt.member.as_ref().ok_or(GroupChatError::Missing)?;
            rules::bind(self, &a.need, id)?;
            if !before.contains(id) && receipt.status == Admission::Joined {
                let text = format!("{} joined the group chat.", self.name_of(id));
                self.post(MessageKind::Added, Some(id.clone()), text);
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
        if let Some(member) = f.member.as_ref().filter(|_| f.needs.is_empty()) {
            f.needs.extend(rules::asked_of(self, &f.point, f.stage, member));
        }
        let stage = self.point_mut(&f.point)?.stage;
        let to = if f.decision.is_some() {
            Stage::Record
        } else {
            f.stage
                .or_else(|| f.needs.first().map(|n| n.stage))
                .unwrap_or(stage)
        };
        if to != stage {
            rules::settled(self, &f.point, &f.needs)?;
        }
        let p = self.point_mut(&f.point)?;
        let advanced = p.advance(to)?;
        if advanced {
            // A point has only so many stages.
            self.alone = 0;
        }
        let p = self.point_mut(&f.point)?;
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
                self.member(member).is_some_and(|m| m.admission.status != Admission::Failed),
                "Choose a member who can answer: one of those in this group chat.",
            )?;
            if f.needs.is_empty() {
                return Err(GroupChatError::Refused(rules::which_need(self, &f.point)));
            }
            let question = f
                .question
                .as_ref()
                .filter(|q| !q.trim().is_empty())
                .ok_or_else(|| GroupChatError::Refused("Give the speaker a question.".into()))?;
            let id = format!("{}_ask_{}", self.group_chat.id, self.revision);
            rules::reserve(self, &f, member, &id)?;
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
            self.post(MessageKind::Question, Some(self.leader_id()), text.clone());
            self.reserved.push(Reserved {
                id,
                member: member.clone(),
                question: text,
                needs: f.needs.clone(),
            });
            // Not a turn that came to nothing while the question waits. A miss counts it again.
            if self.alone < ALONE {
                self.alone = self.alone.saturating_sub(1);
            }
            // Someone still joining holds up only their own question.
            let joining = self.member(member).is_some_and(|m| m.invited_at.is_some());
            self.leader_due |= joining && !rules::eligible(self).is_empty();
        } else {
            self.leader_due = true;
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
            "This check isn’t running or has already been used. Name one that runs, ask someone, or write the result.",
        )?;
        if w.need.stage != self.point_mut(&w.need.point)?.stage {
            rules::settled(self, &w.need.point, std::slice::from_ref(&w.need))?;
        }
        self.point_mut(&w.need.point)?.advance(w.need.stage)?;
        self.obligation_mut(&w.need)?.settled =
            Some(Disposition::Evidence(w.operation.event.clone()));
        self.checks.push(Check {
            wait: w.clone(),
            outcome: None,
        });
        self.requests.retain(|r| r.need != w.need);
        self.enqueue(
            format!("{}_check_{}", self.group_chat.id, self.revision),
            Effect::Observe(w.clone()),
        );
        Ok(ToolOutcome::Waiting { wait: w })
    }

    fn act(&mut self, host: &dyn Host, call: ToolCall, g: &Grant) -> Reply<ToolOutcome> {
        let speaking = matches!(g.kind, GrantKind::Speak | GrantKind::Mention);
        let outcome = match call.tool {
            GroupChatTool::GroupChatSay(s) => {
                let sequence = self.speak(
                    call.member,
                    call.computer,
                    call.conversation,
                    call.prompt,
                    s.text,
                    s.reply_to,
                )?;
                // The leader can say something and still choose what's next.
                if speaking {
                    self.alone = 0;
                    self.take_grant()?;
                    rules::settle(self, g, Disposition::Said(sequence), s.objections)?;
                    self.leader_due = true;
                }
                return Ok(ToolOutcome::Said { sequence });
            }
            GroupChatTool::GroupChatPass {} => {
                self.take_grant()?;
                self.post(MessageKind::Pass, Some(call.member.clone()), String::new());
                if speaking {
                    self.alone = 0;
                    rules::settle(self, g, Disposition::Passed, vec![])?;
                    self.leader_due = true;
                } else {
                    self.dealt_with(g);
                    self.heard_you(g);
                    self.settle_down(RestReason::Answered, Some(call.member));
                }
                return Ok(ToolOutcome::Passed);
            }
            _ if speaking => {
                return Err(GroupChatError::Refused(
                    "Answer with group_chat_say or pass with group_chat_pass. Only the leader chooses what’s next.".into(),
                ));
            }
            GroupChatTool::GroupChatPart(choice) => return self.decide(host, choice),
            GroupChatTool::GroupChatFinish(f) => {
                self.heard_everyone(g)?;
                require(!self.undecided(), "First say with group_chat_part what becomes of the parts Kuvo told you of.")?;
                let result = result::finish(self, f, host)?;
                self.work_said();
                self.take_grant()?;
                self.dealt_with(g);
                self.heard_you(g);
                return Ok(ToolOutcome::Finished { result });
            }
            GroupChatTool::GroupChatPlan(plan) => {
                let points = rules::plan(self, plan, false)?;
                self.leader_due = true;
                ToolOutcome::Planned { points }
            }
            GroupChatTool::GroupChatFloor(f) => self.floor(host, f, call.work_source, false)?,
            GroupChatTool::GroupChatAdd(mut a) => {
                a.floor.add.extend(a.additions);
                self.floor(host, a.floor, call.work_source, true)?
            }
            GroupChatTool::GroupChatWait(w) => self.wait(host, w)?,
            _ => return Err(GroupChatError::Conflict),
        };
        self.take_grant()?;
        self.dealt_with(g);
        Ok(outcome)
    }

    /// A result waits for whatever the person wrote meanwhile.
    fn heard_everyone(&self, g: &Grant) -> Reply<()> {
        let read = self.read_by(g);
        if let Some(a) = self.asked.iter().find(|a| !a.to.is_empty()) {
            let names = a.to.iter().map(|id| self.name_of(id)).collect::<Vec<_>>().join(", ");
            return Err(GroupChatError::Refused(format!(
                "Not yet. The person asked {names} in message {}. End your turn; you get the next one after the answer.", a.message
            )));
        }
        if self.asked.iter().any(|a| a.message > read) {
            return Err(GroupChatError::Refused(format!(
                "Not yet. There’s something new. Read it with group_chat_read ({}, after {read}), then go on.", self.reference()
            )));
        }
        Ok(())
    }

    fn reference(&self) -> String {
        serde_json::json!({"group_chat": self.group_chat}).to_string()
    }

    /// Why a call from an older or missing turn does nothing, and what does.
    fn out_of_turn(&self, member: &MemberId) -> GroupChatError {
        let read = format!("Read it with group_chat_read {}.", self.reference());
        GroupChatError::Refused(match &self.grant {
            Some(g) if g.key.member == *member => format!(
                "This turn is over. Your turn now is the newest message from the group chat: “{}” {read} Don’t repeat this call.", g.question
            ),
            Some(g) => format!(
                "It’s {}’s turn: “{}” End your turn, you’re told when it’s yours. {read}",
                self.name_of(&g.key.member), g.question
            ),
            None if self.state == GroupChatState::Resting => {
                format!("The group chat is at rest, and this turn is over. {read}")
            }
            None => format!("This turn is over. {read}"),
        })
    }

    fn tool(&mut self, host: &dyn Host, call: ToolCall) -> Reply<ToolOutcome> {
        let m = self.member(&call.member).ok_or(GroupChatError::Conflict)?;
        require(
            m.admission.status == Admission::Joined
                && m.admission.computer.as_ref() == Some(&call.computer)
                && m.admission.conversation.as_ref() == Some(&call.conversation),
            "This conversation isn’t a member of the group chat.",
        )?;
        let live = self.grant.as_ref().is_some_and(|g| {
            g.key.member == call.member && g.key.prompt == call.prompt
        });
        match &call.tool {
            GroupChatTool::GroupChatRead(read) if read.group_chat == self.group_chat => {
                let page = page(self, &call.member, read.after);
                if live && read.after <= self.member(&call.member).map_or(0, |m| m.read_through) {
                    self.read_to(&call.member, page.through);
                }
                return Ok(ToolOutcome::Read { page });
            }
            GroupChatTool::GroupChatRequestFloor(r) if r.group_chat == self.group_chat => {
                require(
                    r.point == r.need.point
                        && !r.reason.trim().is_empty()
                        && rules::available(self, &r.need)?.is_none_or(|id| id == call.member),
                    "Ask about an outstanding question for this member.",
                )?;
                let known = self.requests.iter().any(|q| {
                    q.need == r.need
                        && self.messages.iter().any(|m| {
                            m.kind == MessageKind::Request
                                && m.author.as_ref() == Some(&call.member)
                                && m.text == q.reason
                        })
                });
                if !known {
                    self.post(MessageKind::Request, Some(call.member), r.reason.clone());
                    self.requests.push(r.clone());
                }
                return Ok(ToolOutcome::Requested {
                    need: r.need.clone(),
                });
            }
            _ => {}
        }
        let g = match (&self.grant, &call.grant) {
            (Some(g), Some(key))
                if g.key == *key
                    && key.member == call.member
                    && key.prompt == call.prompt
                    && key.computer == call.computer
                    && key.conversation == call.conversation =>
            {
                g.clone()
            }
            (_, None) => return self.own_turn(host, call),
            _ => return Err(self.out_of_turn(&call.member)),
        };
        // A choice that isn't valid changes nothing: the runner drops this copy,
        // the turn and its questions stay, and the same turn can choose again.
        self.act(host, call, &g)
    }

    /// From a turn no group chat gave: the one that opened this chat, or later
    /// work in the member's own conversation. The bridge checked which turn it is.
    fn own_turn(&mut self, host: &dyn Host, call: ToolCall) -> Reply<ToolOutcome> {
        let leads = call.member == self.leader_id();
        require(
            self.state != GroupChatState::AwaitingPurpose,
            "This group chat waits for the person’s first message.",
        )?;
        match call.tool {
            GroupChatTool::GroupChatPlan(plan) if leads => {
                if self.grant.as_ref().is_some_and(|g| g.key.member != call.member) {
                    return Err(self.out_of_turn(&call.member));
                }
                // The turn that opened the chat can still run when the person has stopped it.
                let ended = self.rest.as_ref().is_some_and(|r| r.reason == RestReason::Stopped)
                    && self.outbox.iter().any(|d| matches!(&d.effect, Effect::Prompt(g) if g.key.prompt == call.prompt));
                require(!ended, "The person stopped this group chat. It goes on when they write in it.")?;
                let points = rules::plan(self, plan, true)?;
                self.wish(host.wishes(&self.group_chat));
                if self.grant.as_ref().is_some_and(|g| g.key.opens()) {
                    self.take_grant()?;
                } else {
                    self.cancel_grant();
                }
                self.leader_due = true;
                Ok(ToolOutcome::Planned { points })
            }
            GroupChatTool::GroupChatPart(choice) if leads => self.decide(host, choice),
            GroupChatTool::GroupChatPlan(_) => Err(GroupChatError::Refused(
                "Only the leader plans. Share what you know with group_chat_say.".into(),
            )),
            GroupChatTool::GroupChatSay(s) => {
                let ended = self.rest.as_ref().is_some_and(|r| {
                    matches!(r.reason, RestReason::Stopped | RestReason::Earlier)
                });
                require(
                    leads || !ended,
                    "The person stopped this group chat. Only the person or the leader can take it up again.",
                )?;
                require(
                    s.objections.is_empty(),
                    "Object when you’re asked. From your own turn, say what’s new.",
                )?;
                let sequence = self.speak(
                    call.member,
                    call.computer,
                    call.conversation,
                    call.prompt,
                    s.text,
                    s.reply_to,
                )?;
                // The leader hears of it once. Its own words wake nobody.
                if !leads {
                    self.alone = 0;
                    self.asked.push(Asked { message: sequence, to: vec![] });
                    self.scopes.push(sequence);
                }
                Ok(ToolOutcome::Said { sequence })
            }
            _ => Err(self.out_of_turn(&call.member)),
        }
    }

    fn speak(
        &mut self,
        member: MemberId,
        computer: String,
        conversation: String,
        prompt: String,
        text: String,
        reply_to: Option<u64>,
    ) -> Reply<u64> {
        require(
            !text.trim().is_empty()
                && reply_to.is_none_or(|seq| self.messages.iter().any(|m| m.sequence == seq)),
            "Give a public reply to a message in this group chat.",
        )?;
        if self.grant.as_ref().is_some_and(|g| g.work && g.key.prompt == prompt) {
            self.work_said();
        }
        let msg = self.post(MessageKind::Speech, Some(member), text);
        msg.reply_to = reply_to;
        msg.turn = Some(Turn { computer, conversation, prompt });
        Ok(msg.sequence)
    }

    fn read_to(&mut self, member: &MemberId, through: u64) {
        if let Some(m) = self
            .members
            .iter_mut()
            .find(|m| m.admission.member.as_ref() == Some(member))
        {
            m.read_through = m.read_through.max(through);
        }
    }

    fn client(
        &mut self,
        host: &dyn Host,
        c: ClientCommand,
        files: Vec<SharedFile>,
        operation: String,
    ) -> Reply<ClientReceipt> {
        let group_chat = Address {
            host: self.group_chat.host.clone(),
            id: self.group_chat.id.to_string(),
        };
        if !matches!(c, ClientCommand::Viewed(_) | ClientCommand::Rename(_)) {
            self.alone = 0;
            self.again = None;
        }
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
            ClientCommand::Send(c) if c.group_chat == group_chat => {
                // (An app that doesn't say what was pasted doesn't say that nothing was.)
                let words = c.pasted.as_ref().and_then(|pasted| {
                    let pasted = pasted.iter().map(|part| Some((part.start.as_u64()? as usize, part.end.as_u64()? as usize)));
                    wishes::typed(&c.text, &pasted.collect::<Option<Vec<_>>>()?)
                });
                let sequence = self.send(host, c.text, c.mentions.iter().flatten().map(member_id).collect(), files)?;
                self.wish(words.map(|words| Wish { from: WishFrom::Chat(sequence), words, bot: None, used: false, refused: false }).into_iter().collect());
                Some(sequence.into())
            }
            ClientCommand::Stop(c) if c.group_chat == group_chat => {
                self.stop(host);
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
            ClientCommand::GoOn(c) if c.group_chat == group_chat => {
                self.go_on(&c.waiting)?;
                None
            }
            ClientCommand::Lead(c) if c.group_chat == group_chat => {
                self.lead(MemberId::Bot(c.leader), c.waiting.as_deref())?;
                None
            }
            ClientCommand::Rename(c) if c.group_chat == group_chat => {
                let name = c.name.split_whitespace().collect::<Vec<_>>().join(" ");
                require(!name.is_empty(), "Give the group chat a name.")?;
                (self.name, self.named) = (name, true);
                None
            }
            ClientCommand::Delete(c) if c.group_chat == group_chat => {
                self.delete(host);
                None
            }
            ClientCommand::Answer(c) if c.group_chat == group_chat => {
                self.answer(host, &c.ask, c.yes, c.text)?.map(Into::into)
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
        self.asked_of = open.asked.then(|| call.member.clone());
        self.wish(host.wishes(&self.group_chat));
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
        // The leader can plan in this very turn.
        let (leader, question) = (self.leader_id(), self.purpose.clone().unwrap_or_default());
        let id = GrantKey::opening(&self.group_chat);
        self.leader_due =
            !self.grant(host, leader, GrantKind::Plan, question, vec![], id, Some(call.prompt), false);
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
        self.read_to(&key.member, through);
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
                Effect::Prompt(g) => self.settle(&g.key, Settlement::Failed.into(), None)?,
                Effect::Observe(w) => self.evidence(&w.operation, CheckOutcome::Lost),
                Effect::Task(id) => {
                    let mut task = self.task(&id).ok_or(GroupChatError::Conflict)?.1.clone();
                    task.status = TaskStatus::Refused;
                    task.report = d.reason;
                    work::report(self, task)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Ends what goes on here and forgets everything that was said. Work handed out goes on, where it is.
    fn delete(&mut self, host: &dyn Host) {
        // Only the host knows the last name. A member may never have had a turn,
        // and its invitation still has the original title even after a rename.
        let mut forget = Vec::new();
        let mut starting_titles = std::collections::BTreeMap::new();
        for m in &self.members {
            let Some(member) = &m.admission.member else { continue };
            let title = match &m.spec {
                MemberSpec::Fresh(fresh) => PartingTitle::new(&fresh.title, &self.name),
                _ => None,
            };
            if m.admission.status == Admission::Joined {
                forget.push((member.clone(), title));
            } else if m.invited_at.is_some() && let Some(title) = title {
                starting_titles.insert(m.admission.operation.clone(), title);
            }
        }
        self.stop(host);
        // A turn that began elsewhere still has to end, also after a restart.
        let mut outbox = std::mem::take(&mut self.outbox);
        outbox.retain(|d| d.status == DeliveryStatus::Pending && matches!(d.effect, Effect::Cancel(_)));
        *self = GroupChat {
            deleted: true,
            created_at: self.created_at,
            updated_at: self.updated_at,
            revision: self.revision,
            // (So that `old_groups` doesn't take them for new ones.)
            brought: std::mem::take(&mut self.brought),
            outbox,
            starting_titles,
            ..empty(self.group_chat.clone(), self.leader.clone(), Creator::User, GroupChatState::Resting, self.updated_at)
        };
        for (member, title) in forget {
            self.part_from(member, title);
        }
    }

    fn part_from(&mut self, member: MemberId, title: Option<PartingTitle>) {
        let id = match &member { MemberId::Bot(id) | MemberId::Session(id) => format!("forget_{id}") };
        if !self.partings.iter().any(|d| d.id == id) {
            self.partings.push(Delivery { id, effect: Effect::Forget(member), title, status: DeliveryStatus::Pending, reason: None });
        }
    }

    pub(super) fn deliveries(&self) -> impl Iterator<Item = &Delivery> {
        self.outbox.iter().chain(&self.partings)
    }

    /// What still comes in for a chat that was deleted.
    fn late(&mut self, c: Command) -> Reply<Outcome> {
        match c {
            Command::Client { command: command @ ClientCommand::Delete(_), .. } => {
                return Ok(Outcome::Receipt(Response::Client(ClientReceipt {
                    operation: client_operation(&command).to_owned(),
                    group_chat: Some(Address { host: self.group_chat.host.clone(), id: self.group_chat.id.to_string() }),
                    status: DeliveryStatus::Accepted,
                    revision: Some(self.revision.into()),
                    sequence: None,
                    words: None,
                })));
            }
            Command::Client { .. } | Command::Tool(_) => return Err(GroupChatError::Missing),
            // It was being started as the chat went.
            Command::Admitted(receipt) => {
                let title = self.starting_titles.remove(&receipt.operation);
                if receipt.status == Admission::Joined && let Some(member) = receipt.member {
                    self.part_from(member, title);
                }
            }
            Command::Delivery(d) => {
                if let Some(old) = self.outbox.iter_mut().chain(&mut self.partings).find(|old| old.id == d.id && old.effect == d.effect) {
                    *old = Delivery { title: None, ..d };
                }
            }
            _ => {}
        }
        Ok(Outcome::Applied)
    }

    pub(super) fn apply(&mut self, host: &dyn Host, c: Command) -> Reply<Outcome> {
        if self.deleted {
            return self.late(c);
        }
        let outcome = match c {
            Command::Client { command, files, .. } => {
                let operation = client_operation(&command).to_owned();
                Outcome::Receipt(Response::Client(self.client(host, command, files, operation)?))
            }
            Command::Tool(call) => {
                let (operation, whole) = (call.operation.clone(), call.whole.clone());
                let outcome = match call.tool.clone() {
                    GroupChatTool::GroupChatOpen(open) if self.revision == 1 => {
                        self.open(host, call, open)?
                    }
                    _ => self.tool(host, call)?,
                };
                if let ToolOutcome::Said { sequence } = &outcome
                    && let Some(said) = self.messages.iter_mut().find(|m| m.sequence == *sequence)
                {
                    said.files.extend(whole);
                }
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
                    Command::Settled { key, end, unposted } => self.settle(&key, end, unposted)?,
                    Command::Limited { key, n, limit } => {
                        if self.grant.as_ref().is_some_and(|g| g.key == key)
                            && self.limited.as_ref().is_none_or(|l| l.grant != key.grant || l.n < n)
                        {
                            self.limited = Some(Limited { grant: key.grant, n, limit });
                        }
                    }
                    Command::Evidence { operation, outcome } => self.evidence(&operation, outcome),
                    Command::Files { member, files } => self.got_files(&member, files),
                    Command::Delivery(d) => self.delivery(d)?,
                    Command::Task(task) => work::report(self, task)?,
                    Command::Stuck { part, why, on_its_way, since } => self.stuck(&part, why, on_its_way, since),
                    Command::Back { part } => self.back(&part)?,
                    Command::Resume => self.leader_due |= self.unanswered(),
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
        ClientCommand::Answer(c) => &c.operation,
        ClientCommand::GoOn(c) => &c.operation,
        ClientCommand::Lead(c) => &c.operation,
        ClientCommand::Rename(c) => &c.operation,
        ClientCommand::Delete(c) => &c.operation,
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
    Ok(GroupChat { name: "New Group Chat".into(), ..empty(group_chat, leader, creator, state, now) })
}

fn empty(group_chat: GroupChatRef, leader: String, creator: Creator, state: GroupChatState, now: u64) -> GroupChat {
    GroupChat {
        kuvo: 2,
        group_chat,
        creator,
        leader,
        name: String::new(),
        named: false,
        deleted: false,
        item: None,
        purpose: None,
        asked_of: None,
        wishes: vec![],
        unposted: vec![],
        created_at: now,
        updated_at: now,
        revision: 0,
        state,
        rest: None,
        members: vec![],
        agenda: vec![],
        messages: vec![],
        brought: vec![],
        viewed_through: 0,
        asked: vec![],
        unheard: None,
        scopes: vec![],
        reserved: vec![],
        leader_due: false,
        alone: 0,
        again: None,
        grant: None,
        limited: None,
        requests: vec![],
        checks: vec![],
        results: vec![],
        outbox: vec![],
        partings: vec![],
        starting_titles: Default::default(),
        receipts: vec![],
    }
}

pub fn page(group_chat: &GroupChat, reader: &MemberId, after: u64) -> ReadPage {
    let (messages, more) = super::view::page(group_chat, after);
    let through = messages.last().map_or(after, |m| m.sequence);
    let eligible = rules::eligible(group_chat);
    ReadPage {
        group_chat: group_chat.group_chat.clone(),
        name: Some(group_chat.name.clone()),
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
        messages: messages.iter().map(|m| Message { turn: None, text: files::words(&m.text), ..m.clone() }).collect(),
        through,
        more,
        result: group_chat.result().cloned(),
    }
}

pub fn prompt_page(group_chat: &GroupChat, g: &Grant) -> ReadPage {
    page(
        group_chat,
        &g.key.member,
        group_chat.member(&g.key.member).map_or(0, |m| m.read_through),
    )
}
