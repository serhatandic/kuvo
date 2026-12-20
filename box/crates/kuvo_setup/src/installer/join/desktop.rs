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
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Action {
    Status,
    Request { code: String },
    Reset,
}

fn eligible(link: &Link) -> Result<(), Error> {
    check_change(link)?;
    check_standalone(link)?;
    // The live relay and custody client still own this identity. Replacing
    // only the link would leave them using the retired keys. On a Mac the
    // helper also owns the Keychain identity. Refuse before claiming a code.
    if let Some(key) = link.extra.get("departedKey")
        && key == &link.setup()?.position.primary
    {
        return Err(refused(
            "This computer was removed from a setup. It needs a new identity before it can join again. Kuvo can’t make one in the app.",
        ));
    }
    let roster = link.member_list()?;
    if roster.devices().next().is_some()
        || !roster.left.is_empty()
        || roster.extra.contains_key("computerHistory")
        || link.setup()?.extra.contains_key("conflict")
    {
        return Err(refused(
            "This computer already has a setup with other devices. It can’t join another setup.",
        ));
    }
    // Work::read carries labels, personalities and marketplace additions.
    // Never clear unrecognized documents or setup-owned work
    // which cannot travel in that envelope.
    if !link.shared.unknown.is_empty()
        || link.shared.known.iter().any(|(kind, entry)| match kind {
            SharedKind::SetupSubagents => !entry.value["agents"]
                .as_object()
                .is_some_and(|agents| agents.is_empty()),
            SharedKind::SetupInstructions => entry.value["text"] != "",
            _ => matches!(
                kind,
                SharedKind::OwnershipAssignments
                    | SharedKind::OwnershipRecovery
                    | SharedKind::SetupDeparture
                    | SharedKind::VaultCatalog
            ),
        })
    {
        return Err(refused(
            "This computer has setup data that can’t move with a code. Its setup will stay as it is.",
        ));
    }
    if link
        .installer_invites
        .values()
        .any(|invite| invite.live(lease::wall()))
    {
        return Err(refused(
            "This computer has a setup code in use. Wait for it to expire before joining.",
        ));
    }
    Ok(())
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
        if local_claim(link)?.is_some() || link.extra.contains_key("joinWork") {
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
        let (tx, rx) = watch::channel(json!({"state":"requesting"}));
        self.current = Some(rx);
        let setup = setup.clone();
        tokio::spawn(async move {
            let result = tokio::select! {
                _ = tx.closed() => return,
                result = short::request(code,&name,identity.key,Some(&tx)) => result,
            };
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
            check_join(files, link, code, &id, held.as_ref(), None)?;
        }
        let claim = match self.step {
            Step::Reserve(reply) => {
                if held.is_some() || link.extra.contains_key("joinWork") {
                    return Err(Error::Conflict);
                }
                let work = carried::Work::read(files, link)?.ok_or(Error::Conflict)?;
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
                link.extra.shift_remove("joinWork");
                return Ok(());
            }
            Step::Adopt(accepted) => {
                let mut claim = held
                    .take()
                    .filter(|c| c.invite == id && !c.adopted)
                    .ok_or(Error::Conflict)?;
                // Work may have changed while the main was deciding membership.
                let work = carried::Work::read(files, link)?.ok_or(Error::Conflict)?;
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
                    || work.previous != own.public
                    || work.setup != self.origin.id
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
            link.put(
                &own,
                SharedKind::SetupInstructions,
                json!({"text":"Keep these instructions."}),
                None,
                None,
            )
            .unwrap();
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
