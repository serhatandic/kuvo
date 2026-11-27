//! One logical Custom Auto turn: each native attempt uses the ordinary resident's thread port.
//! The transcript writer and repository marks belong to the logical turn, not these attempts.
use super::Service;
use crate::{
    custom_auto::{Choice, Choices, Scope, Store, Unavailable},
    permissions::{Allowance, Policy},
    session::{Limit, LimitScope, Outcome, TurnError, TurnInput, TurnResult},
    turn_runtime::Attempt,
};
use std::{collections::BTreeSet, io};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, serde::Deserialize, PartialEq, serde::Serialize)]
pub struct Checkpoint {
    list: String,
    tried: BTreeSet<String>,
    held_before: BTreeSet<String>,
    entry: crate::custom_auto::Entry,
    account_name: String,
    model_name: String,
}

pub(crate) struct AutoRun {
    service: Service,
    session: String,
    store: Store,
    original: TurnInput,
    policy: Policy,
    remembered: watch::Sender<Vec<Allowance>>,
    choices: Choices,
    tried: BTreeSet<String>,
    held_before: BTreeSet<String>,
    /// The actual choice, as named by its maker, while its native attempt runs.
    current: Option<Choice>,
}
pub(crate) enum Next {
    Run(Attempt, Vec<String>),
    End(TurnResult, Vec<String>),
}
impl AutoRun {
    pub(super) async fn open(
        service: Service,
        session: String,
        input: TurnInput,
        policy: Policy,
        remembered: watch::Sender<Vec<Allowance>>,
    ) -> io::Result<Self> {
        let list = input.model.id.clone();
        let store = Store::new(&service.settings.home);
        let choices = store.choices(&list, &service.agents.roster()).await?;
        let held_before = service
            .store
            .auto_held(&session)
            .await?
            .into_iter()
            .collect();
        Ok(Self {
            service,
            session,
            store,
            original: input,
            policy,
            remembered,
            choices,
            tried: BTreeSet::new(),
            held_before,
            current: None,
        })
    }
    pub(crate) fn checkpoint(&self) -> Option<Checkpoint> {
        let choice = self.current.as_ref()?;
        Some(Checkpoint {
            list: self.original.model.id.clone(),
            tried: self.tried.clone(),
            held_before: self.held_before.clone(),
            entry: choice.entry.clone(),
            account_name: choice.account_name.clone(),
            model_name: choice.model_name.clone(),
        })
    }
    pub(super) async fn resume(
        service: Service,
        session: String,
        mut original: TurnInput,
        policy: Policy,
        remembered: watch::Sender<Vec<Allowance>>,
        saved: Checkpoint,
    ) -> io::Result<Self> {
        let open = service
            .store
            .open_turn_for(&session, &original.id)
            .await?
            .ok_or(io::ErrorKind::NotFound)?;
        let text = open.start["text"].as_str().unwrap_or_default().to_owned();
        let files = open.start["files"].as_array().cloned().unwrap_or_default();
        let mut input = crate::inbox::Input::new(
            original.id.clone(),
            text,
            files,
            crate::inbox::Delivery::Steer,
        );
        if open.start["type"] == "synthetic" {
            input.synthetic = Some(Default::default());
        }
        original.kind = crate::session::TurnKind::Prompt(input.prompt());
        original.model = crate::session::ModelRef {
            provider: "auto".into(),
            id: saved.list.clone(),
            variant: None,
        };
        let store = Store::new(&service.settings.home);
        let choices = store.choices(&saved.list, &service.agents.roster()).await?;
        let current = Some(Choice {
            entry: saved.entry,
            account_name: saved.account_name,
            model_name: saved.model_name,
            reason: None,
        });
        Ok(Self {
            service,
            session,
            store,
            original,
            policy,
            remembered,
            choices,
            tried: saved.tried,
            held_before: saved.held_before,
            current,
        })
    }
    pub(crate) async fn first(&mut self, stop: &CancellationToken) -> Next {
        self.select(None, vec![], stop).await
    }
    pub(crate) async fn retry(&mut self, result: TurnResult, stop: &CancellationToken) -> Next {
        let Outcome::Failed(error) = &result.outcome else {
            return Next::End(result, vec![]);
        };
        let Some(choice) = self.current.take() else {
            return Next::End(result, vec![]);
        };
        let reason = if let Some(limit) = &error.limit {
            let hold = self.choices.hold(&choice.entry, limit);
            let store = self.store.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || store.hold(hold))
                .await
                .unwrap_or_else(|error| Err(io::Error::other(error)))
            {
                eprintln!("Kuvo could not save an Auto limit: {error}");
            }
            self.service
                .agents
                .feed()
                .emit("kuvo.auto.updated", serde_json::json!({}));
            let whole = limit.scope == LimitScope::Provider;
            format!(
                "{} reached {}{}.",
                choice.display(whole),
                if whole {
                    "its usage limit"
                } else {
                    "this model's limit"
                },
                limit
                    .resets_at
                    .map(|at| format!(" (it resets at {})", self.reset_time(at)))
                    .unwrap_or_default()
            )
        } else {
            if self
                .choices
                .signed_out(&choice.entry, &self.service.agents.roster())
                .await
            {
                self.service.agents.feed().emit(
                    "integration.updated",
                    serde_json::json!({"integrationID":choice.entry.provider}),
                );
                format!("{} needs you to sign in again.", choice.display(true))
            } else {
                let name = choice.display(false);
                let message = error.message.trim().trim_end_matches('.');
                format!("{name} stopped: {message}.")
            }
        };
        self.select(Some(result), vec![reason], stop).await
    }
    async fn select(
        &mut self,
        mut last: Option<TurnResult>,
        mut notices: Vec<String>,
        stop: &CancellationToken,
    ) -> Next {
        loop {
            if stop.is_cancelled() {
                return Next::End(interrupted(), notices);
            }
            self.refresh_limits().await;
            let roster = self.service.agents.roster();
            let choose = self.choices.next(&self.tried, &roster);
            let choice = tokio::select! {()=stop.cancelled()=>return Next::End(interrupted(),notices),choice=choose=>choice};
            let Some(choice) = choice else {
                if let Some(reason) = self.explain().await {
                    return Next::End(failed(reason), notices);
                }
                if let Some(last) = last {
                    if matches!(&last.outcome,Outcome::Failed(error) if error.limit.is_some()) {
                        let reset = self
                            .choices
                            .all
                            .iter()
                            .filter_map(|choice| self.choices.held(&choice.entry))
                            .filter(|limit| limit.known)
                            .map(|limit| limit.until.max(0) as u64)
                            .min();
                        let when = reset
                            .map(|at| format!("; the first resets at {}", self.reset_time(at)))
                            .unwrap_or_default();
                        return Next::End(
                            failed(error(
                                "limit",
                                format!(
                                    "Every model in your Custom Auto list is at a usage limit for now{when}."
                                ),
                                Some(Limit {
                                    scope: LimitScope::Model,
                                    resets_at: reset,
                                    brief: false,
                                }),
                            )),
                            notices,
                        );
                    }
                    return Next::End(last, notices);
                }
                return Next::End(failed(error("limit","Your Custom Auto list has no model to run. Edit it in Settings › Custom Auto.".into(),None)),notices);
            };
            let first = self.tried.is_empty();
            let key = choice.entry.key();
            self.tried.insert(key.clone());
            let mut input = self.original.clone();
            input.model = choice.entry.model_ref();
            input.auto = true;
            let prep = self.service.make_attempt(
                &self.session,
                input,
                self.policy.clone(),
                self.remembered.clone(),
            );
            let attempt = tokio::select! {()=stop.cancelled()=>return Next::End(interrupted(),notices),result=prep=>result};
            match attempt {
                Ok(attempt) => {
                    if stop.is_cancelled() {
                        return Next::End(interrupted(), notices);
                    }
                    if let Some(reason) = notices.pop() {
                        notices.push(format!("{reason} Going on with {}.", choice.display(false)));
                    } else if first && self.held_before.contains(&key) {
                        notices.push(format!(
                            "Back on {}: its limit has reset.",
                            choice.display(false)
                        ));
                    }
                    self.current = Some(choice);
                    return Next::Run(attempt, notices);
                }
                Err(failure) => {
                    let message = failure.to_string();
                    notices.push(format!(
                        "{} stopped: {}.",
                        choice.display(false),
                        message.trim_end_matches('.')
                    ));
                    last = Some(failed(error("agent", message, None)));
                }
            }
        }
    }
    fn reset_time(&self, at: u64) -> String {
        kuvo_store::time_labels::reset_time(&self.service.settings.home, at)
            .unwrap_or_else(|| "later".into())
    }
    async fn explain(&mut self) -> Option<TurnError> {
        let mut signins = Vec::<String>::new();
        let mut held = Vec::<(String, i64)>::new();
        let mut missing = vec![];
        let roster = self.service.agents.roster();
        for index in 0..self.choices.all.len() {
            if self.tried.contains(&self.choices.all[index].entry.key()) {
                continue;
            }
            if matches!(
                self.choices.all[index].reason,
                Some(Unavailable::Held(_) | Unavailable::Missing)
            ) {
                self.choices.name(index, &roster).await;
            }
            let choice = &self.choices.all[index];
            match &choice.reason {
                Some(Unavailable::SignedOut) => {
                    if !signins.contains(&choice.account_name) {
                        signins.push(choice.account_name.clone());
                    }
                }
                Some(Unavailable::Held(limit)) => {
                    let name = choice.display(matches!(limit.scope, Scope::Provider));
                    if let Some(previous) = held.iter_mut().find(|(old, _)| old == &name) {
                        previous.1 = limit.until;
                    } else {
                        held.push((name, limit.until));
                    }
                }
                Some(Unavailable::Missing) => missing.push(choice.display(false)),
                None => {}
            }
        }
        let all_reset = self
            .choices
            .all
            .iter()
            .filter_map(|choice| self.choices.held(&choice.entry))
            .filter(|limit| limit.known)
            .map(|limit| limit.until.max(0) as u64)
            .min();
        let limit = || {
            Some(Limit {
                scope: LimitScope::Model,
                resets_at: all_reset,
                brief: false,
            })
        };
        if signins.is_empty() && held.is_empty() && missing.is_empty() {
            if !self.choices.all.is_empty()
                && self
                    .choices
                    .all
                    .iter()
                    .all(|choice| matches!(choice.reason, Some(Unavailable::Held(_))))
            {
                let when = all_reset
                    .map(|at| format!("; the first resets at {}", self.reset_time(at)))
                    .unwrap_or_default();
                return Some(error(
                    "limit",
                    format!(
                        "Every model in your Custom Auto list is at a usage limit for now{when}."
                    ),
                    limit(),
                ));
            }
            return None;
        }
        let mut agents = signins;
        let people = match agents.pop() {
            Some(last) if !agents.is_empty() => format!("{} and {last}", agents.join(", ")),
            Some(last) => last,
            None => String::new(),
        };
        let machine = std::env::var("KUVO_MACHINE_NAME")
            .ok()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "this machine".into());
        let page = format!("Settings › Accounts, with {machine} picked");
        if held.is_empty() && missing.is_empty() {
            return Some(error(
                "signin",
                format!(
                    "{} in your Custom Auto list {} signed in on {machine}, where this conversation runs (each machine signs in on its own: your Mac's sign-ins don't reach it). Sign in to {people} there in {page}.",
                    if self.tried.is_empty() {
                        "None of the agents"
                    } else {
                        "The rest of the agents"
                    },
                    if self.tried.is_empty() {
                        "is"
                    } else {
                        "aren't"
                    }
                ),
                None,
            ));
        }
        let limits = held
            .iter()
            .map(|(name, until)| {
                format!("{name} until {}", self.reset_time((*until).max(0) as u64))
            })
            .collect::<Vec<_>>()
            .join("; ");
        if people.is_empty() && missing.is_empty() && self.tried.is_empty() {
            return Some(error(
                "limit",
                format!(
                    "Every model in your Custom Auto list is at a usage limit for now: {limits}."
                ),
                limit(),
            ));
        }
        let mut reasons = vec![];
        if !held.is_empty() {
            reasons.push(format!("At a usage limit: {limits}"));
        }
        if !people.is_empty() {
            reasons.push(format!(
                "Not signed in on {machine}: {people} (sign in in {page})"
            ));
        }
        if !missing.is_empty() {
            reasons.push(format!("Not available now: {}", missing.join(", ")));
        }
        Some(error(
            if people.is_empty() { "limit" } else { "signin" },
            format!(
                "No {}model in your Custom Auto list can run now. {}.",
                if self.tried.is_empty() { "" } else { "other " },
                reasons.join(". ")
            ),
            if people.is_empty() && !held.is_empty() {
                limit()
            } else {
                None
            },
        ))
    }
    async fn refresh_limits(&mut self) {
        let store = self.store.clone();
        if let Ok(Ok(saved)) =
            tokio::task::spawn_blocking(move || store.read(crate::turn_projection::now() as i64))
                .await
        {
            self.choices.refresh_limits(saved.limits);
        }
    }
    pub(crate) async fn complete(&mut self) {
        self.refresh_limits().await;
        if let Err(error) = self
            .service
            .store
            .keep_auto_held(&self.session, Some(self.choices.held_keys()))
            .await
        {
            eprintln!("Kuvo could not save this conversation's Auto limits: {error}");
        }
    }
    pub(crate) fn children(&self) -> BTreeSet<String> {
        self.service.store.background().children_of(&self.session)
    }
    pub(crate) async fn stop_new_children(
        &self,
        earlier: &BTreeSet<String>,
        thread: &dyn crate::session::Thread,
    ) {
        for child in self.children().difference(earlier) {
            let _ = thread.stop_child(child).await;
            self.service.store.background().stop_child(child);
        }
    }
}

fn error(kind: &str, message: String, limit: Option<Limit>) -> TurnError {
    TurnError {
        kind: kind.into(),
        message,
        status: None,
        limit,
    }
}
fn failed(error: TurnError) -> TurnResult {
    TurnResult {
        outcome: Outcome::Failed(error),
        took_prompt: false,
        missed: vec![],
    }
}
fn interrupted() -> TurnResult {
    TurnResult {
        outcome: Outcome::Interrupted,
        took_prompt: false,
        missed: vec![],
    }
}
