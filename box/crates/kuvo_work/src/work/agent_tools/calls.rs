//! The caller's side of work on your other computers (PROTOCOL.md, "Peers", `call`): which
//! computer a tool names, and the call made there for the conversation calling, as this computer
//! knows it. The calls themselves (kept for a computer that's away, answered once) are the peers'.

use std::collections::{BTreeMap, HashSet};

use kuvo_peers::{
    calls::{Request, Tool, known_home, plain},
    directory::{ComputerKey, Member, RecordScope},
    remote_work::Outcome,
    work_rows::{RemoteRows, Row, for_lead},
};
use kuvo_wire::keys::encode;
use serde_json::{Map, Value, json};

use super::{Caller, Said, listing::Told, refused, said};
use crate::work::Work;

/// Why a computer isn't answering, when the relay says it isn't there.
pub const AWAY_WORDS: &str = "it may be asleep, off or offline";
const CALLS: &str = "work.elsewhere";
const STARTS: &str = "work.elsewhere.start";
/// How long a computer a lead started work on is asked for its rows, with none told yet.
const STARTED_FOR: i64 = 30 * 86_400_000;

/// A computer's name, as its owner's words have it.
pub fn name_of(member: &Member) -> String {
    let name = plain(&member.name, 100);
    if name.is_empty() {
        "another computer".into()
    } else {
        name
    }
}

fn folded(name: &str) -> String {
    name.trim().trim_start_matches('&').to_lowercase()
}

/// Whether a call that can't be answered now is kept for when its computer is back: not, or kept
/// (telling the caller if it fails there, unless `Quietly`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    No,
    Yes,
    Quietly,
    /// An unbound answer can only go to a live session during discovery.
    Search,
}

/// How a call went, as the caller's side tells it.
pub enum Went {
    Answer(Said),
    Failed(String),
    Away {
        why: Unanswered,
        kept: bool,
        sent: bool,
    },
    Offline {
        kept: bool,
    },
    Older,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Unanswered {
    Away,
    TimedOut,
    Sandbox,
    PlanEnded,
}

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Away => AWAY_WORDS,
            Self::TimedOut => "it didn't answer in time",
            Self::Sandbox => "it’s on standby",
            Self::PlanEnded => "its plan ended",
        })
    }
}

impl Unanswered {
    pub fn advice(self, name: &str, doing: &str) -> String {
        if self == Self::PlanEnded {
            return format!("{name}’s plan ended, so {doing}.");
        }
        if self == Self::Sandbox {
            return format!("{name} is on standby, so {doing}.");
        }
        format!(
            "{name} isn't answering: it may be asleep, off or offline, so {doing}. Nothing can wake it from here: try again once it's back (a wake-up can remind you), or do it on another computer."
        )
    }
}

fn verb_of(tool: &str) -> &'static str {
    match tool {
        "stop_session" | "stop_work" => "stop",
        "compact_session" => "summary",
        "switch_model" => "switch",
        "resume_session" => "resume",
        "answer_ask" => "answer",
        "start_session" => "start",
        _ => "list",
    }
}

pub(crate) fn tool_of(name: &str) -> Option<Tool> {
    Some(match name {
        "list_sessions" => Tool::ListSessions,
        "stop_session" => Tool::StopSession,
        "compact_session" => Tool::CompactSession,
        "switch_model" => Tool::SwitchModel,
        "resume_session" => Tool::ResumeSession,
        "answer_ask" => Tool::AnswerAsk,
        "start_session" => Tool::StartSession,
        "list_models" => Tool::ListModels,
        "list_projects" => Tool::ListProjects,
        "stop_work" => Tool::StopWork,
        "bots" => Tool::Bots,
        "computers" => Tool::Computers,
        "settings" => Tool::Settings,
        _ => return None,
    })
}

impl Work {
    fn unanswered(&self, peer: &Member, unreachable: bool) -> Unanswered {
        let view = self.peers.view();
        if view.rental_ended(&peer.key) {
            Unanswered::PlanEnded
        } else if view.on_standby(&peer.key, self.peers.now()) {
            Unanswered::Sandbox
        } else if unreachable || view.away(&peer.key) {
            Unanswered::Away
        } else {
            Unanswered::TimedOut
        }
    }

    /// Date the saved listing by its local receipt, even on a computer without the account.
    pub(super) fn standby_copy(&self, peer: &Member) -> Option<String> {
        let view = self.peers.view();
        if !view.on_standby(&peer.key, self.peers.now()) {
            return None;
        }
        let announcement = view.announcement(&encode(&peer.key))?;
        let when = announcement.heard.or(announcement.received_at)
            .and_then(|at| kuvo_protocol::display_words::age(at as f64, self.peers.now() as f64));
        Some(when.map_or_else(|| "on standby, last known".into(), |age| format!("on standby, last heard from {}", age.words)))
    }

    fn members(&self) -> Vec<Member> {
        self.peers.view().roster.members.clone()
    }

    /// Your other computers, in words.
    fn computers_words(&self) -> String {
        let names: Vec<String> = self.members().iter().map(name_of).collect();
        if names.is_empty() {
            "You have no other computers set up with Kuvo.".into()
        } else {
            format!("Your other computers: {}.", names.join(", "))
        }
    }

    /// The computer `given` names (`computer`): here (none, "here", this one's own name), one of
    /// your other computers by its name (a Mac also as "the Mac" where there's one), or why not.
    pub fn computer_of(&self, given: Option<&Value>) -> Result<Option<Member>, String> {
        let wanted = match given {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::String(text)) if text.trim().is_empty() => return Ok(None),
            Some(Value::String(text)) => text.trim(),
            Some(_) => return Err("computer is a computer's name, as list_agents shows it.".into()),
        };
        let folded_wanted = folded(wanted);
        let members = self.members();
        let macs = members
            .iter()
            .filter(|member| member.kind == kuvo_peers::session::ComputerKind::Mac)
            .count();
        let names = |member: &Member| {
            let mut names = vec![
                encode(&member.key),
                plain(&member.name, 100),
                name_of(member),
            ];
            if member.kind == kuvo_peers::session::ComputerKind::Mac && macs == 1 {
                names.extend(["the mac".into(), "mac".into()]);
            }
            names.iter().map(|name| folded(name)).collect::<Vec<_>>()
        };
        let matches: Vec<&Member> = members
            .iter()
            .filter(|member| names(member).contains(&folded_wanted))
            .collect();
        match matches.as_slice() {
            [one] => return Ok(Some((*one).clone())),
            [_, _, ..] => {
                return Err(format!(
                    "More than one of your computers is called {wanted}. Ask the user which one they mean."
                ));
            }
            [] => {}
        }
        let mut own = vec![
            self.peers.view().roster.name.clone(),
            "here".into(),
            "this computer".into(),
            self.settings.here().into(),
        ];
        if self.settings.is_mac() {
            own.extend(["the mac".into(), "this mac".into(), "mac".into()]);
        } else {
            own.push("this machine".into());
        }
        if own
            .iter()
            .any(|name| !name.trim().is_empty() && folded(name) == folded_wanted)
        {
            return Ok(None);
        }
        Err(format!(
            "There's no computer called {wanted}. {}",
            self.computers_words()
        ))
    }

    /// `tool` for `caller` on `peer`, its answer waited for (less once the relay says that
    /// computer isn't there). With `keep`, one that can't be answered now is kept for when it's
    /// back.
    pub async fn call_peer(
        &self,
        peer: &Member,
        tool: &str,
        args: Map<String, Value>,
        caller: &Caller,
        keep: Keep,
        start: Option<Value>,
    ) -> Went {
        let (Some(calls), Some(tool_is)) = (self.calls.get(), tool_of(tool)) else {
            return Went::Older;
        };
        let request = if tool_is == Tool::Bots && args.get("do").is_some_and(|v| v == "requested") {
            Request::requested_bot(args)
        } else {
            let mut lead = caller.lead(self);
            lead.start = start;
            Request { tool: tool_is, args, lead }
        };
        let outcome = calls
            .call(
                peer.key,
                caller.session.clone(),
                request,
                matches!(keep, Keep::Yes | Keep::Quietly),
                matches!(keep, Keep::Search | Keep::Quietly),
            )
            .await;
        match outcome {
            Ok(Outcome::Answer(answer)) => Went::Answer(Said {
                text: answer.text,
                refused: answer.refused,
                delivery: None,
                started_session: answer.started_session,
                answered_session: answer.answered_session,
                wake: Default::default(),
                send_result: None,
            }),
            Ok(Outcome::Failed(why)) => Went::Failed(why),
            Ok(Outcome::Older) => Went::Older,
            Ok(Outcome::Offline { kept }) => Went::Offline { kept },
            Ok(Outcome::Away {
                kept,
                sent,
                unreachable,
            }) => Went::Away { why: self.unanswered(peer, unreachable), kept, sent },
            Err(_) => Went::Away {
                why: self.unanswered(peer, true),
                kept: false,
                sent: false,
            },
        }
    }

    /// The computer a session not here lives on, as this one knows it: where its rows came from
    /// or where it went, else a computer that lists it.
    pub(in crate::work) fn box_of(&self, session: &str, view: &kuvo_peers::setup_lists::View) -> Option<Member> {
        let own = view.roster.here;
        let known = known_home(&self.home.join("run"), session).filter(|key| Some(*key) != own);
        let key = known.or_else(|| {
            view.announcing(RecordScope::Session, session)
                .first()
                .copied()
        })?;
        view.roster.member(&key).cloned()
    }

    /// list_models or list_projects on another of your computers.
    pub async fn read_elsewhere(&self, tool: &str, peer: Member, caller: &Caller) -> Said {
        let name = name_of(&peer);
        let older = older_words(&name);
        if let Some(note) = self.standby_copy(&peer) {
            let view = self.peers.view();
            let now = self.peers.now();
            let id = encode(&peer.key);
            let rows: Vec<String> = if tool == "list_models" {
                view.runs_on(now).computers.into_iter().filter(|row| row.computer.id == id)
                    .flat_map(|row| row.offered.models).map(|model| {
                        let value = json!(model);
                        format!("- {}/{}", model.provider_id, value["id"].as_str().unwrap_or_default())
                    }).collect()
            } else {
                view.list_origins(now).filter(|(_, origin)| origin.computer.id == id)
                    .flat_map(|(lists, _)| &lists.projects).map(|project| format!("- {}", project.directory)).collect()
            };
            let list = if rows.is_empty() { "No entries are kept here.".into() } else { rows.join("\n") };
            return said(format!("{name} ({note})\n{list}"));
        }
        if !self.peers.view().advertises(&peer.key, STARTS) {
            return refused(older);
        }
        match self
            .call_peer(&peer, tool, Map::new(), caller, Keep::No, None)
            .await
        {
            Went::Answer(answer) => answer,
            Went::Failed(why) => refused(format!("On {name}: {why}")),
            Went::Older => refused(older),
            Went::Offline { .. } => refused(self.offline_words(&name)),
            Went::Away { why, .. } => {
                let doing = if tool == "list_models" {
                    "its models can't be read now"
                } else {
                    "its projects can't be read now"
                };
                refused(why.advice(&name, doing))
            }
        }
    }

    pub(crate) fn offline_words(&self, name: &str) -> String {
        let here = self.settings.here();
        let mut chars = here.chars();
        let here = chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect::<String>())
            .unwrap_or_default();
        format!(
            "{here} can't reach your other computers through the relay now, so nothing can be done on {name}. Try again later."
        )
    }

    /// stop_session, compact_session, switch_model, resume_session or answer_ask for a session that isn't here: on the computer
    /// it's on, or, where nothing says which, on each that takes calls (kept for those away, in
    /// case it's there).
    pub async fn elsewhere_tool(
        &self,
        tool: &str,
        caller: &Caller,
        args: &Map<String, Value>,
        session: &str,
    ) -> Said {
        let verb = verb_of(tool);
        // Only an answer bound to an ID can wait for another computer. By the
        // time it returns, the session may have a different single ask.
        let unbound = tool == "answer_ask" && !args.contains_key("ask");
        let live_only = || refused("Couldn't check the open ask. Use its ID from [Session asks] or list_sessions.");
        let here = self.settings.here();
        let offline = format!(
            "Your other computers can't be reached through the relay now: your {verb} goes once {here}'s back on it, and you'll hear how it went as a message."
        );
        let mut args = args.clone();
        args.insert("session".into(), json!(session));
        if let Some(peer) = self.box_of(session, &self.peers.view()) {
            let name = name_of(&peer);
            return match self
                .call_peer(&peer, tool, args, caller, if unbound { Keep::No } else { Keep::Yes }, None)
                .await
            {
                Went::Answer(answer) => answer,
                Went::Failed(why) => refused(format!("On {name}: {why}")),
                Went::Older => refused(format!(
                    "\"{session}\" is on {name}, which needs a newer version of Kuvo before its sessions can be reached from here. It updates by itself: try again once it has."
                )),
                Went::Offline { .. } | Went::Away { .. } if unbound => live_only(),
                Went::Offline { .. } => said(offline),
                Went::Away { why: Unanswered::Sandbox, kept: true, .. } =>
                    said(format!("{name} is on standby. Your {verb} is kept for when it wakes.")),
                Went::Away { why: Unanswered::Sandbox, .. } =>
                    refused(format!("{name} is on standby. Nothing was sent.")),
                Went::Away {
                    why, kept: false, ..
                } => refused(format!("{name} isn't answering ({why}). Try again later.")),
                Went::Away { why, .. } => said(format!(
                    "{name} isn't answering ({why}). Your {verb} is kept and done when it's back: you'll hear how it went as a message."
                )),
            };
        }
        let view = self.peers.view();
        let peers: Vec<Member> = self
            .members()
            .into_iter()
            .filter(|peer| view.advertises(&peer.key, CALLS))
            .collect();
        if peers.is_empty() {
            return refused(format!(
                "There's no session {session} here. Use list_sessions to see yours."
            ));
        }
        let asked = peers
            .iter()
            .map(|peer| self.call_peer(peer, tool, args.clone(), caller, if unbound { Keep::Search } else { Keep::Quietly }, None));
        let outcomes = futures_util::future::join_all(asked).await;
        let mut away = Vec::new();
        let mut offline_any = false;
        let mut includes_sandbox = false;
        for (peer, went) in peers.iter().zip(outcomes) {
            match went {
                Went::Answer(answer) => return answer,
                Went::Offline { .. } => offline_any = true,
                Went::Away { why, .. } => {
                    includes_sandbox |= matches!(why, Unanswered::Sandbox | Unanswered::PlanEnded);
                    away.push(name_of(peer));
                }
                _ => {}
            }
        }
        if unbound && (offline_any || !away.is_empty()) {
            return live_only();
        }
        if offline_any {
            return said(offline);
        }
        if !away.is_empty() {
            let (are, them) = if away.len() > 1 {
                ("aren't", "them")
            } else {
                ("isn't", "it")
            };
            if includes_sandbox {
                return said(format!("Your {verb} is kept for {} in case the session is there. You’ll hear if it was.", away.join(" and ")));
            }
            let reason = format!(" ({AWAY_WORDS})");
            return said(format!(
                "There's no session {session} here, or on your other computers that answered. {} {are} answering{reason}: your {verb} is kept for {them}, in case it's there, and you'll hear if it was.",
                away.join(" and ")
            ));
        }
        refused(format!(
            "There's no session {session} here or on your other computers. Use list_sessions to see yours."
        ))
    }

    /// A bot's Stop All reaching your other computers: each that takes it is told to stop the
    /// work under the bot's conversation there, kept for one that's away until it's back (only
    /// what was started before now: work the bot starts after it's back is its own).
    pub fn stop_work_elsewhere(&self, lead: &str, name: &str) {
        let Some(calls) = self.calls.get().cloned() else {
            return;
        };
        let view = self.peers.view();
        let before = kuvo_store::now_ms();
        let name = plain(name, 100);
        let name = if name.is_empty() {
            "a bot".to_owned()
        } else {
            name
        };
        for peer in self
            .members()
            .into_iter()
            .filter(|peer| view.advertises(&peer.key, STARTS))
        {
            let request = Request {
                tool: Tool::StopWork,
                args: [("before".to_owned(), json!(before))].into_iter().collect(),
                lead: kuvo_peers::calls::Lead {
                    name: name.clone(),
                    free: false,
                    rules: Vec::new(),
                    bot: None,
                    start: None,
                },
            };
            let (calls, lead) = (calls.clone(), lead.to_owned());
            tokio::spawn(async move { calls.call(peer.key, lead, request, true, true).await });
        }
    }

    /// The computers each lead started work on lately (`run/work/started-elsewhere.json`, the
    /// TypeScript box's too), by key, those older left out.
    fn started_kept(&self) -> (std::path::PathBuf, BTreeMap<String, BTreeMap<String, i64>>) {
        let file = self.home.join("run/work/started-elsewhere.json");
        let mut kept: BTreeMap<String, BTreeMap<String, i64>> = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let now = kuvo_store::now_ms();
        kept.values_mut()
            .for_each(|keys| keys.retain(|_, at| now - *at <= STARTED_FOR));
        kept.retain(|_, keys| !keys.is_empty());
        (file, kept)
    }

    /// The computers `lead` started work on lately, by key.
    pub fn started_on(&self, lead: &str) -> Vec<String> {
        let (_, kept) = self.started_kept();
        kept.get(lead)
            .into_iter()
            .flatten()
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// Notes that `lead` started work on the computer `key`, so its sessions there are asked for
    /// before their first rows come.
    pub(crate) fn note_started_on(&self, lead: &str, key: &ComputerKey) {
        let (file, mut kept) = self.started_kept();
        let now = kuvo_store::now_ms();
        kept.entry(lead.to_owned())
            .or_default()
            .insert(encode(key), now);
        if let Ok(text) = serde_json::to_vec(&kept) {
            let _ = kuvo_store::files::write_secret(&file, &text);
        }
    }

    /// The latest of the caller's sessions on each other computer that has every word of
    /// `search`, looked for there among all of them.
    pub async fn rows_everywhere(&self, caller: &Caller, search: &str) -> Vec<RowsThere> {
        let (peers, kept) = self.peers_with_rows(caller).await;
        let args: Map<String, Value> = [("search".to_owned(), Value::from(search))].into_iter().collect();
        let asked = peers
            .iter()
            .map(|peer| self.rows_there(peer, &kept, caller, args.clone()));
        let there = futures_util::future::join_all(asked).await;
        there.into_iter().flatten().collect()
    }

    /// The other computers that may have sessions of the caller's (each that told it has some, or
    /// that the caller started one on), and what each last told.
    pub(super) async fn peers_with_rows(&self, caller: &Caller) -> (Vec<Member>, Vec<RemoteRows>) {
        let kept = for_lead(&self.peers, &caller.session)
            .await
            .unwrap_or_default();
        let started: HashSet<String> = self.started_on(&caller.session).into_iter().collect();
        let view = self.peers.view();
        let asked: Vec<Member> = self
            .members()
            .into_iter()
            .filter(|peer| {
                (kept.iter().any(|each| each.computer == peer.key)
                    || started.contains(&encode(&peer.key)))
                    && view.advertises(&peer.key, CALLS)
            })
            .collect();
        (asked, kept)
    }

    /// The caller's sessions on `peer` (list_sessions there, with `args`), asked live: one that
    /// doesn't answer gives what it last told (`kept`), as of then; none where it never has.
    pub(super) async fn rows_there(
        &self,
        peer: &Member,
        kept: &[RemoteRows],
        caller: &Caller,
        args: Map<String, Value>,
    ) -> Option<RowsThere> {
        let name = name_of(peer);
        let went = self.call_peer(peer, "list_sessions", args, caller, Keep::No, None).await;
        if let Went::Answer(answer) = &went
            && !answer.refused
            && let Ok(given) = serde_json::from_str::<Value>(&answer.text)
            && let Some(rows) = given.get("rows").and_then(Value::as_array)
        {
            let rows = rows
                .iter()
                .filter(|row| row["session"].is_string())
                .cloned()
                .collect();
            return Some(RowsThere {
                name,
                rows,
                paged: Told::of(&given),
                as_of: None,
                standby: false,
                away: None,
            });
        }
        let before = kept.iter().find(|each| each.computer == peer.key)?;
        let away = match went {
            Went::Away { why: Unanswered::Sandbox, .. } if self.standby_copy(peer).is_some() => {
                "it's on standby and wakes when used".into()
            }
            Went::Away { why, .. } => why.to_string(),
            Went::Offline { .. } => "this computer is off the relay".into(),
            Went::Answer(_) => "its answer didn't come whole".into(),
            _ => self.unanswered(peer, true).to_string(),
        };
        Some(RowsThere {
            name,
            rows: before.rows.iter().map(row_value).collect(),
            paged: None,
            as_of: Some(before.at),
            standby: self.standby_copy(peer).is_some(),
            away: Some(away),
        })
    }
}

fn row_value(row: &Row) -> Value {
    serde_json::to_value(row).unwrap_or_default()
}

/// A lead's sessions on another computer, as list_sessions says them: by that computer's name,
/// live, or as of when it last told (`as_of`) when it isn't answering (`away`, why).
pub struct RowsThere {
    pub name: String,
    pub rows: Vec<Value>,
    /// Where its pages stand, when `rows` are its own on the page asked for; none where they're
    /// only its latest (as it last told, or from an earlier Kuvo).
    pub(super) paged: Option<Told>,
    pub as_of: Option<i64>,
    pub standby: bool,
    pub away: Option<String>,
}

pub(crate) fn older_words(name: &str) -> String {
    format!(
        "{name} needs a newer version of Kuvo to take work from other computers. It updates by itself: try again once it has."
    )
}
