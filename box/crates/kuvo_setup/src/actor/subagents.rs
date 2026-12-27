//! The main computer owns the library; members keep its accepted copy for local turns.
use super::{Command, changes, Owner, Response, SetupHandle, computer_requests::ComputerRequest};
use crate::{
    Error, SharedKind,
    edits::Submitter,
    model::{Identity, Link, Role},
    storage::Files,
};
use kuvo_store::subagents;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

fn disk(error: std::io::Error) -> Error {
    Error::Installer(error.to_string())
}

pub const FEATURE: &str = kuvo_peers::setup_lists::SETUP_SUBAGENTS;
const KIND: SharedKind = SharedKind::SetupSubagents;

/// Names removed by the user are never restored by a computer's late migration.
#[derive(Default, Deserialize, Serialize)]
struct Library {
    agents: Map<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    retired: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    imported: BTreeSet<String>,
}

fn library(link: &Link) -> Result<Option<Library>, Error> {
    link.value(KIND)
        .map(|value| {
            serde_json::from_value(value.clone()).map_err(|_| Error::Invalid("subagent library"))
        })
        .transpose()
}

pub(super) fn revision(link: &Link) -> Option<(String, u64)> {
    let setup = link.setup().ok()?;
    let sequence = link
        .value(KIND)
        .and_then(|_| link.shared.get(&KIND))
        .map_or(0, |entry| entry.sequence);
    Some((setup.position.id.clone(), sequence))
}

pub(crate) fn mirror(files: &Files, link: &Link) -> Result<(), Error> {
    if let Some(library) = library(link)? {
        let agents = &library.agents;
        if subagents::read(files.root()).ok().flatten().as_ref() != Some(agents) {
            subagents::write(files.root(), agents).map_err(disk)?;
        }
        // The accepted signed copy, not a forwarded acknowledgement, is our
        // durable proof that the pending local migration reached the setup.
        if Identity::read(link).is_ok_and(|own| library.imported.contains(&own.public)) {
            files.remove(subagents::IMPORT)?;
        }
    }
    Ok(())
}

/// A computer that becomes standalone keeps its library for its own new setup,
/// or for a restored setup that only kept the local copy.
pub(super) fn prepare_scope(files: &Files, link: &Link) -> Result<(), Error> {
    if link.setup().is_ok_and(|setup| setup.role == Role::Primary)
        && link.value(KIND).is_none()
        && !files.path(subagents::IMPORT).is_file()
        && let Some(agents) = subagents::read(files.root()).map_err(disk)?
        && !agents.is_empty()
    {
        files.write(subagents::IMPORT, &agents)?;
    }
    Ok(())
}

/// That what's offered was brought along on joining (in the link): its person has it now, so it's never
/// an old copy of what was deleted in the setup before.
const BROUGHT: &str = "subagentsBrought";

/// A computer that joins another setup offers what it has to that one, once it's in it. Kept before
/// the link changes: the accepted library takes the place of the local copy then.
pub(crate) fn carry(files: &Files, link: &mut Link) -> Result<(), Error> {
    let mut agents = match library(link)? {
        Some(library) => library.agents,
        None => subagents::read(files.root()).map_err(disk)?.unwrap_or_default(),
    };
    for (name, entry) in files.read::<Map<String, Value>>(subagents::IMPORT)?.unwrap_or_default() {
        if !has(&agents, &name) {
            agents.insert(name, entry);
        }
    }
    if !agents.is_empty() {
        files.write(subagents::IMPORT, &agents)?;
        link.extra.insert(BROUGHT.into(), json!(true));
    }
    Ok(())
}

/// Adds what a computer offers: another one of a name the setup has comes under the next free name.
fn add(library: &mut Library, offered: Map<String, Value>, joined: bool) {
    for (name, entry) in offered {
        let retired = |name: &str| !joined && library.retired.contains(&name.to_lowercase());
        if retired(&name)
            || library.agents.iter().any(|(kept, same)| kept.to_lowercase() == name.to_lowercase() && *same == entry)
        {
            continue;
        }
        let free = std::iter::once(name.clone()).chain((2..).map(|n| format!("{name}-{n}")))
            .find(|name| !has(&library.agents, name) && !retired(name));
        library.agents.insert(free.expect("one of them is free"), entry);
    }
}

fn has(agents: &Map<String, Value>, name: &str) -> bool {
    agents.keys().any(|kept| kept.to_lowercase() == name.to_lowercase())
}

impl SetupHandle {
    pub async fn save_subagents(
        &self,
        before: Value,
        after: Value,
    ) -> Result<(), kuvo_server::Refusal> {
        use http::StatusCode;
        let answer = self.request(Command::Subagents { before, after }).await?;
        if answer.status != 200 {
            return Err(kuvo_server::Refusal::json(
                StatusCode::from_u16(answer.status).unwrap_or(StatusCode::CONFLICT),
                answer.value,
            ));
        }
        if let (Some(id), Some(sequence)) = (
            answer.value["setup"].as_str(),
            answer.value["sequence"].as_u64(),
        ) {
            let mut views = self.views.clone();
            let reached = tokio::time::timeout(
                std::time::Duration::from_secs(25),
                views.wait_for(|view| {
                    view.subagents_revision
                        .as_ref()
                        .is_none_or(|(scope, revision)| scope != id || *revision >= sequence)
                }),
            )
            .await;
            let current = reached.ok().and_then(Result::ok).ok_or_else(|| kuvo_server::Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE, "The main computer saved your subagents, but its copy hasn't reached this computer yet."
            ))?;
            if current
                .subagents_revision
                .as_ref()
                .is_none_or(|(scope, _)| scope != id)
            {
                return Err(kuvo_server::Refusal::new(
                    StatusCode::CONFLICT,
                    "The setup changed before your subagents reached this computer.",
                ));
            }
        }
        Ok(())
    }
}

impl Owner {
    pub(super) async fn seed_subagents(&mut self) -> Result<(), Error> {
        if let Some(mut agents) = subagents::read(self.files.root()).map_err(disk)? {
            if let Some(pending) = self.files.read::<Map<String, Value>>(subagents::IMPORT)? {
                for (name, entry) in pending {
                    if !agents
                        .keys()
                        .any(|kept| kept.to_lowercase() == name.to_lowercase())
                    {
                        agents.insert(name, entry);
                    }
                }
            }
            let library = Library {
                agents,
                imported: BTreeSet::from([self.own()?.public.clone()]),
                ..Library::default()
            };
            self.save(KIND, json!(library), None, None).await?;
        }
        Ok(())
    }

    /// Each computer's own definitions are offered exactly once. Another one of a name the main has
    /// comes under the next free name, and retired names reappear only where a computer brings them on
    /// joining.
    pub(super) async fn offer_subagent_import(&mut self) -> Result<(), Error> {
        let joined = self.link.extra.contains_key(BROUGHT);
        if !self.files.path(subagents::IMPORT).is_file() {
            if joined {
                let mut next = self.link.clone();
                next.extra.shift_remove(BROUGHT);
                self.commit(next).await?;
            }
            return Ok(());
        }
        if self.forwarding.importing_subagents() {
            return Ok(());
        }
        let Ok(setup) = self.link.setup() else {
            return Ok(());
        };
        let Some(agents) = self.files.read::<Map<String, Value>>(subagents::IMPORT)? else {
            return Ok(());
        };
        if setup.role == Role::Primary {
            if self.can_write().is_ok() {
                let who = self.own()?.public.clone();
                self.keep_subagent_import(&who, agents, joined).await?;
                mirror(&self.files, &self.link)?;
            }
        } else if kuvo_wire::keys::decode_exact::<32>(&setup.position.primary)
            .is_some_and(|key| self.knows_feature(&key, FEATURE))
        {
            let (reply, answer) = tokio::sync::oneshot::channel();
            // Keep the request alive through the ordinary forwarding retries.
            // Its accepted replica, not this response, clears the import file.
            tokio::spawn(async move {
                let _ = answer.await;
            });
            self.begin_computer_request(
                ComputerRequest::ImportSubagents { agents, joined },
                Submitter::Computer,
                reply,
            )
            .await?;
        }
        Ok(())
    }

    pub(super) async fn keep_subagent_import(
        &mut self,
        computer: &str,
        offered: Map<String, Value>,
        joined: bool,
    ) -> Result<Response, Error> {
        subagents::validate(&offered).map_err(disk)?;
        if self.link.value(KIND).is_none() {
            self.seed_subagents().await?;
        }
        let mut library = library(&self.link)?.ok_or(Error::Conflict)?;
        if library.imported.insert(computer.to_owned()) {
            add(&mut library, offered, joined);
            self.save(KIND, json!(library), None, None).await?;
        } else {
            self.publish(false).await?;
        }
        Ok(Response::ok(json!({})))
    }

    pub(super) async fn change_subagents(
        &mut self,
        before: Value,
        after: Value,
        seen: Option<u64>,
        reply: tokio::sync::oneshot::Sender<Result<Response, Error>>,
    ) {
        let answer = match self
            .link
            .setup()
            .map(|setup| (setup.role, setup.position.primary.clone()))
        {
            Ok((Role::Member, primary)) => {
                if kuvo_wire::keys::decode_exact::<32>(&primary)
                    .is_some_and(|key| self.lacks_feature(&key, FEATURE))
                {
                    let name = self.roster().ok()
                        .and_then(|roster| roster.boxes.into_iter().find(|peer| peer.key == primary))
                        .map(|peer| crate::names::of(&crate::names::chosen(&self.link), &peer))
                        .filter(|name| !name.is_empty());
                    let message = kuvo_peers::needs_newer_kuvo(
                        name.as_deref().unwrap_or("Your main computer"),
                        "change your subagents from here",
                    );
                    Ok(Response {
                        status: 409,
                        value: json!({"message":message}),
                    })
                } else {
                    let request = ComputerRequest::Subagents { before, after, seen };
                    if let Err(error) = self
                        .begin_computer_request(request, Submitter::Computer, reply)
                        .await
                    {
                        eprintln!("passing subagents to the main computer: {error}");
                    }
                    return;
                }
            }
            _ => self.keep_subagents(before, after, seen).await,
        };
        let _ = reply.send(answer);
    }

    /// (With `seen`, only in the place of that change of them: one added since and deleted again leaves
    /// the same list.)
    pub(super) async fn keep_subagents(
        &mut self,
        before: Value,
        after: Value,
        seen: Option<u64>,
    ) -> Result<Response, Error> {
        let agents = after.as_object().ok_or(Error::Invalid("subagents"))?;
        subagents::validate(agents).map_err(disk)?;
        let mut library = match library(&self.link)? {
            Some(library) => library,
            None => Library {
                agents: subagents::read(self.files.root())
                    .map_err(disk)?
                    .unwrap_or_default(),
                ..Library::default()
            },
        };
        if before.as_object() != Some(&library.agents) || changes::since(&self.link, KIND, seen) {
            return Ok(changes::outrun());
        }
        if self.link.setup().is_ok() {
            for name in library.agents.keys() {
                if !agents
                    .keys()
                    .any(|kept| kept.to_lowercase() == name.to_lowercase())
                {
                    library.retired.insert(name.to_lowercase());
                }
            }
            library.agents = agents.clone();
            let value = json!(library);
            if self.link.value(KIND) != Some(&value) {
                self.save(KIND, value, None, None).await?;
            } else {
                self.publish(false).await?;
            }
            mirror(&self.files, &self.link)?;
            if self.subagents_dirty {
                self.subagents_dirty = false;
                self.refresh();
            }
            let (setup, sequence) = revision(&self.link).ok_or(Error::Conflict)?;
            return Ok(Response::ok(json!({"setup":setup,"sequence":sequence})));
        } else {
            subagents::write(self.files.root(), agents).map_err(disk)?;
            // If this computer joins later, carry its current library, not the
            // original snapshot from before these edits.
            kuvo_store::files::write_secret(
                &self.files.path(subagents::IMPORT),
                &serde_json::to_vec(agents).map_err(|_| Error::Invalid("subagents"))?,
            )
            .map_err(disk)?;
        }
        Ok(Response::ok(json!({})))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_computer_brings_on_joining_is_never_taken_for_a_deleted_one() {
        let of = |names: &[(&str, &str)]| names.iter().map(|(name, says)| ((*name).to_owned(), json!({"description": says}))).collect::<Map<_, _>>();
        let library = || Library { agents: of(&[("reviewer", "anew")]), retired: ["reviewer", "packer"].map(str::to_owned).into(), ..Library::default() };
        let offered = of(&[("reviewer", "its own"), ("Packer", "its own"), ("tester", "its own")]);
        let mut joined = library();
        add(&mut joined, offered.clone(), true);
        assert_eq!(joined.agents, of(&[("reviewer", "anew"), ("reviewer-2", "its own"), ("Packer", "its own"), ("tester", "its own")]));
        // One that was in the setup all along, and says only now what it had before.
        let mut late = library();
        add(&mut late, offered, false);
        assert_eq!(late.agents, of(&[("reviewer", "anew"), ("tester", "its own")]));
    }
}
