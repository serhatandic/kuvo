//! A sign-in is for one account slot on this computer. Only a checked reading
//! can put a conversation on hold or let it go again.
use super::{Engine, ModelRef, agent_provider, catalog_for, kept};
use crate::lifetime::Demand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub name: String,
    pub short_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum First {
    SignIn,
    Install,
    Key,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    Never,
    Ended,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Agents,
    Engine,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Need {
    pub account: Account,
    pub first: First,
    pub side: Side,
    pub why: Why,
}

/// A mark distinguishes a replacement sign-in from one that just failed.
/// It never goes to a client or to another computer.
pub enum Reading {
    /// The chosen account can take a prompt, but its status could not be confirmed.
    Checking(Account),
    /// The named account is absent and even the agent's installation is unconfirmed.
    NoSlot,
    Ready(Account, Option<String>),
    Missing(Need),
}

impl Need {
    pub fn shown(&self, waiting: bool, bot: Option<&str>, wake: Option<&str>) -> Value {
        let name = &self.account.name;
        let words = match (wake, waiting, self.why) {
            _ if self.first == First::Install => {
                let program = match self.side {
                    Side::Agents => name.split_once(" · ").map_or(name.as_str(), |(agent, _)| agent),
                    Side::Engine => "OpenCode",
                };
                let install = if program == name {
                    format!("Sign In installs {program} on {{computer}} first.")
                } else {
                    format!("To sign in to {name}, Kuvo installs {program} on {{computer}} first.")
                };
                match wake {
                    Some(wake) => format!("{wake} is waiting. {install}"),
                    None if waiting => format!("Your message is waiting. {install}"),
                    None => install,
                }
            }
            (Some(wake), _, _) => {
                format!("{wake} is waiting. {name} isn’t signed in on {{computer}}.")
            }
            (_, false, Why::Never) => format!("{name} isn’t signed in on {{computer}} yet."),
            (_, false, Why::Ended) => format!("{name} is signed out on {{computer}}."),
            (_, true, Why::Ended) => {
                format!("{name} is signed out on {{computer}}. Your message is waiting.")
            }
            (_, true, Why::Never) => {
                let next = bot.map_or_else(
                    || "it starts".to_owned(),
                    |name| format!("{name} starts on this"),
                );
                format!("Sign in to {name} on {{computer}}, and {next}.")
            }
        };
        let mut shown = json!(self);
        shown["words"] = words.into();
        shown
    }
}

impl Engine {
    /// Only the provider's display name may come from another computer.
    pub(crate) async fn sign_in_reading(
        &self,
        model: &ModelRef,
        session: Option<&str>,
        refresh: bool,
    ) -> Option<Reading> {
        let id = &model.provider;
        if agent_provider(id) {
            return self.agent_models.as_ref()?.sign_in(id, refresh).await.ok()?;
        }
        let lease = self.opencode(Demand::Passive).await;
        let directory = if let Some(session) = session
            && lease.is_some()
        {
            self.agent_models
                .as_ref()?
                .session_folder(session)
                .await
                .ok()??
        } else {
            String::new()
        };
        let catalog = catalog_for(self, lease.as_ref(), &directory, refresh).await;
        let listed = catalog.as_ref().and_then(|list| list.account(id));
        let name = listed.map_or(id.as_str(), |row| row.name());
        let account = Account {
            id: id.clone(),
            name: name.into(),
            short_name: name.into(),
            label: None,
        };
        if catalog
            .as_ref()
            .and_then(|list| list.named(model))
            .is_some_and(|entry| entry.free())
        {
            return Some(Reading::Ready(account, None));
        }
        // While the server is down only the current database can confirm a credential.
        let credential = if lease.is_some() {
            let catalog = catalog.as_ref()?;
            let Some(row) = listed else {
                return catalog
                    .runnable(model)
                    .map(|_| Reading::Ready(account, None));
            };
            if catalog.available(id, catalog.named(model).is_some()) {
                Some(
                    row.connections
                        .iter()
                        .find_map(|item| item["id"].as_str())
                        .unwrap_or("")
                        .to_owned(),
                )
            } else {
                None
            }
        } else {
            let home = self.home.clone();
            let ids = tokio::task::spawn_blocking(move || kept::current_credentials(&home))
                .await
                .ok()??;
            let found = ids.into_iter().find(|(provider, _)| provider == id);
            if found.is_none() {
                if let Some(row) = listed {
                    // Settings and project keys need no database credential. If OpenCode
                    // offered this provider without one, only a live read can settle it.
                    if !row.connections.iter().any(|c| c["type"] == "credential")
                        && catalog.as_ref().is_some_and(|list| list.available(id, list.named(model).is_some()))
                    {
                        return Some(Reading::Checking(account));
                    }
                    if row.methods.is_empty() {
                        return None;
                    }
                } else {
                    let name = self.provider_elsewhere(model)?;
                    let agents = self.agent_models.as_ref()?.known_catalog().await.ok()?;
                    if agents.opencode_removed() {
                        return None;
                    }
                    let installed = agents
                        .accounts
                        .iter()
                        .find(|row| row.kind == "opencode")?
                        .installed;
                    return Some(Reading::Missing(Need {
                        account: Account {
                            name: name.clone(),
                            short_name: name,
                            ..account
                        },
                        side: Side::Engine,
                        first: if installed {
                            First::SignIn
                        } else {
                            First::Install
                        },
                        why: Why::Never,
                    }));
                }
            }
            found.map(|(_, credential)| credential)
        };
        let ended = self.ended_sign_ins().await.ok()?;
        if let Some(mark) = credential
            && ended.get(id).is_none_or(|prior| prior != &mark)
        {
            return Some(Reading::Ready(account, Some(mark)));
        }
        Some(Reading::Missing(Need {
            account,
            side: Side::Engine,
            first: if listed.is_some_and(|row| row.needs_key()) {
                First::Key
            } else {
                First::SignIn
            },
            why: if ended.contains_key(id) {
                Why::Ended
            } else {
                Why::Never
            },
        }))
    }

    pub async fn model_needs(&self, model: &Value) -> Option<Value> {
        self.needs_here(model, None).await
    }

    pub async fn needs_here(&self, model: &Value, session: Option<&str>) -> Option<Value> {
        let model = serde_json::from_value(model.clone()).ok()?;
        let Reading::Missing(need) = self.sign_in_reading(&model, session, false).await? else {
            return None;
        };
        Some(need.shown(false, None, None))
    }
}
