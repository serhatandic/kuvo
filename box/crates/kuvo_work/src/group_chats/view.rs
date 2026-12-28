//! Public facts only. A peer's last snapshot never confers authority.
use super::*;
use kuvo_peers::{
    directory::{AgentKind, ComputerKey, RecordScope},
    setup_lists::{Reader, View},
};
use kuvo_protocol::routes::types::{
    GetKuvoGroupChatsCandidatesStatus200CandidatesItem as Candidate,
    GetKuvoGroupChatsCandidatesStatus200CandidatesItemPerson as Person,
    GetKuvoGroupChatsCandidatesStatus200CandidatesItemPersonMember as Pick,
    GetKuvoGroupChatsIdStatus200Actions as Actions, GetKuvoGroupChatsIdStatus200MembersItem as Seat,
    GetKuvoGroupChatsIdStatus200Page as Page, GetKuvoGroupChatsIdStatus200PageMessagesItem as Line,
    GetKuvoGroupChatsIdStatus200Rest as Resting, GetKuvoGroupChatsIdStatus200RestReason as Reason,
    GetKuvoGroupChatsIdStatus200Result as ResultCard,
    GetKuvoGroupChatsIdStatus200ResultTasksItem as Part, GetKuvoGroupChatsIdStatus200Wait as Waiting,
    GetKuvoGroupChatsIdStatus200WaitingKind as WaitingKind,
    GetKuvoGroupChatsStatus200ComputersItem as Computer,
};
pub(super) use kuvo_protocol::routes::types::{
    GetKuvoGroupChatsIdStatus200Waiting as WaitingFor,
    GetKuvoGroupChatsIdStatus200WaitingWhy as Why,
    GetKuvoGroupChatsStatus200ComputersItemFreshness as Freshness,
    GetKuvoGroupChatsStatus200GroupChatsItemGroupChat as Link,
};
use kuvo_wire::keys::encode;

pub fn link(group_chat: &GroupChatRef) -> Link {
    Link {
        host: group_chat.host.clone(),
        id: group_chat.id.to_string(),
    }
}
pub fn reference(link: &Link) -> Reply<GroupChatRef> {
    Ok(GroupChatRef {
        host: link.host.clone(),
        id: link.id.parse().map_err(|_| GroupChatError::Missing)?,
    })
}
fn pick(id: &MemberId) -> Pick {
    use kuvo_protocol::routes::types::{
        GetKuvoGroupChatsCandidatesStatus200CandidatesItemPersonMemberBot as Bot,
        GetKuvoGroupChatsCandidatesStatus200CandidatesItemPersonMemberSession as Session,
    };
    match id {
        MemberId::Bot(bot) => Pick::Bot(Bot { bot: bot.clone() }),
        MemberId::Session(session) => Pick::Session(Session {
            session: session.clone(),
        }),
    }
}
pub fn owner(reader: &Reader, member: &MemberId) -> Reply<String> {
    let v = reader.view();
    let (scope, id) = match member {
        MemberId::Bot(id) => (RecordScope::Bot, id),
        MemberId::Session(id) => (RecordScope::Session, id),
    };
    let unknown = || GroupChatError::Unavailable("Checking where this conversation is…".into());
    let owner = v.owner_of(scope, id, reader.now()).ok_or_else(unknown)?;
    if owner.local {
        Ok(v.roster.local().id)
    } else {
        owner
            .key
            .as_ref()
            .map(|key| encode(key))
            .ok_or_else(unknown)
    }
}

/// Whether it's known to be gone: nobody has it, and `computer`, where it was, says so.
pub(super) fn deleted(reader: &Reader, member: &MemberId, computer: &str) -> bool {
    let (scope, id) = match member {
        MemberId::Bot(id) => (RecordScope::Bot, id),
        MemberId::Session(id) => (RecordScope::Session, id),
    };
    owner(reader, member).is_err() && reader.view().held_nowhere(scope, id, computer, reader.now())
}

/// The bot as the computer it's on tells of it. None: it's on this one.
pub fn bot_elsewhere(reader: &Reader, bot: &str) -> Reply<Option<kuvo_peers::directory::AnnouncedAgent>> {
    let there = owner(reader, &MemberId::Bot(bot.to_owned()))?;
    let v = reader.view();
    if there == v.roster.local().id {
        return Ok(None);
    }
    let key = v.roster.members.iter().map(|m| m.key).find(|key| encode(key) == there);
    let found = v.group_chat_candidates(key.as_ref()).into_iter()
        .find(|a| a.kind == AgentKind::Bot && a.id.as_deref() == Some(bot));
    found.map(Some).ok_or_else(|| GroupChatError::Unavailable("Checking where this conversation is…".into()))
}

fn reconnecting(name: &str) -> String {
    format!("Reconnecting to {name}…")
}

/// Why a group chat on `computer`, which can't be asked for it now, doesn't open.
pub(super) fn not_here(computer: Computer) -> String {
    let Computer { name, notice, .. } = computer;
    match notice {
        Some(notice) if notice != reconnecting(&name) => notice,
        _ => format!("{name} isn’t connected. This opens once it’s back."),
    }
}

pub fn computers(reader: &Reader) -> Vec<Computer> {
    let v = reader.view();
    let here = v.roster.local();
    let mut all = vec![Computer {
        key: here.id,
        name: here.name,
        freshness: Freshness::Fresh,
        notice: None,
    }];
    for m in v.roster.members_by_name() {
        let key = encode(&m.key);
        let name = m.name.clone();
        // (A rented one that's asleep, or being woken, says so as its bots do.)
        let rental = reader.rental_said(&m.key, &name);
        let (freshness, notice) = match v.confirmed_announcement(&key) {
            _ if rental.is_some() => (Freshness::Unavailable, rental.map(|said| said.words)),
            _ if !v.relay_connected || v.away(&m.key) => (
                Freshness::Unavailable,
                Some(reconnecting(&name)),
            ),
            Some(a) if a.supports(PEER_FEATURE) => (Freshness::Fresh, None),
            Some(a) if !a.features_cut => (
                Freshness::Unsupported,
                Some(format!("Update {name} to join group chats.")),
            ),
            _ => (Freshness::Checking, Some(format!("Checking {name}…"))),
        };
        all.push(Computer {
            key,
            name,
            freshness,
            notice,
        });
    }
    all
}

/// Use the coding agent the session's computer reports. Neither account names
/// nor model guesses belong in the shared directory.
fn session_provider(view: &View, peer: Option<&ComputerKey>, session: &str) -> Option<String> {
    let agent = match peer {
        None => {
            let row = view.local.list.as_ref()?.sessions.get(session)?;
            kuvo_peers::lists::coding_agent(row.work_provider.as_deref()?)?
        }
        Some(key) => view.peer_sessions(key)?.iter().find(|s| s.id == session)?.agent.as_deref()?,
    };
    kuvo_engine::session_provider::resolve_session_provider(Some(agent), None, None)
}

/// Recompute on directory changes too, including when a member's computer
/// finishes sending its session list after the chat first appears.
pub(super) fn session_faces(summary: &mut GroupChatSummary, reader: &Reader) {
    let view = reader.view();
    // As with session faces, add this only to a client's snapshot. Neither
    // these words nor an open action belong to the shared group directory.
    let accounts = view.accounts(reader.now());
    let bots = std::iter::once(summary.leader.as_str()).chain(summary.other_members.iter()
        .flatten().filter_map(|member| match member { Pick::Bot(b) => Some(b.bot.as_str()), _ => None }));
    for bot in bots {
        let Some(owner) = view.owner_of(RecordScope::Bot, bot, reader.now()) else { continue };
        let peer = if owner.local { None } else { owner.key.as_ref() };
        if !owner.local && peer.is_none() { continue; }
        let Some(person) = view.group_chat_candidates(peer).into_iter().find(|a| a.id.as_deref() == Some(bot)) else { continue };
        let Some(told) = accounts.iter().find(|row| !row.checking && !row.older && !row.origin.standing.away()
            && peer.map_or(row.origin.here, |key| row.origin.computer.id == encode(key))) else { continue };
        let provider = if let Some(key) = peer {
            view.peer_sessions(key).and_then(|rows| rows.iter().find(|row| row.id == person.session))
                .and_then(|row| row.agent.as_deref())
        } else {
            view.local.list.as_ref().and_then(|list| list.sessions.get(&person.session))
                .and_then(|row| row.work_provider.as_deref().or(row.provider.as_deref()))
        };
        let (Some(id), Some(accounts)) = (provider, told.accounts.as_ref()) else { continue };
        // A peer names the agent, not which of its accounts this bot uses.
        if peer.is_some() && accounts.rows.iter().any(|row| row["id"].as_str()
            .and_then(|account| account.split_once('@')).is_some_and(|(agent, _)| agent == id)) {
            continue;
        }
        if accounts.need(id).is_some() {
            summary.attention = Some(format!("{} needs a sign-in.", person.name));
            summary.open = serde_json::from_value(serde_json::json!({"session":person.session})).ok();
            break;
        }
    }
    let mut providers = std::collections::BTreeMap::new();
    let mut asking = 0;
    for member in summary.other_members.iter().flatten() {
        let Pick::Session(s) = member else { continue };
        let Some(owner) = view.owner_of(RecordScope::Session, &s.session, reader.now()) else { continue };
        let peer = if owner.local { None } else { owner.key.as_ref() };
        if !owner.local && peer.is_none() {
            continue;
        }
        if let Some(provider) = session_provider(&view, peer, &s.session) {
            providers.insert(s.session.clone(), provider);
        }
        asking += u64::from(view.asks_in_group_chat(peer, &s.session));
    }
    summary.session_providers = (!providers.is_empty()).then_some(providers);
    if asking > 0 {
        let own = summary.waits_for_you.as_ref().and_then(|own| own.as_u64()).unwrap_or(0);
        summary.waits_for_you = Some((own + asking).into());
    }
}

pub(super) fn detail_faces(detail: &mut GroupChatDetail, reader: &Reader) {
    session_faces(&mut detail.summary, reader);
    for seat in &mut detail.members {
        if let Pick::Session(s) = &seat.person.member {
            seat.person.provider = detail.summary.session_providers.as_ref()
                .and_then(|providers| providers.get(&s.session)).cloned();
        }
    }
}

pub fn candidates(reader: &Reader) -> Candidates {
    let v = reader.view();
    let computers = computers(reader);
    let mut candidates = vec![];
    for computer in &computers {
        let key = v
            .roster
            .members
            .iter()
            .find(|m| encode(&m.key) == computer.key)
            .map(|m| m.key);
        for a in v.group_chat_candidates(key.as_ref()) {
            let member = match a.kind {
                AgentKind::Bot => {
                    let Some(id) = a.id else { continue };
                    MemberId::Bot(id)
                }
                AgentKind::Session => MemberId::Session(a.session.clone()),
            };
            let can_join = computer.freshness == Freshness::Fresh
                && owner(reader, &member).is_ok_and(|k| k == computer.key);
            candidates.push(Candidate {
                can_join,
                can_lead: can_join && a.kind == AgentKind::Bot,
                reason: computer
                    .notice
                    .clone()
                    .or_else(|| (!can_join).then(|| format!("Checking {}…", a.name))),
                person: Person {
                    computer: computer.clone(),
                    member: pick(&member),
                    name: a.name,
                    job: a.about,
                    provider: match &member {
                        MemberId::Session(id) => session_provider(&v, key.as_ref(), id),
                        MemberId::Bot(_) => None,
                    },
                    conversation: Some(a.session),
                    model: None,
                    look: a
                        .look
                        .and_then(|l| serde_json::from_value(serde_json::to_value(l).ok()?).ok()),
                },
            });
        }
    }
    candidates.sort_by_key(|c| {
        (
            !matches!(c.person.member, Pick::Bot(_)),
            c.person.name.to_lowercase(),
        )
    });
    Candidates {
        computers,
        candidates,
    }
}

fn when(at: u64, now: u64) -> String {
    kuvo_protocol::display_words::age(at as f64, now as f64)
        .map(|age| age.short)
        .unwrap_or_default()
}
fn status(group_chat: &GroupChat) -> &'static str {
    match group_chat.state {
        GroupChatState::AwaitingPurpose => "Waiting for your first message",
        GroupChatState::Planning => "Planning",
        GroupChatState::Discussing => "Discussing",
        GroupChatState::WaitingForEvidence => "Waiting for a check",
        GroupChatState::Recording => "Writing the result",
        GroupChatState::Resting => match group_chat.rest.as_ref().map(|r| r.reason) {
            Some(RestReason::Stopped) => "Stopped by you",
            Some(RestReason::Answered) => "Answered",
            _ => match group_chat.result().map(|r| r.end) {
                Some(EndKind::Decided) => "Decided",
                Some(EndKind::Stopped) => "Stopped by you",
                Some(EndKind::Open) => "Still open",
                _ => "Incomplete",
            },
        },
    }
}

/// Said only when something that was expected didn't happen.
fn rest_words(group_chat: &GroupChat) -> Option<String> {
    let rest = group_chat.rest.as_ref()?;
    let name = rest.member.as_ref().and_then(|id| group_chat.member(id)).map(|m| m.name.as_str())
        .filter(|name| !name.is_empty()).unwrap_or("The leader");
    let what = match rest.reason {
        RestReason::NoAnswer if rest.stopped => format!("{name}’s turn was stopped before it asked anyone."),
        RestReason::NoAnswer if group_chat.alone >= discussion::ALONE => "Nobody answered several times in a row.".into(),
        RestReason::NoAnswer => format!("{name} ended its turn without asking anyone."),
        RestReason::Failed => format!("{name} couldn’t go on."),
        RestReason::Unavailable => format!("{name} is unavailable."),
        RestReason::Result | RestReason::Answered | RestReason::Stopped | RestReason::Earlier => return None,
    };
    Some(format!("{what} A message takes it up again."))
}

/// Its turn has begun there.
fn delivered(group_chat: &GroupChat, grant: &Grant) -> bool {
    group_chat.outbox.iter().any(|d| d.id == grant.key.grant && d.status == DeliveryStatus::Accepted)
}
fn limit<'a>(group_chat: &'a GroupChat, grant: &Grant) -> Option<&'a Limit> {
    group_chat.limited.as_ref().filter(|l| l.grant == grant.key.grant)?.limit.as_ref()
}

/// Nobody works: whoever has the turn hasn't begun, or stopped at a usage limit, or is still joining.
fn waits(group_chat: &GroupChat) -> bool {
    match &group_chat.grant {
        Some(grant) => !delivered(group_chat, grant) || limit(group_chat, grant).is_some(),
        None => group_chat.joining().next().is_some(),
    }
}

pub(super) const AFTER_ITS_TASK: &str = "it answers after its current task";

/// Who it waits for and why, from what's confirmed. How long it takes says nothing by itself.
pub(super) fn waiting_for(group_chat: &GroupChat, lookup: impl Fn(&str, Option<&String>) -> Computer, facts: &Facts) -> Option<WaitingFor> {
    let moment = |at| kuvo_store::time_labels::card_moment(at, facts.now, &facts.zone).map(|t| t.words).unwrap_or_default();
    let place = |m: &Member| lookup(m.admission.computer.as_deref().unwrap_or(""), m.computer_name.as_ref());
    let away = |c: &Computer| c.freshness == Freshness::Unavailable;
    let waiting = |computer: &Computer| {
        match computer.notice.as_ref().filter(|note| **note != reconnecting(&computer.name)) {
            Some(note) => (Why::Queued, note.clone()),
            None => (Why::Offline, format!("{} is offline", computer.name)),
        }
    };
    if let Some(grant) = &group_chat.grant {
        let id = &grant.key.member;
        let computer = place(group_chat.member(id)?);
        let limit = limit(group_chat, grant).filter(|l| l.until.is_none_or(|until| until > facts.now));
        let until = limit.and_then(|l| l.until);
        let (why, words) = if away(&computer) {
            waiting(&computer)
        } else if limit.is_some() {
            (Why::Limit, until.map_or_else(|| "at its usage limit".into(), |at| format!("at its limit until {}", moment(at))))
        } else if delivered(group_chat, grant) {
            (Why::NoReply, "no reply yet".into())
        } else if facts.arrived {
            (Why::Queued, AFTER_ITS_TASK.into())
        } else {
            (Why::Sending, format!("on its way to {}", computer.name))
        };
        let leads = *id == group_chat.leader_id();
        return Some(WaitingFor {
            id: grant.key.grant.clone(),
            kind: WaitingKind::Turn,
            member: pick(id),
            leads,
            since: grant.since.into(),
            since_words: moment(grant.since),
            why,
            why_words: words,
            until: until.map(Into::into),
            go_on: !leads,
            leaders: if leads { group_chat.leaders().map(pick).collect() } else { vec![] },
        });
    }
    let (m, since) = group_chat.joining().find_map(|m| Some((m, m.invited_at?)))?;
    let computer = place(m);
    let id = m.admission.member.as_ref()?;
    let leads = *id == group_chat.leader_id();
    let (why, words) = if away(&computer) {
        waiting(&computer)
    } else {
        (Why::Sending, "it hasn’t joined yet".into())
    };
    Some(WaitingFor {
        id: m.admission.operation.clone(),
        kind: WaitingKind::Joining,
        member: pick(id),
        leads,
        since: since.into(),
        since_words: moment(since),
        why,
        why_words: words,
        until: None,
        go_on: !leads,
        leaders: if leads { group_chat.leaders().map(pick).collect() } else { vec![] },
    })
}

/// What only this computer's service knows of a chat.
pub struct Facts {
    pub now: u64,
    pub zone: jiff::tz::TimeZone,
    /// The live turn's computer has it.
    pub arrived: bool,
}

pub(super) fn answering(name: &str) -> String {
    format!("{name} is answering…")
}

/// What goes on, in one sentence. Whose turn it is names them.
fn doing(group_chat: &GroupChat) -> String {
    let Some(grant) = &group_chat.grant else {
        return status(group_chat).into();
    };
    let member = group_chat.member(&grant.key.member);
    let name = member.map_or("A member", |m| &m.name);
    if waits(group_chat) {
        return match member.and_then(|m| m.computer_name.as_ref()) {
            Some(computer) => format!("Waiting for {name} on {computer}"),
            None => format!("Waiting for {name}"),
        };
    }
    match grant.kind {
        _ if grant.work => format!("{name} is looking after the work…"),
        GrantKind::Speak | GrantKind::Mention => answering(name),
        GrantKind::Plan => format!("{name} is planning…"),
        GrantKind::Choose => format!("{name} is choosing the next step…"),
        GrantKind::Record => format!("{name} is writing the result…"),
    }
}
/// A chat's newest message in one plain line, after who said it: "Mira: The build passed." What it
/// says of itself ("Mira joined the group chat.") names no one twice, and a pass says nothing.
/// It travels in `activity`, which every version reads, so a chat on another computer has it too.
fn last_line(group_chat: &GroupChat) -> Option<String> {
    group_chat.messages.iter().rev().find_map(|message| {
        let name = match message.kind {
            MessageKind::User => Some("You"),
            MessageKind::Speech | MessageKind::Question => message.author.as_ref().and_then(|author| {
                group_chat.members.iter().find(|m| m.admission.member.as_ref() == Some(author)).map(|m| m.name.as_str())
            }).filter(|name| !name.is_empty()),
            _ => None,
        };
        crate::preview::said_by(name, &files::said(message))
    })
}

pub fn summary(group_chat: &GroupChat, host_name: String, now: u64) -> GroupChatSummary {
    let last = group_chat.messages.last();
    let activity_at = last.map_or(group_chat.created_at, |m| m.at);
    let others: Vec<_> = group_chat.members.iter()
        .filter(|m| m.admission.status == Admission::Joined)
        .filter_map(|m| m.admission.member.as_ref())
        .filter(|id| !matches!(id, MemberId::Bot(bot) if bot == &group_chat.leader))
        .map(pick)
        .collect();
    GroupChatSummary {
        session_providers: None,
        other_members: (!others.is_empty()).then_some(others),
        group_chat: link(&group_chat.group_chat),
        host_name,
        leader: group_chat.leader.clone(),
        name: group_chat.name.clone(),
        state: group_chat.state,
        end: group_chat.result().map(|r| r.end),
        revision: group_chat.revision.into(),
        created_at: None,
        activity_at: activity_at.into(),
        activity: last_line(group_chat).unwrap_or_else(|| status(group_chat).into()),
        time_words: when(activity_at, now),
        unread: last.is_some_and(|m| m.sequence > group_chat.viewed_through),
        waits_for_you: Some(asks::waiting(group_chat).len().into()),
        waiting: Some(waits(group_chat)),
        attention: rest_words(group_chat),
        open: None,
        status: if group_chat.state == GroupChatState::Resting { String::new() } else { doing(group_chat) },
        freshness: Freshness::Fresh,
        notice: None,
    }
}

/// What goes on with a part, in a few words. `away`: its computer, while that isn't there.
fn part_words(group_chat: &GroupChat, recorded: &Recorded, t: &Task, away: Option<String>) -> String {
    let because = |what: &str, why: Option<String>| match why {
        Some(why) => format!("{what}, {why}"),
        None => what.to_owned(),
    };
    let name = group_chat.name_of(&t.assignment.member);
    match t.status {
        TaskStatus::Proposed => String::new(),
        TaskStatus::Pending => match &t.stuck {
            Some(Stuck { why: types::Why::Declined(_), .. }) => "Declined".into(),
            Some(stuck) if stuck.why.for_good() => because("Can’t start", stuck.why.words(name)),
            _ => {
                let ready = t.depends_on.iter().all(|id| recorded.tasks.iter().any(|o| o.id == *id && o.status == TaskStatus::Completed));
                match away.filter(|_| ready) {
                    Some(computer) => format!("Waiting for {computer}"),
                    None => "Waiting to start".into(),
                }
            }
        },
        TaskStatus::Started => match away {
            Some(computer) => format!("Began, waiting for {computer}"),
            None => "Working".into(),
        },
        TaskStatus::Completed => "Done".into(),
        TaskStatus::Failed => "Failed".into(),
        TaskStatus::Refused => match t.stuck.as_ref().map(|s| &s.why) {
            None | Some(types::Why::Declined(_)) => "Declined".into(),
            Some(why) => because("Not done", why.words(name)),
        },
        TaskStatus::Cancelled if t.depends_on.iter().any(|id| {
            group_chat.task(id).is_some_and(|(_, o)| o.ended() && o.status != TaskStatus::Completed)
        }) => "Not started".into(),
        TaskStatus::Cancelled if t.stuck.as_ref().is_some_and(|s| !s.on_its_way) => "Cancelled after it began".into(),
        TaskStatus::Cancelled if t.stuck.is_some() => "Cancelled, may have begun".into(),
        TaskStatus::Cancelled => "Cancelled".into(),
    }
}

fn result(
    group_chat: &GroupChat,
    index: usize,
    waiting: &[asks::Waits],
    away: &dyn Fn(&MemberId) -> Option<String>,
    now: u64,
) -> Reply<ResultCard> {
    let recorded = &group_chat.results[index];
    let r = &recorded.result;
    let name = |id: &MemberId| group_chat.member(id).map_or("someone else", |m| &m.name);
    let mut tasks = vec![];
    for t in &recorded.tasks {
        // Whoever had it first keeps a row, which says where it went.
        for (n, given) in t.given.iter().enumerate() {
            let to = t.given.get(n + 1).map_or(&t.assignment.member, |next| &next.member);
            let to = format!("Given to {}", name(to));
            tasks.push(Part {
                id: format!("{}_was_{n}", t.id),
                member: pick(&given.member),
                task: t.assignment.task.clone(),
                depends_on: vec![],
                status: TaskStatus::Cancelled,
                words: given.why.words(name(&given.member)).map_or(to.clone(), |why| format!("{to}, {why}")),
            });
        }
        tasks.push(Part {
            id: t.id.clone(),
            member: pick(&t.assignment.member),
            task: t.assignment.task.clone(),
            depends_on: t.depends_on.clone(),
            status: t.status,
            words: part_words(group_chat, recorded, t, away(&t.assignment.member)),
        });
    }
    let mut open = vec![];
    for (i, q) in r.open.iter().enumerate() {
        let waits = waiting.iter().any(|w| matches!(w, asks::Waits::Question(of, n) if of.result.id == r.id && *n == i));
        let own = recorded.answers.iter().find(|a| a.question == i).and_then(|a| Some((a.text.clone()?, "You".into(), a.at)));
        let answer = own.or_else(|| {
            let later = asks::later(group_chat, index, &q.point)?;
            let text = later.result.decided.iter().find(|d| d.point == q.point)?.text.clone();
            let leader = group_chat.member(&MemberId::Bot(later.leader.clone()))?.name.clone();
            Some((text, leader, later.at))
        });
        let mut shown = serde_json::json!({
            "id":format!("open_{i}"),"point":q.point,"question":q.question,"missing":q.missing,"cites":q.cites,
            "positions":super::result::positions(group_chat, q),
            "forYou":waits.then_some(true),
            "answer":answer.map(|(text, by, at)| serde_json::json!({"text":text,"by":by,"at":at,"timeWords":when(at, now)})),
        });
        // (What it doesn't have is left out: a client takes no null.)
        shown.as_object_mut().expect("made here").retain(|_, value| !value.is_null());
        open.push(shown);
    }
    Ok(ResultCard {
        id: r.id.clone(),
        at: recorded.at.into(),
        leader: recorded.leader.clone(),
        end: r.end,
        fallback: r.fallback,
        summary: r.summary.clone(),
        decided: serde_json::from_value(serde_json::to_value(&r.decided)?)?,
        open: serde_json::from_value(open.into())?,
        tasks,
    })
}

/// How many of `messages` are a page, by their number and their size as they're sent.
fn fits<'a>(messages: impl Iterator<Item = &'a Message>, most: usize, most_bytes: usize) -> usize {
    let mut bytes = 0;
    messages
        .take(most)
        .take_while(|m| {
            let first = bytes == 0;
            bytes += serde_json::to_vec(m).map_or(most_bytes, |sent| sent.len());
            first || bytes <= most_bytes
        })
        .count()
}

/// Bound both the number and size of rows. The cursor names the last row
/// actually sent, including when a new speaker has a long backlog.
pub fn page(group_chat: &GroupChat, after: u64) -> (&[Message], bool) {
    let start = group_chat.messages.partition_point(|m| m.sequence <= after);
    let rest = &group_chat.messages[start..];
    let count = fits(rest.iter(), 100, 192 * 1024);
    (&rest[..count], count < rest.len())
}

/// The message after which `reading` begins, as the chat is now.
pub(super) fn starts(group_chat: &GroupChat, reading: Reading) -> u64 {
    if !reading.newest && reading.before.is_none() {
        return reading.after;
    }
    let end = reading.before.map_or(group_chat.messages.len(), |before| group_chat.messages.partition_point(|m| m.sequence < before));
    let said = &group_chat.messages[..end];
    let first = said.len() - fits(said.iter().rev(), 50, 64 * 1024);
    let start = first.checked_sub(1).map_or(0, |last| said[last].sequence);
    if reading.before.is_some() { start } else { start.max(reading.after) }
}

/// With the messages after `after`, up to the one before `before`.
pub fn detail(group_chat: &GroupChat, reader: &Reader, after: u64, before: Option<u64>, facts: &Facts) -> Reply<GroupChatDetail> {
    let computers = computers(reader);
    let lookup = |key: &str, name: Option<&String>| {
        computers
            .iter()
            .find(|c| c.key == key)
            .cloned()
            .unwrap_or_else(|| Computer {
                key: key.into(),
                name: name.cloned().unwrap_or_else(|| "Unknown computer".into()),
                freshness: Freshness::Unavailable,
                notice: Some("Computer unavailable".into()),
            })
    };
    let now = facts.now;
    let view = reader.view();
    let offline = |c: &Computer| {
        let peer = view.roster.members.iter().find(|m| encode(&m.key) == c.key).filter(|_| view.relay_connected)?;
        c.notice.as_ref().filter(|notice| **notice == reconnecting(&c.name))?;
        let since = kuvo_store::time_labels::card_moment(view.away_since(&peer.key)? as u64, now, &facts.zone)?;
        Some(format!("{} has been offline since {}", c.name, since.words))
    };
    let members = group_chat
        .members
        .iter()
        .filter_map(|m| {
            let a = &m.admission;
            let id = a.member.clone().or_else(|| match &m.spec {
                MemberSpec::Bot(b) => Some(MemberId::Bot(b.clone())),
                MemberSpec::Session(s) => Some(MemberId::Session(s.clone())),
                _ => None,
            })?;
            let current = owner(reader, &id).ok();
            let computer = lookup(
                current.as_deref().or(a.computer.as_deref()).unwrap_or(""),
                m.computer_name.as_ref(),
            );
            // (A bot of another computer in a chat from an earlier version, until it joins.)
            let known = match &id {
                MemberId::Bot(bot) if m.name.is_empty() => bot_elsewhere(reader, bot).ok().flatten().map(|bot| bot.name),
                _ => None,
            };
            let name = known.unwrap_or_else(|| if m.name.is_empty() { "A bot".into() } else { m.name.clone() });
            let available = current.is_some()
                && computer.freshness == Freshness::Fresh
                && a.status == Admission::Joined
                && m.unavailable.is_none();
            // (One that never began isn't anywhere either: its reason says why.)
            let gone = a.status == Admission::Joined
                && a.computer.as_deref().is_some_and(|computer| deleted(reader, &id, computer));
            let words = gone
                .then(|| format!("{name} was deleted."))
                .or_else(|| a.reason.clone())
                .or_else(|| m.unavailable.clone())
                .or_else(|| offline(&computer).or_else(|| computer.notice.clone()))
                .or_else(|| match a.status {
                    Admission::Starting => {
                        Some(format!("Starting {name} on {}…", computer.name))
                    }
                    Admission::Pending => Some(format!("Checking {name}…")),
                    Admission::Joined if !available => Some(format!("Checking {name}…")),
                    _ => None,
                });
            Some(Seat {
                person: Person {
                    member: pick(&id),
                    name,
                    conversation: a.conversation.clone(),
                    look: match &id {
                        MemberId::Bot(bot) => view.bot_look(&computer.key, bot)
                            .and_then(|l| serde_json::from_value(serde_json::to_value(l).ok()?).ok()),
                        MemberId::Session(_) => None,
                    },
                    computer,
                    provider: None,
                    model: m.model.clone(),
                    job: None,
                },
                available,
                words,
                admission: a.status,
            })
        })
        .collect();
    let (mut rows, mut more) = page(group_chat, after);
    if let Some(before) = before {
        (rows, more) = (&rows[..rows.partition_point(|m| m.sequence < before)], false);
    }
    let messages = rows
        .iter()
        .map(|m| Line {
            sequence: m.sequence.into(),
            at: m.at.into(),
            time_words: when(m.at, now),
            kind: m.kind,
            author: m.author.as_ref().map(pick),
            text: if m.kind == MessageKind::Request
                && let Some(author) = m.author.as_ref().and_then(|id| group_chat.member(id))
            {
                format!("{} wants to add something. “{}”", author.name, m.text)
            } else if let Some(r) = m.result_id.as_ref().and_then(|id| group_chat.recorded(id)) {
                super::result::words(group_chat, &r.result)
            } else {
                files::words(&m.text)
            },
            reply_to: m.reply_to.map(Into::into),
            mentions: (!m.mentions.is_empty()).then(|| m.mentions.iter().map(pick).collect()),
            attachments: (!m.attachments.is_empty()).then(|| m.attachments.clone()),
            files: (!m.files.is_empty()).then(|| m.files.iter().map(files::shown).collect()),
            result_id: m.result_id.clone(),
            answers: m.answers.clone(),
        })
        .collect();
    let stage = group_chat
        .agenda
        .iter()
        .find(|p| p.decision.is_none())
        .map(|p| p.stage);
    let wait = group_chat
        .checks
        .iter()
        .find(|c| c.outcome.is_none() && group_chat.state == GroupChatState::WaitingForEvidence)
        .map(|c| Waiting {
            reason: group_chat
                .agenda
                .iter()
                .find(|point| point.plan.id == c.wait.need.point)
                .and_then(|point| point.plan.sources.iter().find(|s| s.id == c.wait.need.source))
                .map_or_else(|| c.wait.need.source.clone(), |s| s.role.clone()),
            needed_by: c.wait.needed_by.into(),
            computer: lookup(&c.wait.operation.computer, None),
        });
    let live = group_chat.state != GroupChatState::Resting;
    let waiting = asks::waiting(group_chat);
    let away = |id: &MemberId| {
        let there = owner(reader, id).ok().or_else(|| group_chat.member(id)?.admission.computer.clone())?;
        view.roster.members.iter()
            .find(|m| encode(&m.key) == there && view.relay_connected && view.away(&m.key) && !view.wakes_by_itself(&m.key))
            .map(|m| m.name.clone())
    };
    let results = (0..group_chat.results.len()).map(|i| result(group_chat, i, &waiting, &away, now)).collect::<Reply<Vec<_>>>()?;
    Ok(GroupChatDetail {
        sequence: group_chat.revision.into(),
        summary: summary(group_chat, computers[0].name.clone(), now),
        purpose: group_chat.purpose.clone(),
        members,
        question: group_chat.grant.as_ref().map(|g| g.question.clone()),
        speaker: group_chat.grant.as_ref().map(|g| pick(&g.key.member)),
        speaker_prompt: group_chat.grant.as_ref().map(|g| g.key.prompt.clone()),
        line: None,
        stage,
        stage_words: stage.map(|s| {
            match s {
                Stage::Gather => "Gathering evidence",
                Stage::Propose => "Considering a proposal",
                Stage::Resolve => "Resolving objections",
                Stage::Record => "Recording the decision",
            }
            .into()
        }),
        status: doing(group_chat),
        rest: group_chat.rest.as_ref().map(|rest| Resting {
            reason: match rest.reason {
                RestReason::Result => Reason::Result,
                RestReason::Answered => Reason::Answered,
                RestReason::Stopped => Reason::Stopped,
                RestReason::NoAnswer => Reason::NoAnswer,
                RestReason::Failed => Reason::Failed,
                RestReason::Unavailable => Reason::Unavailable,
                RestReason::Earlier => Reason::Earlier,
            },
            at: rest.at.into(),
            member: rest.member.as_ref().map(pick),
            words: rest_words(group_chat),
            leaders: match rest.reason {
                RestReason::NoAnswer | RestReason::Failed | RestReason::Unavailable => Some(group_chat.leaders().map(pick).collect::<Vec<_>>())
                    .filter(|l| !l.is_empty()),
                _ => None,
            },
        }),
        waiting: waiting_for(group_chat, lookup, facts),
        wait,
        page: Some(Page {
            after: after.into(),
            through: rows.last().map_or(after, |m| m.sequence).into(),
            more,
            messages,
        }),
        result: results.last().cloned(),
        results,
        deliveries: group_chat
            .receipts
            .iter()
            .filter_map(|r| match &r.response {
                Response::Client(c) => Some(c.clone()),
                _ => None,
            })
            .collect(),
        actions: Actions {
            send: true,
            stop: live || group_chat.tasks().any(|t| t.status == TaskStatus::Pending),
            viewed: true,
        },
        asks: Some(asks::cards(group_chat)).filter(|a| !a.is_empty())
            .map(|a| serde_json::from_value(a.into())).transpose()?,
    })
}

pub fn stale(d: &mut GroupChatDetail, c: &Computer) {
    d.summary.freshness = Freshness::Stale;
    d.summary.notice = c
        .notice
        .clone()
        .or_else(|| Some(format!("Checking {}…", c.name)));
    d.status = d.summary.notice.clone().unwrap_or_default();
    d.speaker = None;
    d.speaker_prompt = None;
    d.line = None;
    if let Some(waiting) = &mut d.waiting {
        waiting.go_on = false;
        waiting.leaders.clear();
    }
    if let Some(rest) = &mut d.rest {
        rest.leaders = None;
    }
    d.actions = Actions {
        send: false,
        stop: d.summary.state != GroupChatState::Resting,
        viewed: false,
    };
}

/// Resolve typed names once. The host persists the resulting ID and operation.
/// The root conversation of a bot and its bot ID describe a single member.
pub fn resolve(
    reader: &Reader,
    group_chat: &GroupChatRef,
    spec: &MemberSpec,
    operation: &str,
) -> Reply<Member> {
    let directory = candidates(reader);
    let (id, computer, name, conversation, model, status, reason) = match spec {
        MemberSpec::Fresh(fresh) => {
            let mut matches = directory.computers.into_iter().filter(|c| {
                c.key == fresh.computer || c.name.eq_ignore_ascii_case(&fresh.computer)
            });
            let c = matches
                .next()
                .ok_or_else(|| GroupChatError::Refused(format!("Couldn’t find {}.", fresh.computer)))?;
            if matches.next().is_some() {
                return Err(GroupChatError::Refused("Choose a computer by its ID.".into()));
            }
            let hash = service::digest(&(group_chat, operation))?;
            let id = MemberId::Session(format!("ses_{}", &hash[..32]));
            let reason = c.notice.clone();
            (
                id,
                c,
                fresh.title.clone(),
                None,
                Some(fresh.model.clone()),
                Admission::Starting,
                reason,
            )
        }
        MemberSpec::Bot(value) | MemberSpec::Session(value) => {
            let mut exact = vec![];
            let mut named = vec![];
            for c in directory.candidates {
                let p = &c.person;
                let id = match &p.member {
                    Pick::Bot(b) => MemberId::Bot(b.bot.clone()),
                    Pick::Session(s) => MemberId::Session(s.session.clone()),
                };
                let pinned = match (&id, spec) {
                    (MemberId::Bot(bot), MemberSpec::Bot(_)) => bot == value,
                    (_, MemberSpec::Session(_)) => p.conversation.as_ref() == Some(value),
                    _ => false,
                };
                if pinned {
                    exact.push((id, c))
                } else if matches!(
                    (&id, spec),
                    (MemberId::Bot(_), MemberSpec::Bot(_))
                        | (MemberId::Session(_), MemberSpec::Session(_))
                ) && p.name.eq_ignore_ascii_case(value)
                {
                    named.push((id, c))
                }
            }
            let mut matches = if exact.is_empty() { named } else { exact };
            if matches.len() > 1 {
                let names = matches
                    .iter()
                    .map(|(_, c)| format!("{} on {}", c.person.name, c.person.computer.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(GroupChatError::Refused(format!(
                    "Choose one conversation by ID. Matches include {names}."
                )));
            }
            let (id, c) = matches.pop().ok_or_else(|| {
                GroupChatError::Refused(format!(
                    "Couldn’t find {value} in the available conversations."
                ))
            })?;
            let p = c.person;
            let status = if p.computer.key == reader.view().roster.local().id {
                Admission::Joined
            } else {
                Admission::Pending
            };
            (
                id,
                p.computer,
                p.name,
                p.conversation,
                p.model,
                status,
                c.reason,
            )
        }
    };
    Ok(Member {
        spec: spec.clone(),
        name,
        computer_name: Some(computer.name),
        model,
        admission: AdmissionReceipt {
            operation: operation.into(),
            member: Some(id),
            computer: Some(computer.key),
            conversation,
            status: if reason.is_some() {
                Admission::Failed
            } else {
                status
            },
            reason: reason.clone(),
        },
        unavailable: reason,
        read_through: 0,
        invited_at: None,
    })
}
