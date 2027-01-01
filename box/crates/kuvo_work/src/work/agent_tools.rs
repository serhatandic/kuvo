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
pub(super) mod start;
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
pub(super) use receipts::InHand;

use super::{Work, watch::tools::Said};
use crate::bots::here::BotHere;
use crate::group_chats::unposted;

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
    "my_asks",
    "mac_ask",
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

fn accepts_user_request(name: &str) -> bool {
    matches!(name, "move_session" | "bot_propose" | "bot_change" | "set_job"
        | "skill_propose" | "skill_change" | "service_change" | "settings_change")
}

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
    /// Who asked, when the card is shown in its parent conversation.
    pub child: Option<String>,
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
        self.register_wake_command(routes);
        let work = self.clone();
        routes.register::<route::Spec, _, _>(Access::Any, move |call| {
            let work = work.clone();
            async move {
                let given: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                let name = given["name"].as_str().unwrap_or_default();
                if name == "my_asks" {
                    let session = given["session"].as_str().unwrap_or_default();
                    let args = &given["arguments"];
                    let origin = call.extension::<kuvo_engine::QueueToolOrigin>();
                    let engine = work.list.engine();
                    let answer = match engine.queue_active_tool(session, name, args, origin, &call.cancel).await {
                        Some(active) if active.call.is_some() => engine.my_asks(&active, args).await,
                        _ => Err("Kuvo couldn't verify which agent is asking.".into()),
                    };
                    let failed = answer.is_err();
                    let text = answer.unwrap_or_else(|why| why);
                    return Ok(RouteReply::json::<200>(
                        serde_json::from_value(json!({ "text": text, "isError": failed }))
                            .map_err(|_| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't say it."))?,
                    ));
                }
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
                let rewrites_job = matches!(name, "set_job" | "bot_change")
                    && ["job", "details", "passage"].iter().any(|key| given["arguments"][*key].is_string());
                let whole = rewrites_job || matches!(name, "schedule_wake_up" | "watch_for_change" | "cancel_wake_up" | "user_at_computer")
                    || given["arguments"]["user_request"].is_string() && accepts_user_request(name)
                    || name == "start_session" && given["arguments"]["worktree"] == true;
                let bound = call.extension::<kuvo_engine::QueueToolOrigin>()
                    .is_some_and(|origin| origin.session_bound && given["session"] == origin.session);
                let internal = Access::Internal.admits(&call.request.caller);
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
                    ) || name == "user_at_computer" && given["arguments"]["wake_when_back"].as_str().is_none_or(|note| note.trim().is_empty());
                    // Group chats bind retries to the actual native step. The host
                    // commits its receipt atomically with the group chat revision.
                    let operation = if group_chat {
                        None
                    } else {
                        receipts::Operation::of(&work.messages, &headers, &given, name)?
                            .filter(|_| !reads)
                    };
                    let mut args = given["arguments"].as_object().cloned().unwrap_or_default();
                    let session = given["session"].as_str().filter(|id| session_id(id));
                    let claimed = match &operation {
                        Some(operation) => Some(operation.claim(&work.in_hand).await?),
                        None => None,
                    };
                    #[cfg(debug_assertions)]
                    if operation.is_some() { kuvo_store::test_stop::at("tool-claimed"); }
                    // (Held until its answer is kept.)
                    let _hold = match claimed {
                        Some(receipts::Claimed::Do(hold)) => Some(hold),
                        Some(receipts::Claimed::NotKnown) => {
                            return Ok(RouteReply::json::<200>(
                                serde_json::from_value(json!({ "text": own::not_known("list_wake_ups"), "isError": true })).map_err(|_| {
                                    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't say it.")
                                })?,
                            ));
                        }
                        None => None,
                        Some(receipts::Claimed::Answered(mut answer)) => {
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
                    };
                    let active = match (name, session) {
                        (_, Some(session)) if rewrites_job || args.get("user_request").is_some_and(Value::is_string) => {
                            // The tool server can get here before the agent's step is saved.
                            // A direct route call has no such step on the way. Check once.
                            let engine = work.list.engine();
                            let input = Value::Object(args.clone());
                            let active = if internal {
                                engine.active_tool_soon(session, name, &input, &cancel).await
                            } else {
                                engine.active_tool(session, name, &input).await
                            };
                            // No line to carry Undo, or the step belongs to a child.
                            if !active.as_ref().is_some_and(|step| step.call.is_some() && step.session == session && step.root == session) {
                                args.remove("user_request");
                            }
                            active
                        }
                        ("start_session" | "answer_ask" | "send_message" | "schedule_wake_up" | "cancel_wake_up" | "watch_for_change" | "user_at_computer" | "bot_change" | "bot_propose" | "set_job" | "skill_change" | "service_change" | "settings_change", Some(session)) => work.list.engine()
                            .active_tool(session, name, &Value::Object(args.clone())).await,
                        _ => None,
                    };
                    let mut answer = match work
                        .agent_tool_at(
                            name,
                            &args,
                            session,
                            operation.as_ref(),
                            given["inView"].as_bool(),
                            &cancel,
                            active.as_ref(),
                            bound.then_some(&given["arguments"]),
                        )
                        .await
                    {
                        Ok(answer) => {
                            let mut value = json!({ "text": answer.text, "isError": answer.refused });
                            if (matches!(name, "schedule_wake_up" | "cancel_wake_up") || answer.wake != Default::default())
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
                                    && let Some(operation) = &operation
                                {
                                    result = match operation.progress().await {
                                        Ok(got) => receipts::pending_send(&got, &result.target).unwrap_or(result),
                                        Err(_) => kuvo_engine::SendResult::pending(&result.target),
                                    };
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
                                && let Some(operation) = &operation
                                && let Some(result) = operation.progress().await.ok().and_then(|got| {
                                    serde_json::from_value::<kuvo_engine::SendResult>(got["sendResult"].clone()).ok()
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
                    #[cfg(debug_assertions)]
                    if operation.is_some() { kuvo_store::test_stop::at("tool-done"); }
                    work.mark_session_step(session, &answer).await;
                    if let Some(operation) = &operation {
                        operation.finish(&answer).await;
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
                // A checkout and its conversation are one operation, even if the tool caller goes
                // away while Git is making it, and so is a wake-up's command. They end with their
                // answer kept, so the same call sent again hears it.
                if whole {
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
            child: None,
            data,
            name,
            bot,
            agents,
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
        self.agent_tool_at(name, args, session, operation, in_view, cancel, None, None).await
    }

    async fn agent_tool_at(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
        operation: Option<&receipts::Operation>,
        in_view: Option<bool>,
        cancel: &CancellationToken,
        active: Option<&kuvo_engine::ActiveTool>,
        bound_input: Option<&Value>,
    ) -> Result<Said, String> {
        if kuvo_store::own_tools::GROUP_CHAT_TOOLS.contains(&name) {
            return Ok(self.group_chat_tool(name, args, session, cancel).await);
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
        let finder = self.list.engine().work_engine();
        let root = self.root_of(&finder, session).await;
        let resources = if matches!(name, "show_file" | "show_in_panel" | "mark_final" | "skill_add" | "skill_change" | "service_add" | "make_project" | "start_session") {
            let data = root.as_ref().map(|(_, data, _)| data).unwrap_or(&Value::Null);
            match kuvo_services::tool_access::ToolAccess::new(&self.home, self.list.engine(), data, session, cancel).await {
                Ok(access) => Some(access),
                Err(why) => return Ok(refused(why)),
            }
        } else { None };
        if show::is_show(name) {
            let base = root.as_ref().and_then(|(_, data, _)| data["location"]["directory"]
                .as_str().or_else(|| data["directory"].as_str()).map(std::path::PathBuf::from));
            if let Some(path) = args.get("path").and_then(Value::as_str).map(std::path::PathBuf::from)
                && path.is_absolute() && let Some(access) = &resources
                && let Err(why) = access.files("read", &[path]).await
            {
                return Ok(refused(why));
            }
            let name = name.to_owned();
            let args = args.clone();
            return tokio::task::spawn_blocking(move || {
                show::answer(&name, &args, base.as_deref(), in_view)
            })
            .await
            .map_err(|e| e.to_string());
        }
        let engine = self.list.engine().bot_engine();
        let mut caller = root.map(|(session, data, agents)| self.caller_of(session, data, agents));
        if let (Some(caller), Some(session)) = (&mut caller, session) {
            if session != caller.session {
                caller.child = Some(session.into());
            } else if let Some(input) = bound_input
                && matches!(name, "make_project" | "use_limit_reset" | "mac_ask" | "set_job"
                    | "bot_propose" | "bot_change" | "skill_propose" | "skill_add" | "skill_change"
                    | "service_add" | "service_change" | "settings_change" | "report_problem" | "move_session")
            {
                // Match the original tool arguments, before removing any
                // user_request the step couldn't substantiate.
                let author = self.list.engine().ask_author(session, name, input).await;
                if author.is_none() && name == "use_limit_reset" && input["withdraw"] == true {
                    return Ok(refused("Kuvo couldn't verify which agent is asking."));
                }
                caller.child = author.filter(|id| id != session);
            }
        }
        // A subagent's tools run on behalf of its root. It can't quote a request
        // from that other conversation as one made to it.
        let mut indirect;
        let args = if args.contains_key("user_request") && caller.as_ref().is_some_and(|c| Some(c.session.as_str()) != session) {
            indirect = args.clone();
            indirect.remove("user_request");
            &indirect
        } else {
            args
        };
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
        if name == "set_job" && !args.contains_key("user_request") && let Some(caller) = &caller
            && !self.list.engine().can_change_job(&caller.session).await {
            return Ok(refused("Only the user can change your job: ask them, and change it when they answer."));
        }
        let here = self.own_name_here();
        // No permission bit comes from tool arguments. Only the verified message
        // id reaches a reversible operation, and its quote never goes to a peer.
        let request = match (&caller, args.get("user_request").and_then(Value::as_str)) {
            // A move must respect Never Allow even when there is no quote.
            (Some(caller), quote) if accepts_user_request(name) && (quote.is_some() || name == "move_session") => {
                match kuvo_services::direct::request(self.list.engine(), &self.home, self.settings.is_mac(),
                    &caller.session, &caller.data, name, quote, args.get("page").and_then(Value::as_str)).await {
                    Ok(id) => id,
                    Err(why) => return Ok(refused(why)),
                }
            }
            _ => None,
        };
        let requested = request.is_some();
        // No automatic replacement without the bot's own step to carry Undo.
        let own_step = active.is_some_and(|step| step.call.is_some()
            && Some(step.session.as_str()) == session && step.root == step.session)
            && caller.as_ref().is_some_and(|c| Some(c.session.as_str()) == session);
        Ok(match name {
            "settings_read" => self.settings_read_tool(caller.as_ref(), args).await,
            "settings_change" => self.settings_change_tool(caller.as_ref(), args, requested).await,
            "plan_limits" => self.usage_tool(engine.as_ref(), caller.as_ref(), args).await,
            "report_problem" => self.report_problem_tool(caller.as_ref(), args).await,
            "computers_read" => self.computers_read_tool(caller.as_ref(), args).await,
            "move_session" => self.move_session_tool(caller.as_ref(), args, request.as_deref()).await,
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
                        let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim);
                        let folder = match (text("folder"), text("project")) {
                            (Some(folder), _) => Some(folder.to_owned()),
                            (_, Some(wanted)) => match kuvo_engine::project_named(&self.home, wanted) {
                                Ok(found) => found.map(|(folder, _)| folder),
                                Err(why) => return Ok(refused(why)),
                            },
                            _ => None,
                        };
                        if let Some(folder) = folder
                            && let Some(access) = &resources
                            && let Err(why) = access.folder(std::path::Path::new(&folder)).await
                        {
                            return Ok(refused(why));
                        }
                        self.start_here(caller.as_ref(), args, item, operation)
                            .await?
                    }
                }
            }
            "schedule_wake_up" | "watch_for_change" | "list_wake_ups" | "cancel_wake_up" | "user_at_computer" => {
                self.wake_tool(name, args, session, cancel, caller.as_ref()).await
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
            "set_job" => self.set_job_tool(args, session, caller.as_ref(), request.as_deref(), own_step).await,
            "skill_read" => self.skill_read_tool(args).await,
            "skill_propose" => self.skill_propose_tool(caller.as_ref(), args, requested).await,
            "skill_add" | "skill_change" | "service_add" | "service_change" => self.marketplace_tool(name, caller.as_ref(), args, resources, requested).await,
            "mac_ask" => match (&self.mac_asks, &caller) {
                (Some(asks), Some(caller)) => tokio::select! {
                    biased;
                    // A stop can arrive while the Helper checks the permission.
                    _ = cancel.cancelled() => refused("The conversation stopped before Kuvo could ask."),
                    result = asks.request_for(&caller.session, caller.child.as_deref(), args) => match result {
                        Ok(words) => said(words),
                        Err(why) => refused(why),
                    },
                },
                (None, _) => said("This computer doesn’t offer macOS permission requests."),
                (_, None) => refused("Only a conversation on this computer can ask for a macOS permission."),
            },
            "service_read" => self.service_read_tool().await,
            "bot_read" => self.bot_read_tool(caller.as_ref(), args).await,
            "bot_propose" => self.bot_propose_tool(caller.as_ref(), args, request.as_deref()).await,
            "bot_change" => self.bot_change_tool(caller.as_ref(), args, request.as_deref(), own_step.then_some(name)).await,
            "bot_delete" => self.bot_delete_tool(caller.as_ref(), args).await,
            "list_agents" => self.list_agents_tool(&finder, caller.as_ref(), args).await,
            "send_message" => {
                self.send_message_tool(Some(&finder), caller.as_ref(), args, operation)
                    .await?
            }
            "read_conversation" => {
                self.read_conversation_tool(Some(&finder), caller.as_ref(), args)
                    .await
            }
            "make_project" => match &caller {
                None => refused("Only a conversation on this computer makes projects here."),
                Some(caller) => self.make_project_tool(caller, args, resources.as_ref().expect("project resources")).await,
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
        let mut resolved = args.clone();
        match self.admit_answer(engine, &caller.session, args, &caller.lead(self)).await {
            Admission::Refused(answer) => return refused(answer.text),
            Admission::Ask { id, .. } => {
                resolved.insert("ask".into(), Value::String(id));
            }
            _ => return refused("Couldn't check the ask."),
        }
        let by = match caller.works_for() {
            Some(bot) => json!(bot),
            None => json!({ "name": caller.name }),
        };
        self.answer_ask_tool(engine, &caller.session, by, &resolved)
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
                Ok(kuvo_engine::ToolApproved::NotRunning) if matches!(name, "my_asks" | "vault_withdraw") =>
                    Err("Kuvo couldn't verify which agent is asking.".into()),
                Ok(kuvo_engine::ToolApproved::NotRunning) => {
                    let why = format!("Only a conversation's own tool call can run {name}, and this one isn't running in it.");
                    Err(unposted::not_taken(name, unposted::WHOSE, &why))
                }
                Ok(_) => Err(format!("The conversation's permissions don't allow {name}.")),
                Err(error) => Err(unposted::not_taken(name, unposted::AWAY, &format!("Kuvo couldn't ask about {name}: {error}"))),
            }
        })
    }
}

impl kuvo_services::browser::tools::BotSessions for Work {
    fn is_bot<'a>(&'a self, session: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(self.is_bot_session(session))
    }

    fn is_root_bot<'a>(&'a self, root: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(async move { self.bot_of_conversation(root).is_some() })
    }
}
