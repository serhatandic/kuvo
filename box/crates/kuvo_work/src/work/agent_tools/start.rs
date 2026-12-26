//! start_session from a conversation's agent: here, as its conversation's, through the engine's
//! one start, with the Work Queue item it names linked before it sees its task; or on another of
//! your computers, checked here first as a start is and sent with who's calling as this computer
//! knows it. Both counted, and held to the limits you set for its bot (`limits`).

use kuvo_engine::{GroupLeader, ParentLead, StartStep, StartSteps};
use kuvo_peers::{calls::note_homes, directory::Member};
use serde_json::{Map, Value, json};

use super::{
    Caller, Said,
    calls::{AWAY_WORDS, Keep, Went, asleep, name_of, older_words},
    limits::Counted,
    receipts::Operation,
    refused, session_id,
};
use crate::{
    approval::Approval,
    bots::list::limits_from,
    work::{
        Work,
        starts::started_words,
        watch::{address_in, tools::line_of},
    },
};

/// A start's fields a call carries to another computer (the item, too, apart).
const START_FIELDS: &[&str] = &[
    "task", "title", "project", "folder", "chat", "worktree", "model", "effort",
    "approval", "wake", "skills",
];
/// The most rules a start carries.
const MOST_HELD: usize = 300;

/// Of a start cut short between making its session and keeping its task: what's left to do.
pub(in crate::work) fn made_without_task(header: &Value) -> String {
    format!(
        "Kuvo stopped just after it made this session (\"{}\", address {}), so it was never given its task. Give it the task with send_message.",
        header["title"].as_str().filter(|title| !title.is_empty()).unwrap_or("New Session"),
        header["id"].as_str().unwrap_or_default(),
    )
}

/// What a start here keeps as it goes: its session counted for its bot's limits, and the Work
/// Queue item it names (only from its agent's real call) linked before it's given its task.
struct Steps<'a> {
    work: &'a Work,
    counted: &'a Counted,
    /// The call's operation, which keeps what the start got to.
    operation: Option<&'a Operation>,
    item: Option<Value>,
    task: String,
    starter: Value,
}

impl StartSteps for Steps<'_> {
    fn making<'b>(&'b self, making: Value) -> StartStep<'b, std::io::Result<()>> {
        Box::pin(async move {
            match self.operation {
                Some(operation) => operation.keep(json!({ "making": making })).await,
                None => Ok(()),
            }
        })
    }

    fn made(&self, session: &str) {
        self.counted.went(session, false);
    }

    // (What fails to be kept here is only that its task arrived: it goes again under its own ID.)
    fn prompted<'b>(&'b self) -> StartStep<'b> {
        Box::pin(async move {
            if let Some(operation) = self.operation
                && let Ok(mut progress) = operation.progress().await
            {
                progress["prompted"] = json!(true);
                let _ = operation.keep(progress).await;
            }
        })
    }

    fn prompting<'b>(&'b self, session: &'b str) -> StartStep<'b> {
        Box::pin(async move {
            if let (Some(link), Some(item)) = (self.work.links.get(), &self.item) {
                link.link(Some(item), &self.task, self.starter.clone(), session)
                    .await;
            }
        })
    }
}

impl Caller {
    /// The new session's depth under the bot its work is for.
    fn depth(&self) -> u64 {
        if self.bot.is_some() {
            1
        } else {
            self.data["metadata"]["kuvo"]["depth"]
                .as_u64()
                .unwrap_or(1)
                .max(1)
                + 1
        }
    }
}

impl Work {
    /// On the leader's computer, before journaling the first outgoing
    /// Start. A retry replays that journal entry without counting it again.
    /// The leader's additional blocks aren't carried.
    pub async fn reserve_remote_group_chat_start(
        &self,
        invitation: &crate::group_chats::Invitation,
    ) -> crate::group_chats::Reply<()> {
        use crate::group_chats::{MemberId, GroupChatError};
        let MemberId::Session(id) = &invitation.member else { return Err(GroupChatError::Conflict) };
        if !session_id(id) || invitation.computer == self.group_chat_computer()? {
            return Err(GroupChatError::Conflict);
        }
        let leader = self.group_chat_conversation(&MemberId::Bot(invitation.leader.clone())).await?;
        let data = self.list.engine().group_chat_participant(&leader).await.map_err(|_| GroupChatError::Held)?;
        let caller = self.caller_of(leader, data, true);
        if caller.lead(self).rules.iter().any(|rule| !matches!(rule.effect.as_str(), "allow" | "ask")) {
            return Err(GroupChatError::Refused(
                "This bot's blocks can't be carried to that computer. Choose an existing session or start one here.".into(),
            ));
        }
        self.count_start(&caller, caller.depth()).await.map_err(GroupChatError::Refused)?.went(id, false);
        Ok(())
    }

    fn own_key(&self) -> Option<String> {
        self.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key))
    }

    /// Who starts a session on another computer (`as.start`), as this one knows it: its approval as
    /// it comes to here now, its Don't Allows, its model, its line and the bot it works for.
    async fn start_lead(&self, caller: &Caller) -> Value {
        let data = &caller.data;
        let approvals = crate::approval::Approvals::new(&self.home, self.settings.is_mac());
        let bot = caller.works_for();
        let approval = approvals
            .of(
                data,
                bot.is_some(),
                approvals.since_for_read(),
                approvals.default_approval(),
            )
            .effective;
        let held: Vec<Value> = caller
            .lead(self)
            .rules
            .iter()
            .filter(|rule| rule.effect != "allow" && rule.effect != "ask")
            .map(|rule| json!(rule))
            .collect();
        let run = self.home.join("run");
        let own = self.own_key();
        let mut line: Vec<String> = line_of(data).into_iter().map(str::to_owned).collect();
        line.push(caller.session.clone());
        let line = line[line.len().saturating_sub(20)..].to_vec();
        let homes: Map<String, Value> = line
            .iter()
            .filter_map(|session| {
                let known = kuvo_peers::calls::known_home(&run, session)
                    .map(|key| kuvo_wire::keys::encode(&key));
                Some((session.clone(), json!(known.or(own.clone())?)))
            })
            .collect();
        let model = &data["model"];
        let model = match (model["providerID"].as_str(), model["id"].as_str()) {
            (Some(provider), Some(id)) if !provider.is_empty() && !id.is_empty() => {
                let mut model = json!({ "providerID": provider, "id": id });
                if let Some(variant) = data["model"]["variant"]
                    .as_str()
                    .filter(|variant| !variant.is_empty())
                {
                    model["variant"] = json!(variant);
                }
                model
            }
            _ => Value::Null,
        };
        let limits = bot
            .as_ref()
            .and(limits_from(data["metadata"]["kuvo"].get("limits")));
        let limits = bot
            .as_ref()
            .and_then(|bot| {
                let here = crate::bots::here::BotHere::read(&self.bots, &bot.bot)?;
                limits_from(here.described.get("work")?.get("limits"))
            })
            .or(limits);
        let cap_lead = self.list.engine().plan_cap_lead(&caller.session).await;
        json!({
            "approval": approval, "held": held, "model": model, "capLead": cap_lead,
            "works": bot, "own": caller.bot.is_some(), "depth": caller.depth(), "line": line, "limits": limits, "homes": homes,
        })
    }

    /// The leader of a group chat here, for the new session it brings in on another computer: what
    /// it may do now, never what it could when it asked. None once it has blocks of its own:
    /// they stay with it, so that session asks first.
    pub(crate) async fn group_chat_start_lead(
        &self, invitation: &crate::group_chats::Invitation,
    ) -> crate::group_chats::Reply<Option<crate::group_chats::StartLead>> {
        use crate::group_chats::{MemberId, GroupChatError};
        let leader = self.group_chat_conversation(&MemberId::Bot(invitation.leader.clone())).await?;
        let data = self.list.engine().group_chat_participant(&leader).await.map_err(|_| GroupChatError::Held)?;
        let caller = self.caller_of(leader, data, true);
        let start = self.start_lead(&caller).await;
        Ok(start["held"].as_array().is_some_and(Vec::is_empty).then(|| crate::group_chats::StartLead {
            conversation: caller.session, name: caller.name, start,
        }))
    }

    /// The new session a leader here brought in on the computer `key` lives there: what it asks is
    /// answered there at once, before its first rows come.
    pub(crate) async fn group_chat_member_started(&self, invitation: &crate::group_chats::Invitation) {
        use crate::group_chats::MemberId;
        let MemberId::Session(session) = &invitation.member else { return };
        let Some(key) = kuvo_wire::keys::decode_exact::<32>(&invitation.computer) else { return };
        let _ = note_homes(&self.home.join("run"), key, kuvo_store::now_ms(), std::iter::once(session.as_str()));
        if let Ok(leader) = self.group_chat_conversation(&MemberId::Bot(invitation.leader.clone())).await {
            self.note_started_on(&leader, &key);
        }
    }

    pub(crate) async fn start_group_chat_member(
        &self, invitation: &crate::group_chats::Invitation, fresh: &crate::group_chats::FreshSession,
        lead: Option<&crate::group_chats::StartLead>,
    ) -> crate::group_chats::Reply<()> {
        use crate::group_chats::{MemberId, GroupChatError};
        let MemberId::Session(id) = &invitation.member else { return Err(GroupChatError::Conflict) };
        if !session_id(id) || fresh.computer.trim().is_empty() { return Err(GroupChatError::Conflict); }
        if fresh.computer != self.group_chat_computer()? && self.computer_of(Some(&json!(fresh.computer)))
            .map_err(GroupChatError::Refused)?.is_some() { return Err(GroupChatError::Conflict); }
        let engine = self.list.engine();
        let bot = crate::bots::here::BotHere::read(&self.bots, &invitation.leader);
        let local = if let Some(bot) = bot {
            Some(self.group_chat_conversation(&MemberId::Bot(bot.id)).await?)
        } else if invitation.group_chat.host == self.group_chat_computer()? {
            return Err(GroupChatError::Unavailable("The leader moved. Check its current computer.".into()));
        } else {
            None
        };
        let existing = engine.letter_lookup(id).await.map_err(|error| GroupChatError::Unavailable(error.to_string()))?.is_some();
        let here = if let Some(session) = &local {
            let data = engine.letter_lookup(session).await.ok().flatten().ok_or(GroupChatError::Missing)?;
            Some(self.caller_of(session.clone(), data, true))
        } else { None };
        let counted = if let Some(caller) = here.as_ref().filter(|_| !existing) {
            Some(self.count_start(caller, caller.depth()).await.map_err(GroupChatError::Refused)?)
        } else { None };
        let parent = here.as_ref().map(|caller| ParentLead {
            name: caller.name.clone(),
            call: None,
            works: caller.works_for().map(|bot| json!(bot)),
            own: caller.bot.is_some(),
            depth: caller.depth(),
        });
        let remote = lead.filter(|_| here.is_none()).and_then(|lead| self.group_chat_lead(invitation, lead));
        let leader = match (&here, &parent, &remote) {
            (Some(caller), Some(parent), _) => GroupLeader::Here(&caller.session, parent),
            (_, _, Some(lead)) => GroupLeader::Elsewhere(lead),
            _ => GroupLeader::Unknown,
        };
        match engine.start_group_chat_session(invitation, fresh, leader).await {
            Ok(session) => {
                if let Some(counted) = counted { counted.went(&session, false); }
                Ok(())
            }
            Err(error) => {
                if let Some(counted) = counted { counted.back(); }
                use http_body_util::BodyExt;
                let body = error.reply().body.collect().await.ok();
                let body: Value = body.and_then(|body| serde_json::from_slice(&body.to_bytes()).ok()).unwrap_or_default();
                Err(GroupChatError::Refused(format!("Couldn't start {} on {}. {}", fresh.title, fresh.computer,
                    body["message"].as_str().unwrap_or("The session couldn't be created."))))
            }
        }
    }

    /// start_session here, for `caller` (none: an agent outside any conversation here).
    pub async fn start_here(
        &self,
        caller: Option<&Caller>,
        args: &Map<String, Value>,
        item: Option<Value>,
        operation: Option<&Operation>,
    ) -> Result<Said, String> {
        let Some(caller) = caller else {
            // (The tool servers here always say which conversation calls.)
            return Ok(refused(
                "Only a conversation on this computer can start sessions here.",
            ));
        };
        // Sent again after it was cut short: the session it made, gone on with.
        if let Some(operation) = operation
            && let Some(said) = self
                .resume_start(caller, operation, item.as_ref(), args)
                .await?
        {
            return Ok(said);
        }
        let depth = caller.depth();
        let counted = match self.count_start(caller, depth).await {
            Ok(counted) => counted,
            Err(why) => return Ok(refused(why)),
        };
        let mut given = args.clone();
        for field in ["computer", "wait", "item"] {
            given.remove(field);
        }
        given.insert("startedBy".into(), json!(caller.session));
        let bot = caller.works_for();
        let works = bot.as_ref().map(|bot| json!(bot));
        let lead = ParentLead {
            name: caller.name.clone(),
            call: operation.map(|operation| operation.key.clone()),
            works,
            own: caller.bot.is_some(),
            depth,
        };
        let task = args
            .get("task")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into();
        let starter = json!({ "session": caller.session, "name": caller.name });
        let steps = Steps {
            work: self,
            counted: &counted,
            operation,
            item,
            task,
            starter,
        };
        match self
            .list
            .engine()
            .start_for_parent(&given, &lead, &steps)
            .await
        {
            Ok(started) => {
                let session = started["session"].as_str().unwrap_or_default();
                counted.went(session, true);
                if let Some(bot) = &bot {
                    self.records.note_changed(&bot.bot);
                    // (Started by the bot itself, for clients to show it looking after it.)
                    if caller.bot.is_some() && started["wakes"].is_array() {
                        self.records.note_oversight(&bot.bot, session, "started");
                    }
                }
                Ok(Said {
                    text: started_words(&started),
                    refused: false,
                    delivery: None,
                    started_session: self.started_session(&started),
                    answered_session: None,
                    wake: Default::default(),
                    send_result: None,
                })
            }
            Err(refusal) => {
                let reply = refusal.reply();
                let status = reply.status;
                use http_body_util::BodyExt;
                let body = reply.body.collect().await.map(|body| body.to_bytes()).ok();
                let body: Value = body
                    .and_then(|body| serde_json::from_slice(&body).ok())
                    .unwrap_or_default();
                // Made, its task not given, or not known to be made: sent again, it's gone on with.
                if operation.is_some() && status == http::StatusCode::BAD_GATEWAY {
                    return Err(match body["session"].as_str() {
                        Some(session) => {
                            counted.went(session, false);
                            "Waiting for the new session to confirm its task.".into()
                        }
                        None => {
                            counted.back();
                            "Waiting for the engine to confirm the session was created.".into()
                        }
                    });
                }
                counted.back();
                Ok(refused(
                    body["message"]
                        .as_str()
                        .unwrap_or("it couldn't be done now"),
                ))
            }
        }
    }

    /// A start cut short, sent again: the session its call made (as its mark says), given its task
    /// if it wasn't yet, and what was said of it; none where none was made, so it's started.
    async fn resume_start(
        &self,
        caller: &Caller,
        operation: &Operation,
        item: Option<&Value>,
        args: &Map<String, Value>,
    ) -> Result<Option<Said>, String> {
        let progress = operation.progress().await
            .map_err(|_| "Waiting for this computer's records of the start.".to_owned())?;
        let Some(engine) = self.list.engine().bot_engine() else {
            return Err("Waiting for the coding agents to answer.".into());
        };
        let begun = progress["begun"] == true || progress["making"].is_object();
        let made = engine.session_of_call(&operation.key, begun).await
            .map_err(|_| "Waiting for the list of sessions here.".to_owned())?;
        let Some(header) = made else {
            if !begun {
                operation.keep(json!({ "begun": true })).await.map_err(|error| format!("Nothing was started: {}", kuvo_store::messages::done::not_begun(&error)))?;
            }
            return Ok(None);
        };
        let Some(session) = header["id"].as_str() else { return Ok(None); };
        let making = &progress["making"];
        if making.is_null() && args.get("task").and_then(Value::as_str).is_some_and(|task| !task.trim().is_empty()) {
            return Ok(Some(refused(made_without_task(&header))));
        }
        if progress["prompted"] != true
            && let Some(text) = making["prompt"]["text"].as_str()
        {
            let task = args.get("task").and_then(Value::as_str).unwrap_or_default();
            if let (Some(link), Some(item)) = (self.links.get(), item) {
                let starter = json!({ "session": caller.session, "name": caller.name });
                link.link(Some(item), task, starter, session).await;
            }
            let letter = kuvo_engine::LetterPrompt {
                id: making["prompt"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                immediate: kuvo_engine::LetterText {
                    text: text.to_owned(),
                    metadata: Some(kuvo_engine::parts_metadata(text)),
                },
                when_queued: None,
                from: caller.name.clone(),
                words: text.to_owned(),
                timing: kuvo_engine::LetterTiming::Legacy { steer: false },
            };
            if self.list.engine().deliver_letter(session, letter).await.is_err() {
                return Err("Waiting for the new session to confirm its task.".into());
            }
            let mut progress = progress.clone();
            progress["prompted"] = json!(true);
            let _ = operation.keep(progress).await;
        }
        let mut started = making["started"].clone();
        if !started.is_object() {
            started = json!({});
        }
        started["session"] = json!(session);
        if started["startedTitle"].is_null() {
            started["startedTitle"] = header["title"].clone();
        }
        Ok(Some(Said {
            text: started_words(&started),
            refused: false,
            delivery: None,
            started_session: self.started_session(&started),
            answered_session: None,
            wake: Default::default(),
            send_result: None,
        }))
    }

    /// The folder of this computer's project named `project` (by its name or its folder).
    pub(super) fn own_project(&self, project: &str) -> Option<String> {
        kuvo_services::git::read_projects(&self.home).ok()?.into_iter()
            .filter(|each| each.get("removed").is_none())
            .find_map(|each| {
                let directory = each.get("directory")?.as_str()?.to_owned();
                let named = each.get("name").and_then(Value::as_str).is_some_and(|name| name.eq_ignore_ascii_case(project));
                (named || directory == project).then_some(directory)
            })
    }

    /// start_session on another of your computers (`peer`), from `caller` here.
    pub async fn start_elsewhere(
        &self,
        peer: Member,
        caller: &Caller,
        args: &Map<String, Value>,
        item: Option<Value>,
    ) -> Said {
        let name = name_of(&peer);
        let text = |field: &str| {
            args.get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let Some(task) = text("task") else {
            return refused("Say what it's to do (task).");
        };
        let older = older_words(&name);
        if !self
            .peers
            .view()
            .advertises(&peer.key, "work.elsewhere.start")
        {
            return refused(older);
        }
        let given = |field: &str| args.get(field).filter(|value| !value.is_null());
        // (One that would leave them out: the session would start without them.)
        if given("skills").is_some()
            && !self.peers.view().advertises(&peer.key, "work.start.skills")
        {
            return refused(format!(
                "{name} needs a newer version of Kuvo to give a session skills. It updates by itself: try again once it has, or start it without skills."
            ));
        }
        if given("approval").is_some_and(|approval| Approval::of(approval).is_none()) {
            return refused("approval is askFirst, acceptEdits or fullAccess.");
        }
        // (A folder here means nothing there.)
        if args.get("chat") != Some(&Value::Bool(true))
            && text("project").is_none()
            && text("folder").is_none()
        {
            return refused(format!(
                "Say where it works on {name}: one of its projects (project; list_projects with computer \"{name}\" lists them), a folder there (folder, a full path), or chat."
            ));
        }
        let start = self.start_lead(caller).await;
        if start["held"].as_array().is_some_and(|held| held.len() > MOST_HELD) {
            return refused(format!(
                "Your rules are too many to carry to {name}. Start it here, or ask the user."
            ));
        }
        let depth = caller.depth();
        let counted = match self.count_start(caller, depth).await {
            Ok(counted) => counted,
            Err(why) => return refused(why),
        };
        let failed = |words: String| {
            counted.back();
            refused(words)
        };
        let run = self.home.join("run");
        let own = self.own_key();
        let mut sent: Map<String, Value> = START_FIELDS
            .iter()
            .filter_map(|field| Some(((*field).to_owned(), given(field)?.clone())))
            .collect();
        sent.insert("task".into(), json!(task));
        // (One of this computer's projects, where it has none of that name: put there for it, as
        // the session starts.)
        if let (Some(project), Some(own)) = (text("project"), own.as_ref())
            && self.peers.view().advertises(&peer.key, kuvo_peers::project_link::FEATURE)
            && let Some(source) = self.own_project(project)
        {
            let mut from = json!({ "from": own, "source": source });
            if let Some(remote) = kuvo_services::git::remote::of(std::path::Path::new(&source)) {
                from["remote"] = json!(remote);
            }
            sent.insert("projectFrom".into(), from);
        }
        // (A computer on beta.62 or older tells the session to review its work unless told not to.)
        sent.insert("review".into(), json!(false));
        if let Some(item) = item.filter(|item| !item.is_null()) {
            sent.insert("item".into(), item);
        }
        match self
            .call_peer(&peer, "start_session", sent, caller, Keep::No, Some(start))
            .await
        {
            Went::Answer(answer) => {
                // (Its words are that computer's: said so, as they would be had they come as a
                // message.)
                let text = if answer.text.starts_with("[On ") {
                    answer.text
                } else {
                    format!("[On {name}] {}", answer.text)
                };
                let started = answer.started_session;
                let session = started.as_ref().map(|started| started.session.as_str())
                    .or_else(|| address_in(&text)).filter(|id| session_id(id));
                match session {
                    // Refused there, with nothing made: it didn't start.
                    None if answer.refused => failed(text),
                    None => Said {
                        text,
                        refused: false,
                        delivery: None,
                        started_session: None,
                        answered_session: None,
                        wake: Default::default(),
                        send_result: None,
                    },
                    Some(session) => {
                        // Made there: it lives there, so a stop or an answer for it goes there at
                        // once, before its first rows come.
                        let _ = note_homes(
                            &run,
                            peer.key,
                            kuvo_store::now_ms(),
                            std::iter::once(session),
                        );
                        self.note_started_on(&caller.session, &peer.key);
                        counted.went(session, !answer.refused);
                        Said {
                            text,
                            refused: answer.refused,
                            delivery: None,
                            started_session: started,
                            answered_session: None,
                            wake: Default::default(),
                            send_result: None,
                        }
                    }
                }
            }
            Went::Failed(why) => failed(format!("On {name}: {why}")),
            Went::Older => failed(older),
            Went::Offline { .. } => failed(self.offline_words(&name)),
            Went::Away {
                why, sent: false, ..
            } if why == AWAY_WORDS => failed(asleep(&name, "nothing was started")),
            Went::Away { why, .. } => {
                // It went, and no answer came: it may have started. Not tried again, so it's never
                // started twice.
                counted.unknown();
                let (why, back) = if why == AWAY_WORDS {
                    (
                        format!("it stopped answering ({AWAY_WORDS}) after the start went"),
                        format!(" once {name} is back"),
                    )
                } else {
                    ("it didn't answer in time".to_owned(), String::new())
                };
                refused(format!(
                    "Couldn't confirm the session started on {name}: {why}. It may still have started, and if it did you'll hear as a message{back}. Check with list_sessions before you start it again."
                ))
            }
        }
    }
}
