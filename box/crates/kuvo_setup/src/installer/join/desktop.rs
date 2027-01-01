//! The setup owner serializes local changes. The same short-code and
//! enrollment exchanges as the installer run outside it, independent of any
//! window. No private invitation or reader crosses the app boundary.
use super::*;
use crate::{
    SetupHandle,
    actor::Command,
    installer::{carried, short},
};
use tokio::sync::{oneshot, watch};

#[derive(Default)]
pub(crate) struct Desktop {
    current: Option<watch::Receiver<Value>>,
    withdraw: Option<oneshot::Sender<()>>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Action {
    Status,
    Request { code: String },
    Reset,
    Withdraw,
}

pub(crate) fn unmovable() -> Error {
    refused(
        "This computer has setup data that can’t move with a code. Its setup will stay as it is. Add the other computer to this one instead.",
    )
}

fn eligible(link: &Link) -> Result<(), Error> {
    check_change(link)?;
    check_standalone(link)?;
    // (Computers it had once don't keep it here, nor the apps it let in: those ask again by themselves.
    // Only a removal nobody else can tell its computer does, for the moment until the relay has it.)
    if let Some(name) = crate::actor::removal_untold(link) {
        return Err(refused(&format!(
            "Kuvo is still telling {name} that you removed it. Try again in a moment.",
        )));
    }
    // Work::read carries labels, personalities and marketplace additions. Subagents, instructions and
    // what's in the Vault come once it's a member (`subagents::carry`, `instructions::carry`,
    // `vault_catalog::note_led`). What computers it had once left in its setup ends with it.
    // Never clear unrecognized documents.
    if !link.shared.unknown.is_empty() {
        return Err(refused(
            "This computer’s setup has data from a newer Kuvo. Update Kuvo on this computer, then try again.",
        ));
    }
    if link.setup()?.extra.contains_key("conflict") || link.shared.contains_key(&SharedKind::SetupDeparture) {
        return Err(unmovable());
    }
    // (A code nobody has used changed nothing here, and ends with this setup: whoever types it later
    // is refused. Add a Computer makes one as it opens. One whose computer joined and was removed since
    // is done.)
    let left = link.member_list()?.left;
    if link.installer_invites.values().any(|invite| {
        (invite.claim.as_ref().is_some_and(|claim| !left.contains(&claim.key)) || invite.extra.contains_key("merge"))
            && invite.live(lease::wall())
    }) {
        return Err(refused(
            "Another computer is joining this one now. Once it’s done, try again.",
        ));
    }
    Ok(())
}

// A released computer can retry after a denial or restart. Keep the
// original work origin across rotation so session links and the former
// primary bot still name the setup and computer that owned them.
pub(crate) fn returning(link: &Link) -> bool {
    let Some(previous) = link.extra.get("departedKey").and_then(Value::as_str) else {
        return false;
    };
    !link.extra.contains_key("codeIdentity")
        && link
            .extra
            .get("keyNow")
            .and_then(Value::as_str)
            .is_some_and(|key| key != previous)
        && link
            .extra
            .get("joinWork")
            .is_some_and(|work| work["previous"] == previous)
}

fn current_work(files: &Files, link: &Link) -> Result<carried::Work, Error> {
    let mut work = carried::Work::read(files, link)?.ok_or(Error::Conflict)?;
    if returning(link) {
        let kept =
            serde_json::from_value(link.extra["joinWork"].clone()).map_err(|_| Error::Conflict)?;
        work.keep_origin(kept);
    }
    Ok(work)
}

pub(crate) async fn renewed(
    files: &Files,
    before: &Link,
    kind: ComputerKind,
    origin: &Position,
) -> Result<(Link, Identity), Error> {
    eligible(before)?;
    let old = Identity::read(before)?;
    if &before.setup()?.position != origin
        || before.extra.get("departedKey") != Some(&json!(old.public))
        || local_claim(before)?.is_some()
        || before.extra.contains_key("joinWork")
    {
        return Err(Error::Conflict);
    }
    let mut next = before.clone();
    next.extra
        .insert("joinWork".into(), json!(current_work(files, before)?));
    match kind {
        ComputerKind::Machine => fresh_keys(&mut next, None)?,
        ComputerKind::Mac => crate::mac_host::stage(files, &mut next, &old.public).await?,
    }
    let own = Identity::read(&next)?;
    if own.public == old.public || own.sign == old.sign || own.secret == old.secret {
        return Err(Error::Conflict);
    }
    renew_standalone(files, &mut next, kind, None)?;
    eligible(&next)?;
    Ok((next, own))
}

fn blocked(error: Error) -> Value {
    let message = match error {
        Error::Installer(message) => message,
        _ => "Kuvo couldn’t confirm that this computer can join. Check Computers and try again."
            .into(),
    };
    json!({"state":"blocked","message":message})
}

impl Desktop {
    pub(crate) fn act(
        &mut self,
        action: Action,
        setup: &SetupHandle,
        link: &Link,
        name: &str,
    ) -> Result<Value, Error> {
        // Only the short-code exchange accepts withdrawal. Once approval
        // wins this race, let enrollment finish, even across a disconnect.
        if matches!(action, Action::Withdraw)
            && self
                .withdraw
                .take()
                .is_some_and(|stop| stop.send(()).is_ok())
        {
            self.current = None;
        }
        if let Some(rx) = &self.current {
            let status = rx.borrow().clone();
            if rx.has_changed().is_ok() {
                return Ok(status);
            }
            // A dismissed or failed request must not shadow eligibility on
            // the next visit. Never replay a previous setup’s success.
            if matches!(action, Action::Status)
                && (status["state"] != "joined" || link.setup()?.role == Role::Member)
            {
                if matches!(status["state"].as_str(), Some("blocked" | "offline")) {
                    self.current = None;
                }
                return Ok(status);
            }
            self.current = None;
        }
        if let Err(error) = eligible(link) {
            return Ok(blocked(error));
        }
        if local_claim(link)?.is_some() || (link.extra.contains_key("joinWork") && !returning(link))
        {
            return Ok(blocked(refused(IN_USE)));
        }
        let identity = Identity::read(link)?;
        let name = link.name.as_deref().unwrap_or(name).to_owned();
        let Action::Request { code } = action else {
            return Ok(json!({"state":"ready","name":name}));
        };
        let Some(code) = short::desktop_code(&code) else {
            return Ok(json!({"state":"invalid","name":name}));
        };
        let scope = link.setup()?.position.clone();
        let rejoining =
            returning(link) || link.extra.get("departedKey") == Some(&json!(identity.public));
        let (tx, rx) = watch::channel(json!({"state":"requesting"}));
        let (stop, mut withdrawn) = oneshot::channel();
        self.withdraw = Some(stop);
        self.current = Some(rx);
        let setup = setup.clone();
        tokio::spawn(async move {
            let (scope, identity) = if rejoining {
                let (reply, ready) = oneshot::channel();
                if let Err(error) = setup
                    .request_command(Command::RenewDesktop(scope, reply))
                    .await
                {
                    tx.send_replace(blocked(error));
                    return;
                }
                let Ok(current) = ready.await else {
                    tx.send_replace(blocked(Error::Conflict));
                    return;
                };
                current
            } else {
                (scope, identity)
            };
            if tx.is_closed() {
                return;
            }
            let result =
                short::request(code, &name, identity.key, Some((&tx, &mut withdrawn))).await;
            if result.is_ok() {
                withdrawn.close();
                if withdrawn.try_recv().is_ok() {
                    return;
                }
            }
            let answer = match result {
                Err(error) => short::failure(&error),
                Ok(answer) => {
                    tx.send_replace(json!({"state":"approved","name":name}));
                    enroll(&setup, scope, identity, answer.invite, name, &tx)
                        .await
                        .unwrap_or_else(blocked)
                }
            };
            tx.send_replace(answer);
        });
        Ok(json!({"state":"requesting"}))
    }
}

// The applicant must still own exactly the standalone setup that made the
// request. Recheck when reserving and again before taking the signed roster.
pub(crate) struct Change {
    origin: Position,
    key: String,
    code: std::sync::Arc<Code>,
    step: Step,
}

enum Step {
    Reserve(oneshot::Sender<(Applicant, relay::Relay, String)>),
    Release,
    Adopt(Accepted),
    Activate(carried::JoinedWork),
}

impl Change {
    pub(crate) fn apply(
        self,
        files: &Files,
        link: &mut Link,
        kind: ComputerKind,
    ) -> Result<(), Error> {
        let own = Identity::read(link)?;
        let code = &self.code;
        let id = hash(&code.token);
        if own.public != self.key || link.relay.as_ref() != Some(&code.relay) {
            return Err(Error::Conflict);
        }
        let mut held = local_claim(link)?;
        let position = &link.setup()?.position;
        if matches!(self.step, Step::Reserve(_) | Step::Adopt(_)) {
            if position != &self.origin {
                return Err(Error::Conflict);
            }
            eligible(link)?;
            check_join(files, link, code, &id, held.as_ref())?;
        }
        let claim = match self.step {
            Step::Reserve(reply) => {
                if held.is_some() || (link.extra.contains_key("joinWork") && !returning(link)) {
                    return Err(Error::Conflict);
                }
                let work = current_work(files, link)?;
                link.extra.insert("joinWork".into(), json!(work));
                let claim = new_claim(code, &id, &own, true)?;
                let commitment = hash(&claim.recovery.as_ref().ok_or(Error::Conflict)?.secret);
                let name = link.name.clone().ok_or(Error::Conflict)?;
                let (relay, given) = applicant(link, &own, kind, code, name)?;
                reply
                    .send((given, relay, commitment))
                    .map_err(|_| Error::Conflict)?;
                claim
            }
            Step::Release => {
                // Only release this exact unadopted reservation. A response
                // can be lost after the main provisionally accepted us, so
                // keep the recovery receipt just as the installer does.
                let claim = held
                    .filter(|c| c.setup == code.setup && c.invite == id && !c.adopted)
                    .ok_or(Error::Conflict)?;
                if let Some(receipt) = claim.cancellation() {
                    link.extra
                        .entry("installerCancellations")
                        .or_insert_with(|| json!([]))
                        .as_array_mut()
                        .ok_or(Error::Conflict)?
                        .push(json!(receipt));
                }
                link.extra.shift_remove("installerClaim");
                if !returning(link) {
                    link.extra.shift_remove("joinWork");
                }
                return Ok(());
            }
            Step::Adopt(accepted) => {
                let mut claim = held
                    .take()
                    .filter(|c| c.invite == id && !c.adopted)
                    .ok_or(Error::Conflict)?;
                // Work may have changed while the main was deciding membership.
                let work = current_work(files, link)?;
                if link.extra.get("joinWork") != Some(&json!(work)) || !accepted.activation {
                    return Err(Error::Conflict);
                }
                accept(files, link, &own, code, accepted, &mut claim)?;
                claim
            }
            Step::Activate(work) => {
                let mut claim = held
                    .take()
                    .filter(|c| c.invite == id && c.adopted && c.activation_pending)
                    .ok_or(Error::Conflict)?;
                if position.id != code.setup
                    || position.primary != code.primary
                    || !link.extra.get("joinWork").is_some_and(|saved| {
                        saved["previous"] == work.previous && saved["setup"] == work.setup
                    })
                {
                    return Err(Error::Conflict);
                }
                carried::map_bots(files, &work, &own.public)?;
                link.extra.shift_remove("joinWork");
                claim.activation_pending = false;
                claim.portable_activation = false;
                claim
            }
        };
        link.extra.insert("installerClaim".into(), json!(claim));
        Ok(())
    }
}

async fn enroll(
    setup: &SetupHandle,
    origin: Position,
    identity: Identity,
    invite: String,
    name: String,
    progress: &watch::Sender<Value>,
) -> Result<Value, Error> {
    let (code, primary) = read_join_code(&invite)?;
    let code = std::sync::Arc::new(code);
    let change = |step| {
        Command::JoinChange(Box::new(Change {
            origin: origin.clone(),
            key: identity.public.clone(),
            code: code.clone(),
            step,
        }))
    };
    let (tx, rx) = oneshot::channel();
    setup.request_command(change(Step::Reserve(tx))).await?;
    // Only the interval between these two durable owner commits can
    // leave a standalone computer fenced. All errors here take the same
    // release path. Activation after adoption must never roll back a join.
    let provisional = async {
        let (mut given, mut relay, commitment) = rx.await.map_err(|_| Error::Conflict)?;
        let accepted = exchange(&mut relay, &primary, &mut given, Exchange::Enroll, |_| {
            Ok(Some(commitment.clone()))
        })
        .await?
        .ok_or(Error::Conflict)?;
        let portable = accepted.portable;
        setup.request_command(change(Step::Adopt(accepted))).await?;
        Ok::<_, Error>((given, relay, portable))
    }
    .await;
    let (mut given, mut relay, portable) = match provisional {
        Ok(accepted) => accepted,
        Err(problem) => {
            setup.request_command(change(Step::Release)).await?;
            if matches!(&problem, Error::Installer(message) if [RETRY,OFFLINE].contains(&message.as_str()))
            {
                return Ok(json!({"state":"offline"}));
            }
            return Err(problem);
        }
    };
    let deadline = tokio::time::Instant::now() + Duration::from_millis(CLAIM_LIFETIME);
    loop {
        let result = exchange(
            &mut relay,
            &primary,
            &mut given,
            Exchange::Activate { portable },
            |_| Ok(None),
        )
        .await;
        match result {
            Err(Error::Installer(message)) if [RETRY, OFFLINE].contains(&message.as_str()) => {
                progress.send_replace(json!({"state":"offline"}));
                if tokio::time::Instant::now() >= deadline {
                    return Ok(json!({"state":"offline"}));
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(error) => return Err(error),
            Ok(Some(_)) => return Err(Error::Conflict),
            Ok(None) => {
                let work = given.joined.take().ok_or(Error::Conflict)?;
                setup.request_command(change(Step::Activate(work))).await?;
                let view = &setup.views.borrow().setup;
                if view["setup"] != code.setup || view["you"]["key"] != identity.public {
                    return Err(Error::Conflict);
                }
                return Ok(json!({"state":"joined","name":name,"primary":view["primary"]["name"]}));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::installer::Invitation;

    #[test]
    fn desktop_join_keeps_the_resident_identity_and_refuses_uncarried_work() {
        for kind in [ComputerKind::Machine, ComputerKind::Mac] {
            let root = tempfile::tempdir().unwrap();
            let files = Files::new(root.path().to_owned());
            let mut link = Link::default();
            link.key = Some(encode(&random::<32>().unwrap()));
            link.sign = Some(encode(&random::<32>().unwrap()));
            link.secret = Some(encode(&random::<32>().unwrap()));
            link.name = Some("Workshop".into());
            let own = Identity::read(&link).unwrap();
            bootstrap(&files, &mut link, &own, kind).unwrap();
            eligible(&link).unwrap();
            let position = link.setup().unwrap().position.clone();
            // A code made here doesn't keep this computer from joining, until somebody uses it.
            let mut code = Invitation {
                setup: position.id.clone(),
                epoch: position.epoch,
                expires: lease::wall() + 60_000,
                actor: None,
                claim: None,
                approved: None,
                extra: Default::default(),
            };
            link.installer_invites.insert("code".into(), code.clone());
            eligible(&link).unwrap();
            code.extra.insert("merge".into(), json!({}));
            link.installer_invites.insert("code".into(), code);
            assert!(eligible(&link).is_err());
            link.installer_invites.clear();
            link.put(&own, SharedKind::SetupSubagents, json!({"agents": {"reviewer": {"mode": "subagent"}}}), None, None).unwrap();
            eligible(&link).unwrap();
            for kind in [SharedKind::OwnershipRecovery, SharedKind::OwnershipAssignments, SharedKind::VaultList] {
                link.put(&own, kind, json!({}), None, None).unwrap();
                eligible(&link).unwrap();
            }
            link.put(
                &own,
                SharedKind::SetupInstructions,
                json!({"text":"Keep these instructions."}),
                None,
                None,
            )
            .unwrap();
            eligible(&link).unwrap();
            link.put(&own, SharedKind::SetupDeparture, json!({}), None, None).unwrap();
            assert!(eligible(&link).is_err());
            assert_eq!(link.setup().unwrap().position, position);
            assert_eq!(
                link.value(SharedKind::SetupInstructions).unwrap()["text"],
                "Keep these instructions."
            );
            assert_eq!(Identity::read(&link).unwrap().public, own.public);
        }
    }
}
