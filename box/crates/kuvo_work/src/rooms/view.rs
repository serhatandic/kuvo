//! Public facts only. A peer's last snapshot never confers authority.
use super::*;
use kuvo_peers::{
    directory::{AgentKind, RecordScope},
    setup_lists::Reader,
};
use kuvo_protocol::routes::types::{
    GetKuvoRoomsCandidatesStatus200CandidatesItem as Candidate,
    GetKuvoRoomsCandidatesStatus200CandidatesItemPerson as Person,
    GetKuvoRoomsCandidatesStatus200CandidatesItemPersonMember as Pick,
    GetKuvoRoomsIdStatus200Actions as Actions, GetKuvoRoomsIdStatus200MembersItem as Seat,
    GetKuvoRoomsIdStatus200Page as Page, GetKuvoRoomsIdStatus200PageMessagesItem as Line,
    GetKuvoRoomsIdStatus200Result as ResultCard, GetKuvoRoomsIdStatus200ResultNote as Note,
    GetKuvoRoomsIdStatus200ResultNoteStatus as Saved,
    GetKuvoRoomsIdStatus200ResultTasksItem as Part, GetKuvoRoomsIdStatus200Wait as Waiting,
    GetKuvoRoomsStatus200ComputersItem as Computer,
};
pub(super) use kuvo_protocol::routes::types::{
    GetKuvoRoomsStatus200ComputersItemFreshness as Freshness,
    GetKuvoRoomsStatus200RoomsItemRoom as Link,
};
use kuvo_wire::keys::encode;

pub fn link(room: &RoomRef) -> Link {
    Link {
        host: room.host.clone(),
        id: room.id.to_string(),
    }
}
pub fn reference(link: &Link) -> Reply<RoomRef> {
    Ok(RoomRef {
        host: link.host.clone(),
        id: link.id.parse().map_err(|_| RoomError::Missing)?,
    })
}
fn pick(id: &MemberId) -> Pick {
    use kuvo_protocol::routes::types::{
        GetKuvoRoomsCandidatesStatus200CandidatesItemPersonMemberBot as Bot,
        GetKuvoRoomsCandidatesStatus200CandidatesItemPersonMemberSession as Session,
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
    let unknown = || RoomError::Unavailable("Checking where this conversation is…".into());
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
        let (freshness, notice) = match v.confirmed_announcement(&key) {
            _ if !v.relay_connected || v.away(&m.key) => (
                Freshness::Unavailable,
                Some(format!("Reconnecting to {name}…")),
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
        for a in v.room_candidates(key.as_ref()) {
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
fn status(room: &Room) -> &'static str {
    match room.state {
        RoomState::AwaitingPurpose => "Waiting for your first message",
        RoomState::Planning => "Planning",
        RoomState::Discussing => "Discussing",
        RoomState::WaitingForEvidence => "Waiting for a check",
        RoomState::Recording => "Writing the result",
        RoomState::Closed => match room.result.as_ref().map(|r| r.end) {
            Some(EndKind::Decided) => "Decided",
            Some(EndKind::Stopped) => "Stopped by you",
            Some(EndKind::Open) => "Still open",
            _ => "Incomplete",
        },
    }
}
pub fn summary(room: &Room, host_name: String, now: u64) -> RoomSummary {
    let last = room.messages.last();
    let activity_at = last.map_or(room.created_at, |m| m.at);
    RoomSummary {
        room: link(&room.room),
        host_name,
        leader: room.leader.clone(),
        name: room.name.clone(),
        state: room.state,
        end: room.result.as_ref().map(|r| r.end),
        revision: room.revision.into(),
        activity_at: activity_at.into(),
        activity: last
            .map(|m| m.text.chars().take(160).collect())
            .unwrap_or_else(|| status(room).into()),
        time_words: when(activity_at, now),
        unread: last.is_some_and(|m| m.sequence > room.viewed_through),
        attention: room
            .result
            .as_ref()
            .filter(|r| r.fallback)
            .map(|_| "Partial result".into()),
        freshness: Freshness::Fresh,
        notice: None,
    }
}

fn result(room: &Room, r: &RoomResult) -> Reply<ResultCard> {
    let tasks = room
        .tasks
        .iter()
        .map(|t| Part {
            id: t.id.clone(),
            member: pick(&t.assignment.member),
            task: t.assignment.task.clone(),
            depends_on: t.depends_on.clone(),
            status: t.status,
            words: match t.status {
                TaskStatus::Proposed => "Proposed",
                TaskStatus::Pending => "Waiting to start",
                TaskStatus::Started => "Started",
                TaskStatus::Completed => "Completed",
                TaskStatus::Failed => "Failed",
                TaskStatus::Refused => "Declined",
                TaskStatus::Cancelled => "Cancelled",
            }
            .into(),
        })
        .collect();
    let note = room.outbox.iter().find_map(|d| {
        let Effect::Note(item) = &d.effect else {
            return None;
        };
        let number = item.number;
        let (status, words) = match d.status {
            DeliveryStatus::Pending => (Saved::Pending, format!("Waiting to save to #{number}")),
            DeliveryStatus::Accepted => (Saved::Saved, format!("Saved to #{number}")),
            DeliveryStatus::Failed => (
                Saved::Failed,
                d.reason
                    .clone()
                    .unwrap_or_else(|| format!("Couldn’t save to #{number}")),
            ),
        };
        Some(Note {
            item: item.id.clone(),
            number: number.into(),
            status,
            words,
        })
    });
    Ok(ResultCard {
        id: r.id.clone(),
        end: r.end,
        fallback: r.fallback,
        summary: r.summary.clone(),
        decided: serde_json::from_value(serde_json::to_value(&r.decided)?)?,
        open: serde_json::from_value(serde_json::to_value(&r.open)?)?,
        tasks,
        note,
        answer_conversation: None,
    })
}

/// Bound both the number and size of rows. The cursor names the last row
/// actually sent, including when a new speaker has a long backlog.
pub fn page(room: &Room, after: u64) -> (&[Message], bool) {
    let start = room.messages.partition_point(|m| m.sequence <= after);
    let rest = &room.messages[start..];
    let mut bytes = 0;
    let count = rest
        .iter()
        .take(100)
        .take_while(|m| {
            let first = bytes == 0;
            bytes += m.text.len() + 128;
            first || bytes <= 192 * 1024
        })
        .count();
    (&rest[..count], count < rest.len())
}

pub fn detail(room: &Room, reader: &Reader, after: u64) -> Reply<RoomDetail> {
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
    let now = reader.now() as u64;
    let view = reader.view();
    let members = room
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
            let available = current.is_some()
                && computer.freshness == Freshness::Fresh
                && a.status == Admission::Joined
                && m.unavailable.is_none();
            let words = a
                .reason
                .clone()
                .or_else(|| m.unavailable.clone())
                .or_else(|| computer.notice.clone())
                .or_else(|| match a.status {
                    Admission::Starting => {
                        Some(format!("Starting {} on {}…", m.name, computer.name))
                    }
                    Admission::Pending => Some(format!("Checking {}…", m.name)),
                    Admission::Joined if !available => Some(format!("Checking {}…", m.name)),
                    _ => None,
                });
            Some(Seat {
                person: Person {
                    member: pick(&id),
                    name: m.name.clone(),
                    conversation: a.conversation.clone(),
                    look: match &id {
                        MemberId::Bot(bot) => view.bot_look(&computer.key, bot)
                            .and_then(|l| serde_json::from_value(serde_json::to_value(l).ok()?).ok()),
                        MemberId::Session(_) => None,
                    },
                    computer,
                    model: m.model.clone(),
                    job: None,
                },
                available,
                words,
                admission: a.status,
            })
        })
        .collect();
    let (rows, more) = page(room, after);
    let messages = rows
        .iter()
        .map(|m| Line {
            sequence: m.sequence.into(),
            at: m.at.into(),
            time_words: when(m.at, now),
            kind: m.kind,
            author: m.author.as_ref().map(pick),
            text: if m.kind == MessageKind::Request
                && let Some(author) = m.author.as_ref().and_then(|id| room.member(id))
            {
                format!("{} wants to add something. “{}”", author.name, m.text)
            } else {
                m.text.clone()
            },
            reply_to: m.reply_to.map(Into::into),
            mentions: (!m.mentions.is_empty()).then(|| m.mentions.iter().map(pick).collect()),
            attachments: (!m.attachments.is_empty()).then(|| m.attachments.clone()),
            result_id: m.result_id.clone(),
        })
        .collect();
    let stage = room
        .agenda
        .iter()
        .find(|p| p.decision.is_none())
        .map(|p| p.stage);
    let wait = room
        .checks
        .iter()
        .find(|c| c.outcome.is_none() && room.state == RoomState::WaitingForEvidence)
        .map(|c| Waiting {
            reason: room
                .agenda
                .iter()
                .find(|point| point.plan.id == c.wait.need.point)
                .and_then(|point| point.plan.sources.iter().find(|s| s.id == c.wait.need.source))
                .map_or_else(|| c.wait.need.source.clone(), |s| s.role.clone()),
            needed_by: c.wait.needed_by.into(),
            computer: lookup(&c.wait.operation.computer, None),
        });
    let live = room.state != RoomState::Closed;
    Ok(RoomDetail {
        sequence: room.revision.into(),
        summary: summary(room, computers[0].name.clone(), now),
        purpose: room.purpose.clone(),
        members,
        question: room.grant.as_ref().map(|g| g.question.clone()),
        speaker: room.grant.as_ref().map(|g| pick(&g.key.member)),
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
        status: if let Some(grant) = &room.grant
            && let Some(member) = room.member(&grant.key.member)
        {
            let name = &member.name;
            match grant.kind {
                GrantKind::Speak | GrantKind::Mention => format!("{name} is answering…"),
                GrantKind::Plan => format!("{name} is planning…"),
                GrantKind::Choose => format!("{name} is choosing the next step…"),
                GrantKind::Record => format!("{name} is writing the result…"),
            }
        } else {
            status(room).into()
        },
        wait,
        page: Some(Page {
            after: after.into(),
            through: rows.last().map_or(after, |m| m.sequence).into(),
            more,
            messages,
        }),
        result: room.result.as_ref().map(|r| result(room, r)).transpose()?,
        deliveries: room
            .receipts
            .iter()
            .filter_map(|r| match &r.response {
                Response::Client(c) => Some(c.clone()),
                _ => None,
            })
            .collect(),
        actions: Actions {
            send: live,
            stop: live,
            viewed: true,
            start_work: !live
                && room
                    .result
                    .as_ref()
                    .is_some_and(|r| !r.fallback && r.end != EndKind::Stopped)
                && !room.tasks.is_empty()
                && room.tasks.iter().all(|t| t.status == TaskStatus::Proposed),
        },
    })
}

pub fn stale(d: &mut RoomDetail, c: &Computer) {
    d.summary.freshness = Freshness::Stale;
    d.summary.notice = c
        .notice
        .clone()
        .or_else(|| Some(format!("Checking {}…", c.name)));
    d.status = d.summary.notice.clone().unwrap_or_default();
    d.speaker = None;
    d.actions = Actions {
        send: false,
        stop: d.summary.state != RoomState::Closed,
        viewed: false,
        start_work: false,
    };
}

/// Resolve typed names once. The host persists the resulting ID and operation.
/// The root conversation of a bot and its bot ID describe a single member.
pub fn resolve(
    reader: &Reader,
    room: &RoomRef,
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
                .ok_or_else(|| RoomError::Refused(format!("Couldn’t find {}.", fresh.computer)))?;
            if matches.next().is_some() {
                return Err(RoomError::Refused("Choose a computer by its ID.".into()));
            }
            let hash = service::digest(&(room, operation))?;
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
                return Err(RoomError::Refused(format!(
                    "Choose one conversation by ID. Matches include {names}."
                )));
            }
            let (id, c) = matches.pop().ok_or_else(|| {
                RoomError::Refused(format!(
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
        answer_by: None,
    })
}
