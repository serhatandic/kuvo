//! The agents' tools (PROTOCOL.md, "Agents' tools"): `POST kuvo/agent-tools`, which the tool
//! servers on every box pass an agent's call to (`{name, arguments, session}`), and what each
//! says back (`{text, isError}`). A conversation runs the sessions it started with them, here and
//! on your other computers (PROTOCOL.md, "Work"), as a subagent does as its conversation.

mod bots;
mod calls;
mod computers;
mod letters;
mod limits;
mod listing;
mod own;
mod receipts;
mod reports;
mod group_chats;
mod sessions;
mod settings;
mod show;
mod skills;
mod start;
mod usage;

use http::StatusCode;
use kuvo_engine::BotEngine;
use kuvo_peers::calls::{Bot, Lead, Rule};
use kuvo_protocol::routes::post_kuvo_agent_tools as route;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

pub(super) use computers::words_of;
pub(super) use settings::own_app;
pub(crate) use listing::{PAGE_CHARS, page_of, search_finds};
pub use reports::ReportPort;

use super::{Work, watch::tools::Said};
use crate::bots::here::BotHere;

/// The tools, by name.
pub const AGENT_TOOLS: &[&str] = &[
    "list_agents",
    "send_message",
    "read_conversation",
    "start_session",
    "list_sessions",
    "stop_session",
    "stop_command",
    "compact_session",
    "switch_model",
    "resume_session",
    "answer_ask",
    "group_pass",
    "group_hand_out",
    "settings_read",
    "settings_change",
    "computers_read",
    "move_session",
    "list_models",
    "make_project",
    "list_projects",
    "plan_limits",
    "report_problem",
    "use_limit_reset",
    "run_in_background",
    "schedule_wake_up",
    "watch_for_change",
    "list_wake_ups",
    "cancel_wake_up",
    "user_at_computer",
    "set_job",
    "show_in_panel",
    "show_file",
    "mark_final",
    "show_widget",
    "skill_read",
    "skill_propose",
    "skill_add",
    "skill_change",
    "service_read",
    "service_add",
    "service_change",
    "bot_read",
    "bot_propose",
    "bot_change",
    "bot_delete",
];

pub(super) fn said(text: impl Into<String>) -> Said {
    Said {
        text: text.into(),
        refused: false,
        delivery: None,
        started_session: None,
        answered_session: None,
        wake: Default::default(),
        send_result: None,
    }
}

pub(super) fn refused(text: impl Into<String>) -> Said {
    Said {
        text: text.into(),
        refused: true,
        delivery: None,
        started_session: None,
        answered_session: None,
        wake: Default::default(),
        send_result: None,
    }
}

pub(super) fn session_id(given: &str) -> bool {
    given.strip_prefix("ses_").is_some_and(|rest| {
        (1..=60).contains(&rest.len()) && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

/// The conversation a call works for: its root here (a subagent's, the one that started it; a
/// coding agent's engine run, the one it runs for), its name as the others know it, and the bot it
/// is, and whether the coding agents run it (else the engine).
pub struct Caller {
    pub session: String,
    pub data: Value,
    pub name: String,
    pub bot: Option<BotHere>,
    pub agents: bool,
}

impl Caller {
    /// Who runs its sessions with these tools, as a call carries it to a computer they're on:
    /// its name, its bot, the rules it goes by here (Settings › Permissions, then its own
    /// conversation's), and whether its commands run free of the sandbox (no sandbox here yet:
    /// 6.1).
    pub fn lead(&self, work: &Work) -> Lead {
        let approvals = crate::approval::Approvals::new(&work.home, work.settings.is_mac());
        let here = approvals.permissions_here().unwrap_or_default();
        let here = here.into_iter().map(|rule| Rule {
            action: rule.action,
            resource: rule.resource,
            effect: rule.effect,
        });
        let own = self.data["permissions"].as_array().into_iter().flatten();
        let own = own.filter_map(|rule| {
            let text = |field: &str| rule[field].as_str().map(str::to_owned);
            Some(Rule {
                action: text("permission").or_else(|| text("action"))?,
                resource: text("pattern").or_else(|| text("resource"))?,
                effect: text("action")
                    .filter(|_| rule["permission"].is_string())
                    .or_else(|| text("effect"))?,
            })
        });
        Lead {
            name: self.name.clone(),
            free: true,
            rules: here.chain(own).collect(),
            bot: self.works_for(),
            start: None,
        }
    }

    /// The bot whose work it is: its own, or the one the session works for.
    pub fn works_for(&self) -> Option<Bot> {
        if let Some(bot) = &self.bot {
            let name = bot.described.get("name").and_then(Value::as_str);
            return Some(Bot {
                bot: bot.id.clone(),
                name: name.unwrap_or_default().to_owned(),
            });
        }
        super::watch::works_for(&self.data)?;
        serde_json::from_value(self.data["metadata"]["kuvo"]["by"].clone()).ok()
    }
}

impl Work {
    async fn mark_session_step(&self, session: Option<&str>, answer: &Value) {
        for (identity, call_key, marks) in [
            ("startedSession", "startedCall", "startedSessions"),
            ("answeredSession", "answeredCall", "answeredSessions"),
            ("sendResult", "sendCall", "sendResults"),
            ("wakeResult", "wakeCall", "toolResults"),
        ] {
            if let (Some(session), Some(row), Some(call), Some(target), Some(source)) = (
                session, answer[call_key]["row"].as_str(), answer[call_key]["step"].as_str(),
                answer.get(identity), self.list.engine().agent_source(),
            ) {
                let mut mark = Map::new();
                mark.insert(call.to_owned(), target.clone());
                if let Err(error) = source.mark_row(session, row, marks, Value::Object(mark)).await {
                    eprintln!("Kuvo could not mark a session tool step: {error}");
                }
            }
        }
    }

    async fn name_send_result(
        &self,
        session: Option<&str>,
        active: Option<&kuvo_engine::ActiveTool>,
        input: &Value,
        reply: &str,
        result: &kuvo_engine::SendResult,
        value: &mut Value,
    ) {
        value["sendResult"] = json!(result);
        if let Some((row, step)) = active.and_then(|tool| tool.call.as_ref()) {
            value["sendCall"] = json!({ "row": row, "step": step });
        } else if let Some(session) = session {
            if let Err(error) = self.list.engine().remember_late_send(session, input, reply, result).await {
                eprintln!("Kuvo could not remember a late send: {}", error.status());
            }
        }
    }

    pub(super) fn register_tools(&self, routes: &mut Registry) {
        let work = self.clone();
        routes.register::<route::Spec, _, _>(Access::Any, move |call| {
            let work = work.clone();
            async move {
                let given: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                let name = given["name"].as_str().unwrap_or_default();
                if let Some(instead) = kuvo_store::own_tools::gone(name) {
                    return Ok(RouteReply::json::<200>(
                        serde_json::from_value(json!({ "text": instead, "isError": true })).map_err(|_| {
                            Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't say it.")
                        })?,
                    ));
                }
                let group_chat = kuvo_store::own_tools::GROUP_CHAT_TOOLS.contains(&name);
                if !AGENT_TOOLS.contains(&name) && !(group_chat && work.group_chats.get().is_some()) {
                    let message = format!(
                        "Send {{name, arguments, session}}: name one of {}.",
                        // Keep the hidden tool callable by agents with older tool lists,
                        // but don't offer it until the app can draw widgets.
                        AGENT_TOOLS.iter().copied().filter(|tool| *tool != "show_widget")
                            .collect::<Vec<_>>().join(", ")
                    );
                    return Err(Refusal::json(
                        StatusCode::BAD_REQUEST,
                        json!({ "message": message }),
                    ));
                }
                let checkout_start = name == "start_session" && given["arguments"]["worktree"] == true;
                let headers = call.request.headers;
                let cancel = call.cancel;
                let execute = async move {
                    let name = given["name"].as_str().unwrap_or_default();
                    // (One that only reads is done again as it's asked.)
                    let reads = matches!(
                        name,
                        "list_agents"
                            | "read_conversation"
                            | "list_sessions"
                            | "settings_read"
                            | "computers_read"
                            | "list_models"
                            | "list_projects"
                            | "plan_limits"
                            | "list_wake_ups"
                            | "show_in_panel"
                            | "show_file"
                            | "show_widget"
                            | "mark_final"
                            | "skill_read"
                            | "service_read"
                            | "bot_read"
                    );
                    // Group chats bind retries to the actual native step. The host
                    // commits its receipt atomically with the group chat revision.
                    let operation = if group_chat {
                        None
                    } else {
                        receipts::Operation::of(&work.home.join("run"), &headers, &given, name)?
                            .filter(|_| !reads)
                    };
                    let _turn = if checkout_start {
                        match &operation {
                            Some(operation) => Some(operation.hold_checkout().await.map_err(|error| {
                                Refusal::json(StatusCode::SERVICE_UNAVAILABLE,
                                    json!({ "retryToolCall": true, "message": error.to_string() }))
                            })?),
                            None => None,
                        }
                    } else {
                        None
                    };
                    let args = given["arguments"].as_object().cloned().unwrap_or_default();
                    let session = given["session"].as_str().filter(|id| session_id(id));
                    if let Some(mut answer) = operation
                        .as_ref()
                        .map(receipts::Operation::claim)
                        .transpose()?
                        .flatten()
                    {
                        // A replay belongs to the original step, not a later tool of the same arguments.
                        work.mark_session_step(session, &answer).await;
                        answer.as_object_mut().map(|fields| {
                            fields.remove("workSource");
                            fields.remove("wakeResult");
                            fields.remove("wakeCall");
                            fields.remove("startedSession");
                            fields.remove("startedCall");
                            fields.remove("answeredSession");
                            fields.remove("answeredCall");
                            fields.remove("sendCall");
                        });
                        return Ok(RouteReply::json::<200>(
                            serde_json::from_value(answer).map_err(|_| {
                                Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't say it.")
                            })?,
                        ));
                    }
                    let active = match (name, session) {
                        ("start_session" | "answer_ask" | "send_message" | "schedule_wake_up" | "cancel_wake_up" | "user_at_computer" | "bot_change" | "bot_propose" | "set_job" | "skill_change" | "service_change" | "settings_change", Some(session)) => work.list.engine()
                            .active_tool(session, name, &Value::Object(args.clone())).await,
                        _ => None,
                    };
                    let mut source = None;
                    let mut answer = match work
                        .tool_with_source(
                            &mut source,
                            name,
                            &args,
                            session,
                            operation.as_ref(),
                            given["inView"].as_bool(),
                            &cancel,
                        )
                        .await
                    {
                        Ok(answer) => {
                            let mut value = json!({ "text": answer.text, "isError": answer.refused });
                            if let Some(source) = source { value["workSource"] = json!(source); }
                            if (matches!(name, "schedule_wake_up" | "cancel_wake_up") || answer.wake.changed.is_some())
                                && let Some((row, step)) = active.as_ref().and_then(|tool| tool.call.as_ref())
                            {
                                value["wakeResult"] = json!(answer.wake);
                                value["wakeCall"] = json!({ "row": row, "step": step });
                            }
                            if let Some(delivery) = answer.delivery {
                                value["delivery"] = json!(delivery);
                            }
                            if name == "send_message" {
                                let input = Value::Object(args.clone());
                                let mut result = answer.send_result.unwrap_or_else(|| {
                                    kuvo_engine::SendResult::refused(&input)
                                });
                                // A prior same-ID attempt may have written a letter even if
                                // a later lookup is refused. Don't claim that it never went.
                                if result.outcome == kuvo_engine::SendOutcome::Refused
                                    && let Some(prior) = operation.as_ref().and_then(|operation| {
                                        receipts::pending_send(&operation.progress(), &result.target)
                                    })
                                {
                                    result = prior;
                                }
                                work.name_send_result(session, active.as_ref(), &input, &answer.text,
                                    &result, &mut value).await;
                            }
                            if let Some(started) = answer.started_session {
                                value["startedSession"] = json!(started);
                                if let Some((row, step)) = active.as_ref().and_then(|tool| tool.call.as_ref()) {
                                    value["startedCall"] = json!({ "row": row, "step": step });
                                }
                            }
                            if let Some(answered) = answer.answered_session {
                                value["answeredSession"] = json!(answered);
                                if let Some((row, step)) = active.as_ref().and_then(|tool| tool.call.as_ref()) {
                                    value["answeredCall"] = json!({ "row": row, "step": step });
                                } else if let Some(session) = session {
                                    if let Err(error) = work.list.engine().remember_late_answer(
                                        session, &Value::Object(args.clone()),
                                        value["text"].as_str().unwrap_or_default(), &value["answeredSession"],
                                    ).await {
                                        eprintln!("Kuvo could not remember a late answer: {}", error.status());
                                    }
                                }
                            }
                            value
                        }
                        Err(message) => {
                            let mut again = json!({ "retryToolCall": true, "message": message });
                            if name == "send_message"
                                && let Some(result) = operation.as_ref().and_then(|operation| {
                                    serde_json::from_value::<kuvo_engine::SendResult>(
                                        operation.progress()["sendResult"].clone()
                                    ).ok()
                                })
                            {
                                // A native harness may finish the tool with this retry reply.
                                // Keep that attempt's acceptance facts on the same step; a
                                // successful same-ID retry can replace them later.
                                work.name_send_result(session, active.as_ref(), &Value::Object(args.clone()),
                                    &message, &result, &mut again).await;
                                work.mark_session_step(session, &again).await;
                                again.as_object_mut().map(|fields| fields.remove("sendCall"));
                            }
                            return Err(Refusal::json(StatusCode::SERVICE_UNAVAILABLE, again));
                        }
                    };
                    work.mark_session_step(session, &answer).await;
                    if let Some(operation) = &operation {
                        operation.finish(&answer);
                    }
                    answer.as_object_mut().map(|fields| {
                        fields.remove("workSource");
                        fields.remove("wakeResult");
                        fields.remove("wakeCall");
                        fields.remove("startedSession");
                        fields.remove("startedCall");
                        fields.remove("answeredSession");
                        fields.remove("answeredCall");
                        fields.remove("sendCall");
                    });
                    Ok(RouteReply::json::<200>(
                        serde_json::from_value(answer).map_err(|_| {
                            Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't say it.")
                        })?,
                    ))
                };
                // The checkout and its conversation are one operation, even if the tool caller
                // goes away while Git is making it. Keep its receipt in the same task, so a
                // repeated call cannot take a second checkout before the first finishes.
                if checkout_start {
                    tokio::spawn(execute).await.map_err(|error| {
                        Refusal::json(StatusCode::SERVICE_UNAVAILABLE,
                            json!({ "retryToolCall": true, "message": error.to_string() }))
                    })?
                } else {
                    execute.await
                }
            }
        });
    }

    /// The conversation `session` works for, here: itself, or up its starters' (a subagent's) and
    /// the conversations coding agents' engine runs are for, six steps at most; the coding agents'
    /// own conversations too (`true`), found without the engine.
    async fn root_of(
        &self,
        engine: &BotEngine,
        session: Option<&str>,
    ) -> Option<(String, Value, bool)> {
        let mut id = session?.to_owned();
        let mut found = None;
        for _ in 0..6 {
            let Some((data, agents)) = engine
                .session_data(&id)
                .await
                .ok()
                .map(|data| (data, true))
                .filter(|(data, _)| data["id"] == id.as_str())
            else {
                break;
            };
            let above = data["parentID"]
                .as_str()
                .or_else(|| data["metadata"]["kuvo"]["engineFor"].as_str())
                .map(str::to_owned);
            found = Some((id, data, agents));
            match above {
                Some(above) => id = above,
                None => break,
            }
        }
        found
    }

    /// Whether `session` is a bot's conversation, or works for one (its subagent's, its coding
    /// agent's engine run): what decides the tools it's offered.
    pub async fn is_bot_session(&self, session: &str) -> bool {
        let finder = self.list.engine().work_engine();
        let root = self.root_of(&finder, Some(session)).await;
        let root = root.map_or_else(|| session.to_owned(), |(root, _, _)| root);
        self.bot_of_conversation(&root).is_some()
    }

    /// A conversation here, as the tools name it: its bot's name, else its title.
    fn caller_of(&self, session: String, data: Value, agents: bool) -> Caller {
        let bot = self.bot_of_conversation(&session);
        let title = data["title"].as_str().filter(|title| !title.is_empty());
        let name = match &bot {
            Some(bot) => bot.described.get("name").and_then(Value::as_str),
            None => title,
        };
        let name = name.unwrap_or("New session").to_owned();
        Caller {
            session,
            data,
            name,
            bot,
            agents,
        }
    }

    /// A group tool marks the exact prompt that owns the call. Following this answer reads
    /// the mark even on another computer or after its agent's computer restarts.
    async fn group_tool(&self, name: &str, args: &Map<String, Value>, session: Option<&str>) -> Said {
        let Some(session) = session else {
            return refused("Only a bot in its group turn can use this tool.");
        };
        let engine = self.list.engine();
        let session = if self.bot_of_conversation(session).is_some() {
            session.to_owned()
        } else {
            // A coding agent's own engine run may name the conversation it runs for. A
            // subagent, in contrast, must not make a decision for the bot's group turn.
            let Ok(data) = engine.work_engine().session_data(session).await else {
                return refused("Only a bot in its group turn can use this tool.");
            };
            let Some(root) = data["metadata"]["kuvo"]["engineFor"].as_str()
                .filter(|root| !data["parentID"].is_string() && self.bot_of_conversation(root).is_some())
            else {
                return refused("Only a bot in its group turn can use this tool.");
            };
            root.to_owned()
        };
        let Some(source) = engine.agent_source() else {
            return refused("The bot's conversation is unavailable.");
        };
        let Some(prompt) = engine.group_turn_prompt(&session).await else {
            return refused("This is not a group turn.");
        };
        let Some(id) = prompt["id"].as_str() else {
            return refused("The group turn couldn't be found.");
        };
        let (key, value) = if name == "group_pass" {
            if !args.is_empty() {
                return refused("group_pass takes no arguments.");
            }
            ("groupPass", json!(true))
        } else {
            let Ok(members) = serde_json::from_value::<Vec<String>>(prompt["metadata"]["kuvo"]["groupHandoutMembers"].clone()) else {
                return refused("Only the lead in its group discussion can hand out work.");
            };
            let value = Value::Object(args.clone());
            let Ok(handout) = serde_json::from_value::<crate::groups::rules::Handout>(value.clone()) else {
                return refused("Give parts (a list of name, task, and optional after names) and go (true or false).");
            };
            if value.to_string().len() > 64_000 || !handout.validate(&members) {
                return refused("Give one nonempty part per member of this group, with after names only from other parts.");
            }
            ("groupHandout", value)
        };
        match source.mark_row(&session, id, key, value).await {
            Ok(true) => said("Recorded for this group turn."),
            _ => refused("The group turn couldn't be kept. Try again."),
        }
    }

    /// A tool's call (`name`, its `args`), from the conversation `session` (none from outside
    /// one): what it says back, or, for one cut short (`operation`), why it's to be sent again.
    pub async fn agent_tool(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
        operation: Option<&receipts::Operation>,
        in_view: Option<bool>,
        cancel: &CancellationToken,
    ) -> Result<Said, String> {
        self.tool_with_source(&mut None, name, args, session, operation, in_view, cancel).await
    }

    async fn tool_with_source(
        &self,
        source: &mut Option<crate::group_chats::WorkSource>,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
        operation: Option<&receipts::Operation>,
        in_view: Option<bool>,
        cancel: &CancellationToken,
    ) -> Result<Said, String> {
        if kuvo_store::own_tools::GROUP_CHAT_TOOLS.contains(&name) {
            return Ok(self.group_chat_tool(name, args, session).await);
        }
        if matches!(name, "group_pass" | "group_hand_out") {
            return Ok(self.group_tool(name, args, session).await);
        }
        if name == "plan_limits" && !usage::asked(args) {
            let Some(limits) = self.limits.clone() else {
                return Ok(refused("Plan limits aren't read on this computer."));
            };
            let zone = self.setup.time_zone().map(|(zone, _)| zone);
            return tokio::task::spawn_blocking(move || said(limits.describe(zone.as_deref())))
                .await
                .map_err(|e| e.to_string());
        }
        if show::is_show(name) {
            let base = if name == "show_in_panel" {
                let finder = self.list.engine().work_engine();
                let own = match session {
                    Some(id) => finder.session_data(id).await.ok(),
                    None => None,
                };
                let data = match own {
                    Some(data) => Some(data),
                    None => self
                        .root_of(&finder, session)
                        .await
                        .map(|(_, data, _)| data),
                };
                data.and_then(|data| {
                    data["location"]["directory"]
                        .as_str()
                        .or_else(|| data["directory"].as_str())
                        .map(std::path::PathBuf::from)
                })
            } else {
                None
            };
            let name = name.to_owned();
            let args = args.clone();
            return tokio::task::spawn_blocking(move || {
                show::answer(&name, &args, base.as_deref(), in_view)
            })
            .await
            .map_err(|e| e.to_string());
        }
        let engine = self.list.engine().bot_engine();
        // (The coding agents' conversations are found while the engine isn't running.)
        let finder = self.list.engine().work_engine();
        let root = self.root_of(&finder, session).await;
        let caller = root.map(|(session, data, agents)| self.caller_of(session, data, agents));
        // A group chat's seat (from an earlier release) is refused here, once, for every tool
        // it may not use.
        if let Some(why) = caller
            .as_ref()
            .filter(|caller| kuvo_engine::old_seat::is(&caller.data))
            .and_then(|_| kuvo_engine::old_seat::refusal(name))
        {
            return Ok(refused(why));
        }
        // Never let a known subagent stand in for a root we couldn't reach.
        // With no caller, each tool still applies its own identity requirements.
        if matches!(name, "start_session" | "send_message" | "set_job")
            && caller.as_ref().is_some_and(|c| c.data["parentID"].is_string()
                || c.data["metadata"]["kuvo"]["engineFor"].is_string())
        {
            return Ok(refused("Couldn't verify which conversation is doing this work."));
        }
        if name == "start_session" && let Some(caller) = &caller {
            let words = args.get("task").and_then(Value::as_str).unwrap_or_default();
            match self.action_source(caller, words, None, args.get("item"), false).await {
                Ok(verified) => *source = verified,
                Err(reason) => return Ok(refused(reason.to_string())),
            }
        }
        if name == "set_job" && let Some(caller) = &caller
            && !self.list.engine().can_change_job(&caller.session).await {
            return Ok(refused("Only the user can change your job: ask them, and change it when they answer."));
        }
        let here = self.own_name_here();
        Ok(match name {
            "settings_read" => self.settings_read_tool(caller.as_ref(), args).await,
            "settings_change" => self.settings_change_tool(caller.as_ref(), args).await,
            "plan_limits" => self.usage_tool(engine.as_ref(), caller.as_ref(), args).await,
            "report_problem" => self.report_problem_tool(caller.as_ref(), args).await,
            "computers_read" => self.computers_read_tool(args).await,
            "move_session" => self.move_session_tool(caller.as_ref(), args).await,
            "use_limit_reset" => self.use_reset(caller.as_ref(), args).await,
            "list_models" | "list_projects" => match self.computer_of(args.get("computer")) {
                Err(why) => refused(why),
                Ok(Some(peer)) => match &caller {
                    None => refused("Only a conversation on this computer can look at another."),
                    Some(caller) => self.read_elsewhere(name, peer, caller).await,
                },
                Ok(None) if name == "list_projects" => self.list_projects_tool(&here).await,
                Ok(None) => self.list_models_tool(&here).await,
            },
            "start_session" => {
                // Only a real call of its agent's may link the Work Queue item it names.
                let verified = match session {
                    Some(session) => self
                        .list
                        .engine()
                        .active_tool(session, name, &Value::Object(args.clone()))
                        .await
                        .is_some(),
                    None => false,
                };
                let item = verified.then(|| args.get("item").cloned().unwrap_or(Value::Null));
                match self.computer_of(args.get("computer")) {
                    Err(why) => refused(why),
                    Ok(Some(peer)) => match &caller {
                        None => refused(
                            "Only a conversation on this computer can start work on another.",
                        ),
                        Some(caller) => self.start_elsewhere(peer, caller, args, item).await,
                    },
                    Ok(None) => {
                        self.start_here(caller.as_ref(), args, item, operation)
                            .await?
                    }
                }
            }
            "schedule_wake_up" | "watch_for_change" | "list_wake_ups" | "cancel_wake_up" | "user_at_computer" => {
                // (The caller's own conversation: a subagent's, where it isn't its root's.)
                let own = match (&caller, session) {
                    (Some(caller), Some(session)) if caller.session == session => {
                        Some((caller.data.clone(), caller.agents))
                    }
                    (_, Some(session)) => finder
                        .session_data(session)
                        .await
                        .ok()
                        .map(|data| (data, true))
                        .filter(|(data, _)| data["id"] == session),
                    _ => None,
                };
                self.wake_tool(
                    name,
                    args,
                    session,
                    own.as_ref().map(|(data, agents)| (data, *agents)),
                    caller.as_ref(),
                    operation,
                )
                .await
            }
            "run_in_background" => match &caller {
                None => refused("Only a conversation on this computer can run a background command."),
                Some(caller) => {
                    let actual = session.unwrap_or(&caller.session);
                    let engine = self.list.engine().clone();
                    match self
                        .background_commands
                        .run_tool(
                            &engine,
                            args,
                            &caller.session,
                            actual,
                            &caller.data,
                            self.settings.is_mac(),
                            cancel,
                        )
                        .await
                    {
                        Ok(started) => said(format!(
                            "Started background command {} (log: {}). Kuvo will wake this conversation when it ends.",
                            started.id,
                            started.log.display()
                        )),
                        Err(why) => refused(why),
                    }
                }
            },
            "set_job" => self.set_job_tool(args, session, caller.as_ref()).await,
            "skill_read" => self.skill_read_tool(args).await,
            "skill_propose" => self.skill_propose_tool(caller.as_ref(), args).await,
            "skill_add" | "skill_change" | "service_add" | "service_change" => self.marketplace_tool(name, caller.as_ref(), args).await,
            "service_read" => self.service_read_tool().await,
            "bot_read" => self.bot_read_tool(caller.as_ref(), args).await,
            "bot_propose" => self.bot_propose_tool(caller.as_ref(), args).await,
            "bot_change" => self.bot_change_tool(caller.as_ref(), args).await,
            "bot_delete" => self.bot_delete_tool(caller.as_ref(), args).await,
            "list_agents" => self.list_agents_tool(&finder, caller.as_ref(), args).await,
            "send_message" => {
                self.send_message_tool(Some(&finder), caller.as_ref(), args, operation, source)
                    .await?
            }
            "read_conversation" => {
                self.read_conversation_tool(Some(&finder), caller.as_ref(), args)
                    .await
            }
            "make_project" => match &caller {
                None => refused("Only a conversation on this computer makes projects here."),
                Some(caller) => self.make_project_tool(caller, args).await,
            },
            "list_sessions" | "stop_session" | "stop_command" | "compact_session" | "switch_model" | "resume_session" | "answer_ask" => {
                let (Some(caller), Some(engine)) = (&caller, &engine) else {
                    return Ok(refused(
                        "Only a conversation on this computer has sessions of its own.",
                    ));
                };
                if name == "list_sessions" {
                    return Ok(self.list_sessions_tool(engine, caller, args).await);
                }
                let session = args
                    .get("session")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                // Names are resolved only among the lead's own sessions, here
                // and as its other computers list them. The owner still checks
                // the exact ask and authority before answering.
                let named = if name == "answer_ask" && !session.is_empty() && !session_id(session) {
                    let wanted = session.to_lowercase();
                    let all = super::watch::tools::all_work(engine).await.unwrap_or_default();
                    let mut matches = super::watch::tools::under(&caller.session, &all)
                        .into_iter()
                        .filter(|row| row["title"].as_str().is_some_and(|title| title.to_lowercase() == wanted))
                        .filter_map(|row| row["id"].as_str().map(str::to_owned))
                        .collect::<std::collections::BTreeSet<_>>();
                    for there in self.rows_everywhere(caller, session).await {
                        matches.extend(there.rows.iter()
                            .filter(|row| row["title"].as_str().is_some_and(|title| title.to_lowercase() == wanted))
                            .filter_map(|row| row["session"].as_str().map(str::to_owned)));
                    }
                    if matches.len() > 1 {
                        return Ok(refused(format!("More than one of your sessions is called {session}. Use its address from list_sessions.")));
                    }
                    matches.into_iter().next()
                } else { None };
                let session = named.as_deref().unwrap_or(session);
                if name == "stop_command" {
                    if !session_id(session) || !self.has_session_here(engine, session).await {
                        return Ok(refused(format!("There’s no session {session} here.")));
                    }
                    return Ok(self.stop_command_tool(&caller.session, args).await);
                }
                if session_id(session) && !self.has_session_here(engine, session).await {
                    return Ok(self.elsewhere_tool(name, caller, args, session).await);
                }
                match name {
                    "stop_session" => self.stop_session_tool(engine, &caller.session, args).await,
                    "compact_session" => {
                        self.compact_session_tool(engine, &caller.session, args)
                            .await
                    }
                    "switch_model" => self.switch_model_tool(engine, &caller.session, &caller.name, &here, args).await,
                    "resume_session" => self.resume_session_tool(engine, &caller.session, args).await,
                    _ => {
                        let mut resolved = args.clone();
                        resolved.insert("session".into(), json!(session));
                        self.answer_here(engine, caller, &resolved).await
                    },
                }
            }
            _ => refused(format!("There's no tool {name}.")),
        })
    }

    /// answer_ask for one of the caller's sessions here: an allow judged as one from another
    /// computer is, by the rules the caller goes by.
    async fn answer_here(
        &self,
        engine: &BotEngine,
        caller: &Caller,
        args: &Map<String, Value>,
    ) -> Said {
        use kuvo_peers::calls::Admission;
        let allows = args.get("decision").and_then(Value::as_str) == Some("allow");
        match self.admit_answer(engine, &caller.session, args).await {
            Admission::Refused(answer) => return refused(answer.text),
            Admission::Permission(check) if allows => {
                let now = kuvo_store::now_ms();
                if let Some(answer) = check.refusal(&caller.lead(self), now, now) {
                    if let Ok((data, super::watch::tools::Ask::Permission(asked))) = self.ask_to_answer(engine, &caller.session, args).await {
                        self.hand_on_asked(engine, &data, &asked).await;
                    }
                    return refused(answer.text);
                }
            }
            _ => {}
        }
        let by = match caller.works_for() {
            Some(bot) => json!(bot),
            None => json!({ "name": caller.name }),
        };
        self.answer_ask_tool(engine, &caller.session, by, args)
            .await
    }

    /// This computer, as its tools' words name it ("this Mac", "this machine").
    fn own_name_here(&self) -> String {
        self.settings.here().to_owned()
    }
}

/// A tool of Kuvo's run through call_tool is the conversation's own running call (its step is
/// saved as that tool, with its arguments), and is weighed by that conversation's permissions as
/// a direct call to it is: its Blocks, rules, mode and remembered answers, asking there if needed.
impl kuvo_services::browser::tools::ToolApproval for Work {
    fn approve<'a>(
        &'a self,
        session: &'a str,
        session_bound: bool,
        name: &'a str,
        arguments: &'a Value,
        operation: Option<&'a str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let engine = self.list.engine();
            let origin = kuvo_engine::QueueToolOrigin { session: session.to_owned(), session_bound };
            let empty = serde_json::json!({});
            let arguments = if arguments.is_object() { arguments } else { &empty };
            let approved = engine
                .approved_tool(session, name, arguments, Some(&origin), kuvo_engine::ToolApproval::Own, operation, &cancel)
                .await;
            match approved {
                Ok(kuvo_engine::ToolApproved::Yes(_)) if !cancel.is_cancelled() => Ok(()),
                Ok(kuvo_engine::ToolApproved::NotRunning) =>
                    Err(format!("Only a conversation's own tool call can run {name}, and this one isn't running in it.")),
                Ok(_) => Err(format!("The conversation's permissions don't allow {name}.")),
                Err(error) => Err(format!("Kuvo couldn't ask about {name}: {error}")),
            }
        })
    }
}

impl kuvo_services::browser::tools::BotSessions for Work {
    fn is_bot<'a>(&'a self, session: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(self.is_bot_session(session))
    }
}
