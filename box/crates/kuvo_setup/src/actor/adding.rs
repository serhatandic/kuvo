use kuvo_wire::{
    documents::{self, Kind},
    keys::{Address, Host, address_of, decode_exact, encode},
};
use serde_json::{Value, json};

use super::{Owner, Response, lease};
use crate::{
    Error, document,
    edits::Submitter,
    installer::{
        self, Applicant, Approval, CLAIM_LIFETIME, Cancellation, Claim, Device, INVITE_LIFETIME, Invitation,
        hash, relay_url,
    },
    model::{Membership, Peer, Role, SharedKind, Status, safe_token},
    seed::source::Consent,
};

// A delivery receipt can be lost and its destination permanently removed.
// An admission, unlike a receipt, survives both events in the signed history.
pub(super) fn spent(roster: &Membership, place: &str, key: &str) -> bool {
    roster.extra.get("computerHistory").and_then(|history| history["slots"].as_array())
        .is_some_and(|slots| slots.iter().any(|slot| {
            slot["rental"] == place && slot["key"] != key && slot["unactivated"] != true
        }))
}

impl Owner {
    /// What Add a Computer opens with: whether this computer can add another, and else why. `hosts`
    /// and `tries` are always empty: a released box and app don't read an answer without them.
    pub(super) fn add_page(&self) -> Response {
        let why = match self.add_admission() {
            Ok(allowed) if allowed.status == 200 => Value::Null,
            Ok(refused) => refused.value["message"].clone(),
            Err(error) => json!(error.to_string()),
        };
        Response::ok(crate::routes::add_page(why))
    }

    pub(super) fn add_admission(&self) -> Result<Response, Error> {
        let Some(setup) = self.link.setup().ok() else {
            return Ok(refused(
                409,
                "This computer can add members once its setup is ready.",
            ));
        };
        if setup.role != Role::Primary {
            let main = self
                .roster()?
                .boxes
                .into_iter()
                .find(|peer| peer.key == setup.position.primary);
            let name = main
                .as_ref()
                .map(|peer| peer.name.as_str())
                .unwrap_or("your main computer");
            return Ok(Response {
                status: 409,
                value: json!({"message": format!("Add computers on {name}, your main computer."), "primary": setup.position.primary}),
            });
        }
        self.can_write()?;
        if self.link.relay.is_none() {
            return Ok(refused(
                503,
                "This computer isn’t linked to your other computers yet, so it can’t add one.",
            ));
        }
        Ok(Response::ok(json!({})))
    }

    pub(super) async fn cancel_installer(
        &mut self,
        receipt: Cancellation,
    ) -> Result<Response, Error> {
        const SAVE_FAILED: &str = "The main computer could not save this cancellation. Check its connection to Kuvo’s relay, then retry the receipt.";
        let Ok(setup) = self.link.setup() else {
            return Ok(refused(
                409,
                "Run this command on the current main computer of the setup that issued the code.",
            ));
        };
        let position = setup.position.clone();
        if setup.role != Role::Primary || position.id != receipt.setup {
            return Ok(refused(
                409,
                "Run this command on the current main computer of the setup that issued the code.",
            ));
        }
        let mut roster = self.roster()?;
        if roster.left.contains(&receipt.key)
            && self.link.shared_outcomes.iter().any(|(id, outcome)| {
                let Some(outcome) = outcome.known() else { return false };
                outcome.kind == SharedKind::MembershipAndAccess
                    && outcome.status == Status::Committed
                    && *id == receipt.operation(outcome.epoch)
            })
        {
            return Ok(Response::ok(
                json!({"message": "The provisional installer entry was already retired."}),
            ));
        }
        let recoveries = installer::recoveries(&self.link, &roster);
        let entry = recoveries.get(&receipt.key);
        if entry.is_none_or(|entry| {
            entry["invite"] != receipt.invite || entry["commitment"] != hash(&receipt.secret)
        }) {
            return Ok(refused(
                409,
                "The accepted roster has no matching installer recovery entry. No computer was retired.",
            ));
        }
        if self.can_write().is_err()
            || position.primary == receipt.key
            || roster
                .extra
                .get("wipePreparations")
                .and_then(|rows| rows.get(&receipt.key))
                .is_some()
            || self
                .link
                .installer_invites
                .get(&receipt.invite)
                .is_some_and(|invite| {
                    ["activated", "credentialsCompleted"]
                        .iter()
                        .any(|flag| invite.extra.get(*flag) == Some(&Value::Bool(true)))
                })
        {
            return Ok(refused(409, SAVE_FAILED));
        }
        let Some(index) = roster.boxes.iter().position(|peer| peer.key == receipt.key) else {
            return Ok(refused(409, SAVE_FAILED));
        };
        let mut next = self.link.clone();
        installer::retire_recovery(&mut next, &mut roster, &receipt.key)?;
        let peer = roster.boxes.remove(index);
        super::removal::retire_computer(&mut roster, &position.id, &peer, &position.primary)?;
        if let Some(invite) = next.installer_invites.get_mut(&receipt.invite)
            && invite
                .claim
                .as_ref()
                .is_some_and(|claim| claim.matches(&peer))
        {
            invite.extra.insert("cancelled".into(), json!(true));
            invite.extra.shift_remove("credentialSeed");
            invite.extra.shift_remove("credentialSelectionDigest");
        }
        let write = next.put(
            self.own()?,
            SharedKind::MembershipAndAccess,
            serde_json::to_value(roster).expect("roster serializes"),
            None,
            Some(receipt.operation(position.epoch)),
        );
        if write.is_err() || self.commit(next).await.is_err() {
            return Ok(refused(409, SAVE_FAILED));
        }
        if let Err(error) = self.publish(false).await {
            eprintln!("publishing installer cancellation: {error}");
        }
        Ok(Response::ok(
            json!({"message": "The provisional installer entry was retired."}),
        ))
    }

    /// Doubles from before the main computer kept names apart are numbered once; with none there's
    /// nothing to save or send.
    pub(super) async fn number_doubles(&mut self) -> Result<(), Error> {
        if !self.link.setup().is_ok_and(|setup| setup.role == Role::Primary) || self.can_write().is_err() {
            return Ok(());
        }
        let own = self.own()?.public.clone();
        let mut roster = self.roster()?;
        let mut names = crate::names::chosen(&self.link);
        let before = names.len();
        if !crate::names::number_doubles(&mut roster, &mut names, &own, None) {
            return Ok(());
        }
        let mut next = self.link.clone();
        if names.len() != before {
            next.put(self.own()?, SharedKind::SetupNames, Value::Object(names), None, None)?;
        }
        next.put(self.own()?, SharedKind::MembershipAndAccess, serde_json::to_value(roster).expect("roster serializes"), None, None)?;
        self.commit(next).await?;
        self.publish(false).await
    }

    pub(super) async fn rename_computer(
        &mut self,
        key: String,
        name: String,
        by: Submitter,
    ) -> Result<Response, Error> {
        if !by.current(&self.link) {
            return Ok(refused(403, "The submitting device no longer has access."));
        }
        if !self.roster()?.boxes.iter().any(|peer| peer.key == key) {
            return Ok(refused(404, "That isn't one of your computers."));
        }
        let Some(name) = crate::routes::given_name(&name) else {
            return Ok(refused(400, "Give it a name of up to 100 characters."));
        };
        if let Some(taken) = crate::names::in_use(&self.link, &key, &name, &Default::default()) {
            return Ok(refused(409, &taken));
        }
        let mut names = crate::names::chosen(&self.link);
        names.insert(key, json!(name));
        let receipt = self
            .save(SharedKind::SetupNames, Value::Object(names), None, None)
            .await?;
        Ok(Response::ok(super::with_receipt(
            json!({"name": name}),
            receipt,
        )))
    }

    // Older images could start the resident after sending activation
    // without waiting for its reply. A fresh authenticated announcement
    // from that very member proves it got the roster. A broker heartbeat,
    // an installer packet and a directory loaded from disk do not.
    pub(super) async fn finish_started_rentals(&mut self) -> Result<(), Error> {
        let Some(rows) = self.link.value(SharedKind::OwnershipRecovery)
            .and_then(|value| value.get("installer recovery")).and_then(Value::as_object)
            .filter(|rows| !rows.is_empty()) else { return Ok(()) };
        let Some(peers) = self.handle.heard.get() else { return Ok(()) };
        let view = peers.view();
        let started = |key: &str| view.confirmed_announcement(key)
            .is_some_and(|said| said.supports(kuvo_peers::manage::RENTAL_GUEST_FEATURE));
        if !rows.iter().any(|(key, row)| row["rental"] != true && started(key))
            || self.can_write().is_err() { return Ok(()); }

        let mut roster = self.roster()?;
        let Some(slots) = roster.extra.get("computerHistory").and_then(|history| history["slots"].as_array())
            else { return Ok(()) };
        let mut recoveries = installer::recoveries(&self.link, &roster);
        let mut activated = Vec::new();
        for slot in slots {
            let Some(key) = slot["key"].as_str() else { continue };
            if slot["rental"].is_string() && started(key)
                && recoveries.get(key).is_some_and(|entry| entry["rental"] != true)
                && let Some(entry) = recoveries.shift_remove(key)
            {
                activated.push(entry["invite"].as_str().ok_or(Error::Conflict)?.to_owned());
            }
        }
        if activated.is_empty() { return Ok(()); }
        let mut next = self.link.clone();
        for id in activated {
            // A successor can have the signed recovery without the invitation.
            if next.installer_invites.contains_key(&id) { invite_activated(&mut next, &id)?; }
        }
        installer::keep_recoveries(&mut next, &mut roster, recoveries)?;
        next.put(self.own()?, SharedKind::MembershipAndAccess,
            serde_json::to_value(roster).expect("membership serializes"), None, None)?;
        self.commit(next).await?;
        self.publish(false).await
    }

    /// Serialized with receive_installer. Even a confirmed request already
    /// in the mailbox must find its approval here before it can join.
    pub(super) async fn cancel_rental_offer(&mut self, key: &str, unbound: bool) -> Result<Response, Error> {
        self.can_write()?;
        // The guest could have announced itself before we held the lease.
        self.finish_started_rentals().await?;
        let mut roster = self.roster()?;
        let mut next = self.link.clone();
        let mut retired = false;
        if let Some(at) = roster.boxes.iter().position(|peer| peer.key == key) {
            // Activation removes this commitment in its membership commit.
            // An older installer can start without the final acknowledgement,
            // so even its open recovery is insufficient evidence.
            let position = self.link.setup()?.position.clone();
            if unbound || position.primary == key || installer::recoveries(&next, &roster)
                .get(key).is_none_or(|entry| entry["rental"] != true)
                || roster.extra.get("wipePreparations").is_some_and(|rows| rows.get(key).is_some())
            {
                return Ok(Response::ok(json!({"cancelled": false})));
            }
            installer::retire_recovery(&mut next, &mut roster, key)?;
            let peer = roster.boxes.remove(at);
            super::removal::retire_computer(&mut roster, &position.id, &peer, &position.primary)?;
            roster.end_unvouched();
            next.put(self.own()?, SharedKind::MembershipAndAccess,
                serde_json::to_value(roster).expect("membership serializes"), None, None)?;
            retired = true;
        } else if roster.left.iter().any(|left| left == key) {
            let unused = roster.extra.get("computerHistory").and_then(|history| history["slots"].as_array())
                .is_some_and(|slots| slots.iter().any(|slot| slot["key"] == key && slot["unactivated"] == true));
            return Ok(Response::ok(json!({"cancelled": unused})));
        }
        // Keep the ordinary cancellation record through expiry. Forgetting
        // the hash now would let a delayed repeat of the offer restore it.
        let mut changed = false;
        for invite in next.installer_invites.values_mut() {
            // With a lost ledger there is no local binding for this key.
            // Leave ordinary Add a Computer approvals alone.
            let matches = match &invite.approved {
                Some(Approval::Rental { key: approved, .. }) => approved == key,
                Some(Approval::Key(approved)) => !unbound && approved == key,
                None => false,
            };
            if matches && invite.extra.get("cancelled") != Some(&Value::Bool(true))
            {
                invite.extra.insert("cancelled".into(), json!(true));
                invite.extra.shift_remove("credentialSeed");
                invite.extra.shift_remove("credentialSelectionDigest");
                changed = true;
            }
        }
        if changed || retired { self.commit(next).await?; }
        if retired { self.publish(false).await?; }
        Ok(Response::ok(json!({"cancelled": true})))
    }

    pub(super) async fn issue_installer_offer(
        &mut self,
        id: String,
        credentials: Consent,
        approval: Option<Approval>,
        submitter: Submitter,
    ) -> Result<Response, Error> {
        if !safe_token(&id, 43, 43) {
            return Ok(refused(400, "Send the installer invitation hash."));
        }
        let Some(setup) = self
            .link
            .setup()
            .ok()
            .filter(|setup| setup.role == Role::Primary)
        else {
            return Ok(refused(
                409,
                "Only the main computer can issue an installer code.",
            ));
        };
        let position = setup.position.clone();
        // A sole computer may issue a code while offline. The claim needs the relay lease.
        if !self.lease.holds(&self.link) {
            let _ = self.tick_for_add().await;
        }
        self.can_write()?;
        let actor = match submitter {
            Submitter::Computer => None,
            Submitter::Paired { key, pairing } => {
                let device = Device { key, pairing };
                if !self.installer_device(&device) {
                    return Ok(refused(403, "Pair this device before adding a computer."));
                }
                Some(device)
            }
        };
        let Some(relay) = self.link.relay.as_ref().filter(|url| relay_url(url, true)) else {
            return Ok(refused(503, "This computer can't reach your relay yet."));
        };
        let own = self.own()?;
        let now = lease::wall();
        let prior = self.link.installer_invites.get(&id);
        if let Some(Approval::Rental { key, place }) = &approval {
            let roster = self.roster()?;
            if roster.left.contains(key) || spent(&roster, place, key) {
                return Ok(refused(409, "This sandbox invitation has already been used."));
            }
        }
        let requested = credentials.digest();
        if let Some(prior) = prior
            && (prior.setup != position.id
                || prior.epoch != position.epoch
                || !prior.live(now)
                || prior.actor != actor
                || prior
                    .extra
                    .get("credentialSelectionDigest")
                    .and_then(Value::as_str)
                    != requested
                || prior.extra.get("credentialsCompleted") == Some(&Value::Bool(true))
                || prior.extra.get("cancelled") == Some(&Value::Bool(true))
                || prior.extra.contains_key("merge"))
        {
            return Ok(refused(
                409,
                "This installer invitation is no longer available.",
            ));
        }
        let expiry = prior.map_or(now + INVITE_LIFETIME, |prior| prior.expires);
        let answer = Response {
            status: 201,
            value: json!({
                "expires": expiry, "setup": position.id, "relay": relay,
                "primary": own.public, "address": encode(&address_of(&own.secret)),
            }),
        };
        if let Some(prior) = prior {
            match (&prior.approved, approval) {
                (Some(known), Some(asked)) if *known != asked => {
                    return Ok(refused(
                        409,
                        "This code was approved for another computer. Get a new one in Add a Computer.",
                    ));
                }
                (None, Some(asked)) => {
                    let mut next = self.link.clone();
                    next.installer_invites.get_mut(&id).ok_or(Error::Conflict)?.approved = Some(asked);
                    self.commit(next).await?;
                }
                _ => {}
            }
            return Ok(answer);
        }
        if matches!(credentials, Consent::Kept(_)) {
            return Ok(refused(
                409,
                "This installer invitation is no longer available.",
            ));
        }
        let mut next = self.link.clone();
        next.installer_invites.retain(|_, entry| entry.live(now));
        if next.installer_invites.len() >= 32 {
            return Ok(refused(
                409,
                "There are too many installers waiting to join. Use an existing code or wait for it to expire.",
            ));
        }
        let mut fields = serde_json::Map::new();
        if let Consent::Selected(chosen) = credentials {
            let sealed = installer::credentials::seal(&chosen.seed, &own.key, &id)?;
            fields.insert("credentialSeed".into(), json!(sealed));
            fields.insert("credentialSelectionDigest".into(), json!(chosen.digest));
        }
        next.installer_invites.insert(
            id,
            Invitation {
                setup: position.id,
                epoch: position.epoch,
                expires: expiry,
                actor,
                claim: None,
                approved: approval,
                extra: fields,
            },
        );
        self.commit(next).await?;
        Ok(answer)
    }

    fn installer_device(&self, device: &Device) -> bool {
        !self.link.devices_disabled
            && self
                .identity
                .as_ref()
                .zip(self.roster().ok())
                .is_some_and(|(own, roster)| {
                    decode_exact::<32>(&device.key).is_some_and(|key| {
                        self.link
                            .grants(&roster, &own.public)
                            .get(&key)
                            .is_some_and(|grant| grant.id == device.pairing)
                    })
                })
    }

    pub(super) async fn receive_installer(
        &mut self,
        from: Address,
        key: [u8; 32],
        payload: &[u8],
    ) -> Result<(), Error> {
        let Ok(given) = serde_json::from_slice::<Applicant>(payload) else {
            return Ok(());
        };
        if !safe_token(&given.token, 32, 32)
            || !safe_token(&given.nonce, 32, 32)
            || decode_exact::<32>(&given.sign).is_none()
            || decode_exact::<16>(&given.address).is_none()
            || given.name.encode_utf16().count() > 100
            || given.merging
            || (given.credential_ack && given.activation_ack)
            || (given.cancel && (given.credential_ack || given.activation_ack))
        {
            return Ok(());
        }
        let id = hash(&given.token);
        let Some(invite) = self.link.installer_invites.get(&id).cloned() else {
            return Ok(());
        };
        if invite.extra.contains_key("merge") {
            return Ok(());
        }
        let name = crate::preferences::short_name(&given.name, 100);
        let peer = Peer {
            key: encode(&key),
            sign: Some(given.sign.clone()),
            address: given.address.clone(),
            kind: given.kind,
            name: if name.is_empty() {
                "Computer".into()
            } else {
                name
            },
            extra: Default::default(),
        };
        let to = Host { address: from, key };
        let mut roster = self.roster()?;
        if given.cancel {
            return self
                .cancel_applicant(&id, invite, &peer, roster, &to, &given)
                .await;
        }
        let enrolled = roster.boxes.iter().any(|each| {
            each.key == peer.key && each.sign == peer.sign && each.address == peer.address
        });
        let claimed = invite
            .claim
            .as_ref()
            .is_some_and(|claim| claim.matches(&peer));
        let answer = if invite.extra.get("cancelled") == Some(&Value::Bool(true)) {
            Some(
                json!({"message": "This enrollment was cancelled. Get a new installer code from your setup."}),
            )
        } else if !self.link.setup().is_ok_and(|setup| {
            setup.role == Role::Primary
                && setup.position.id == invite.setup
                && (setup.position.epoch == invite.epoch || claimed && enrolled)
        }) {
            Some(
                json!({"message": "Your setup’s main computer changed. Get a new installer code from the same setup.", "retrySameSetup": true}),
            )
        } else if !invite.live(lease::wall())
            || (invite.claim.is_some() && !claimed)
            || (!claimed
                && invite
                    .actor
                    .as_ref()
                    .is_some_and(|device| !self.installer_device(device)))
        {
            Some(
                json!({"message": "This installer code is no longer available. Get a new code from your setup."}),
            )
        } else if !(claimed && enrolled) && !invite.admits(&peer.key) {
            // (Said before the other computer notes anything about this code, so a new one works there.)
            Some(
                json!({"message": "Nobody approved this computer. Update Kuvo on the computer that showed the code, then get a new code in Add a Computer."}),
            )
        } else if invite.extra.contains_key("credentialSeed")
            && !given.credential_receipt
            && !given.activation_ack
        {
            Some(
                json!({"message": "Update this computer’s installer to copy the sign-ins and keys selected for this code.", "retrySameSetup": true}),
            )
        } else if (invite.extra.contains_key("credentialSelectionDigest")
            && !invite.extra.contains_key("credentialSeed"))
            || invite
                .extra
                .get("credentials")
                .and_then(Value::as_array)
                .is_some_and(|ids| !ids.is_empty())
        {
            Some(
                json!({"message": "Open the checklist again to issue a code for these sign-ins and keys."}),
            )
        } else {
            None
        };
        if let Some(answer) = answer {
            self.installer_reply(&to, &given.nonce, answer).await;
            return Ok(());
        }
        if self.can_write().is_err() {
            return Ok(());
        }
        // A fresh key-approved, empty invitation can resume a provisional
        // installer after main moved. The encrypted request has to match
        // the existing member and the original signed recovery commitment.
        let claimed = claimed || (enrolled && (given.confirmed || given.activation_ack)
            && self.resume_installer(&id, &invite, &given, &peer, &mut roster).await?);
        if given.activation_ack {
            if claimed && enrolled {
                let already_carried = roster.boxes.iter().any(|member| {
                    member.key == peer.key && member.extra.contains_key("joinedWork")
                });
                let work = if already_carried {
                    None
                } else {
                    match self.installer_work(&given, &id, key)? {
                        Some(work) => Some(work),
                        None if given.carrying => return Ok(()),
                        None => None,
                    }
                };
                if let Err(error) = self
                    .activate_installer(&to, &given.nonce, &id, &peer, work.as_ref())
                    .await
                {
                    self.installer_reply(&to, &given.nonce, json!({"message":error.to_string()}))
                        .await;
                }
            }
            return Ok(());
        }
        if given.credential_ack {
            if claimed && enrolled {
                self.ack_installer_credentials(&to, &given.nonce, &id)
                    .await?;
            }
            return Ok(());
        }
        if !given.confirmed {
            self.installer_reply(
                &to,
                &given.nonce,
                json!({ "ready": true, "recoveryCapable": true, "workCapable": true }),
            )
            .await;
            return Ok(());
        }
        if given.carrying {
            let Some(work) = self.installer_work(&given, &id, key)? else {
                return Ok(());
            };
            let mut prepared = self.link.clone();
            if let Err(error) =
                installer::carried::include(&self.files, &mut prepared, self.own()?, &work)
            {
                self.installer_reply(&to, &given.nonce, json!({"message":error.to_string()}))
                    .await;
                return Ok(());
            }
        }
        if !enrolled {
            let setup_id = self.link.setup()?.position.id.clone();
            let solo_high = crate::lease::required_local_high(&self.files, &setup_id)?;
            if !self.lease.holds(&self.link)
                || self
                    .lease
                    .seen
                    .as_ref()
                    .is_none_or(|seen| seen.high < solo_high)
            {
                self.tick_for_add().await?;
                if !self.lease.holds(&self.link)
                    || self.can_write().is_err()
                    || self
                        .lease
                        .seen
                        .as_ref()
                        .is_none_or(|seen| seen.high < solo_high)
                {
                    return Ok(());
                }
            }
            if let Some(message) = self.enroll_installer(&id, &given, peer).await? {
                self.installer_reply(&to, &given.nonce, json!({"message": message}))
                    .await;
                return Ok(());
            }
        } else if !claimed {
            // No recovery commitment means no second enrollment.
            self.installer_reply(
                &to,
                &given.nonce,
                json!({"message": "This enrollment changed."}),
            )
            .await;
            return Ok(());
        }
        self.installer_membership(&to, &id, &given).await
    }

    async fn resume_installer(
        &mut self, id: &str, invite: &Invitation, given: &Applicant, peer: &Peer, roster: &mut Membership,
    ) -> Result<bool, Error> {
        if !given.activation_ack_capable || given.carrying || given.work.is_some() || given.work_part.is_some()
            || given.credential_ack || invite.actor.is_some() || invite.claim.is_some()
            || invite.extra.contains_key("credentialSeed") || invite.extra.contains_key("credentialSelectionDigest")
            || !matches!(&invite.approved, Some(Approval::Key(key) | Approval::Rental { key, .. }) if *key == peer.key)
            || self.link.shared_outcomes.contains_key(id)
            || roster.boxes.iter().any(|p| p.key == peer.key && p.extra.contains_key("joiningWork"))
        {
            return Ok(false);
        }
        let mut recoveries = installer::recoveries(&self.link, roster);
        let Some(recovery) = recoveries.get_mut(&peer.key) else { return Ok(false) };
        if recovery["commitment"].as_str() != given.recovery_commitment.as_deref() {
            return Ok(false);
        }
        let mut next = self.link.clone();
        let mut extra = serde_json::Map::new();
        extra.insert("provisional".into(), json!(true));
        extra.insert("recoveryBound".into(), json!(true));
        next.installer_invites.get_mut(id).ok_or(Error::Conflict)?.claim = Some(Claim {
            key: peer.key.clone(), sign: given.sign.clone(), address: peer.address.clone(),
            until: lease::wall() + CLAIM_LIFETIME, extra,
        });
        recovery["invite"] = json!(id);
        installer::keep_recoveries(&mut next, roster, recoveries)?;
        next.put(self.own()?, SharedKind::MembershipAndAccess,
            serde_json::to_value(roster).expect("roster serializes"), None, Some(id.into()))?;
        self.commit(next).await?;
        Ok(true)
    }

    fn installer_work(
        &mut self,
        given: &Applicant,
        invite: &str,
        key: [u8; 32],
    ) -> Result<Option<installer::carried::Work>, Error> {
        if let Some(work) = &given.work {
            return Ok(Some(work.clone()));
        }
        let Some(part) = given.work_part.clone() else {
            return Ok(None);
        };
        // Only a validated invite reaches here. Bound the in-flight assemblies and keep the
        // pieces separated even if two computers try the same invitation.
        let id = format!("{invite}:{}", encode(&key));
        if self.installer_work_parts.len() >= 65 && !self.installer_work_parts.contains_key(&id) {
            self.installer_work_parts.clear();
        }
        let Some(value) = self
            .installer_work_parts
            .entry(id.clone())
            .or_default()
            .receive_work(part)
        else {
            return Ok(None);
        };
        self.installer_work_parts.remove(&id);
        serde_json::from_value(value)
            .map(Some)
            .map_err(|_| Error::Invalid("joining work"))
    }

    async fn cancel_applicant(
        &mut self,
        id: &str,
        invite: Invitation,
        peer: &Peer,
        mut roster: Membership,
        to: &Host,
        given: &Applicant,
    ) -> Result<(), Error> {
        let completed = |flag| invite.extra.get(flag) == Some(&Value::Bool(true));
        if !given.activation_ack_capable
            || !self
                .link
                .setup()
                .is_ok_and(|setup| setup.role == Role::Primary && setup.position.id == invite.setup)
            || self.can_write().is_err()
            || ["localUnlink", "localWipe", "removalSource"]
                .iter()
                .any(|key| {
                    self.link
                        .extra
                        .get(*key)
                        .is_some_and(|value| !value.is_null())
                })
            || completed("activated")
            || completed("credentialsCompleted")
            || (!completed("cancelled") && !invite.live(lease::wall()))
            || invite.claim.as_ref().map_or_else(
                || {
                    invite
                        .actor
                        .as_ref()
                        .is_some_and(|device| !self.installer_device(device))
                },
                |claim| !claim.matches(peer),
            )
        {
            return Ok(());
        }
        let listed = roster
            .boxes
            .iter()
            .position(|listed| listed.key == peer.key);
        let recoveries = installer::recoveries(&self.link, &roster);
        if let Some(at) = listed {
            let previous = &roster.boxes[at];
            if previous.sign != peer.sign
                || previous.address != peer.address
                || roster
                    .extra
                    .get("wipePreparations")
                    .is_some_and(|rows| rows.get(&peer.key).is_some())
            {
                return Ok(());
            }
            let Some(claim) = invite.claim.as_ref() else {
                return Ok(());
            };
            if claim.extra.get("provisional") != Some(&Value::Bool(true)) {
                self.installer_reply(to, &given.nonce, json!({
                    "message": "The main computer could not verify that this invitation created the roster entry. Review that entry on the main computer."
                })).await;
                return Ok(());
            }
            if !self.link.shared_outcomes.get(id).and_then(|o| o.known()).is_some_and(|entry| {
                entry.kind == SharedKind::MembershipAndAccess && entry.status == Status::Committed
            }) || (claim.extra.get("recoveryBound") == Some(&Value::Bool(true))
                && !recoveries
                    .get(&peer.key)
                    .is_some_and(|entry| entry["invite"] == id))
            {
                return Ok(());
            }
        } else if completed("cancelled") {
            self.installer_reply(to, &given.nonce, json!({"cancelled": true}))
                .await;
            return Ok(());
        }

        let mut next = self.link.clone();
        let entry = next.installer_invites.get_mut(id).ok_or(Error::Conflict)?;
        entry.claim.get_or_insert_with(|| Claim {
            key: peer.key.clone(),
            sign: given.sign.clone(),
            address: peer.address.clone(),
            until: lease::wall() + CLAIM_LIFETIME,
            extra: Default::default(),
        });
        entry.extra.insert("cancelled".into(), json!(true));
        entry.extra.shift_remove("credentialSeed");
        entry.extra.shift_remove("credentialSelectionDigest");
        if let Some(at) = listed {
            installer::retire_recovery(&mut next, &mut roster, &peer.key)?;
            let peer = roster.boxes.remove(at);
            let own = self.own()?;
            super::removal::retire_computer(&mut roster, &invite.setup, &peer, &own.public)?;
            next.put(
                own,
                SharedKind::MembershipAndAccess,
                serde_json::to_value(roster).expect("membership serializes"),
                None,
                None,
            )?;
        }
        self.commit(next).await?;
        if listed.is_some()
            && let Err(error) = self.publish(false).await
        {
            eprintln!("publishing installer cancellation: {error}");
        }
        self.installer_reply(to, &given.nonce, json!({"cancelled": true}))
            .await;
        Ok(())
    }

    async fn enroll_installer(
        &mut self,
        id: &str,
        given: &Applicant,
        mut peer: Peer,
    ) -> Result<Option<String>, Error> {
        let mut roster = self.roster()?;
        let sign = &given.sign;
        let place = match &self.link.installer_invites.get(id).ok_or(Error::Conflict)?.approved {
            Some(Approval::Rental { place, .. }) => {
                // Recheck in the same actor turn as admission. Two offers can
                // precede either claim when a receipt was lost.
                if spent(&roster, place, &peer.key) {
                    return Ok(Some("This sandbox invitation has already been used.".into()));
                }
                Some(place.clone())
            }
            _ => None,
        };
        if roster.left.contains(&peer.key)
            || roster
                .boxes
                .iter()
                .any(|each| each.key == peer.key || each.sign.as_ref() == Some(sign))
            || roster
                .extra
                .get("computerHistory")
                .and_then(|h| h["retiredSigns"].as_array())
                .is_some_and(|rows| rows.iter().any(|old| old == sign))
            || roster
                .extra
                .get("removals")
                .and_then(Value::as_object)
                .is_some_and(|rows| rows.values().any(|old| old["peer"]["sign"] == *sign))
        {
            return Ok(Some(format!(
                "{} needs a new identity before it can join this setup again.",
                peer.name
            )));
        }
        if roster.boxes.len() >= 65 {
            return Ok(Some(
                "The setup already has the maximum number of computers.".into(),
            ));
        }
        let mut reserved = self.link.clone();
        let invite = reserved
            .installer_invites
            .get_mut(id)
            .ok_or(Error::Conflict)?;
        let setup = invite.setup.clone();
        invite.claim.get_or_insert_with(|| Claim {
            key: peer.key.clone(),
            sign: sign.clone(),
            address: peer.address.clone(),
            until: lease::wall() + CLAIM_LIFETIME,
            extra: Default::default(),
        });
        self.commit(reserved).await?;

        let mut next = self.link.clone();
        if next.shared_outcomes.contains_key(id) {
            return Ok(Some("This enrollment changed.".into()));
        }
        let recovery = given
            .recovery_commitment
            .as_deref()
            .filter(|text| given.activation_ack_capable && safe_token(text, 43, 43));
        let fields = &mut next
            .installer_invites
            .get_mut(id)
            .and_then(|invite| invite.claim.as_mut())
            .ok_or(Error::Conflict)?
            .extra;
        if given.activation_ack_capable {
            fields.insert("provisional".into(), json!(true));
        }
        if let Some(commitment) = recovery {
            fields.insert("recoveryBound".into(), json!(true));
            let mut recoveries = installer::recoveries(&next, &roster);
            recoveries.insert(
                peer.key.clone(),
                json!({
                    "invite": id, "commitment": commitment, "sign": sign, "address": peer.address,
                }),
            );
            if place.is_some() && given.waits_for_activation && !given.carrying && given.work.is_none() {
                recoveries[&peer.key]["rental"] = json!(true);
            }
            installer::keep_recoveries(&mut next, &mut roster, recoveries)?;
        }
        let own = self.own()?;
        let history = roster.extra.entry("computerHistory").or_insert_with(|| {
            json!({
                "setup": setup, "slots": [], "retiredSigns": [],
            })
        });
        let slots = history["slots"]
            .as_array_mut()
            .ok_or(Error::Invalid("computer history"))?;
        for key in roster
            .boxes
            .iter()
            .map(|entry| &entry.key)
            .filter(|key| *key != &own.public)
            .chain(std::iter::once(&peer.key))
        {
            if !slots.iter().any(|slot| slot["key"] == *key) {
                slots.push(json!({"key": key}));
            }
        }
        if let Some(place) = place {
            let slot = slots.iter_mut().find(|slot| slot["key"] == peer.key).ok_or(Error::Conflict)?;
            slot["rental"] = json!(place);
        }
        if given.carrying {
            peer.extra.insert("joiningWork".into(), true.into());
        }
        let joining = peer.key.clone();
        roster.boxes.push(peer);
        let mut names = crate::names::chosen(&next);
        let before = names.len();
        crate::names::number_doubles(&mut roster, &mut names, &own.public, Some(&joining));
        if names.len() != before {
            next.put(own, SharedKind::SetupNames, Value::Object(names), None, None)?;
        }
        next.put(
            own,
            SharedKind::MembershipAndAccess,
            serde_json::to_value(roster).expect("roster serializes"),
            None,
            Some(id.into()),
        )?;
        self.commit(next).await?;
        Ok(None)
    }

    async fn activate_installer(
        &mut self,
        to: &Host,
        nonce: &str,
        id: &str,
        peer: &Peer,
        work: Option<&installer::carried::Work>,
    ) -> Result<(), Error> {
        let mut roster = self.roster()?;
        let mut next = self.link.clone();
        let invite = next.installer_invites.get_mut(id).ok_or(Error::Conflict)?;
        let portable = invite
            .claim
            .as_ref()
            .is_some_and(|claim| claim.extra.get("recoveryBound") == Some(&Value::Bool(true)));
        let mut recoveries = installer::recoveries(&next, &roster);
        let member = roster
            .boxes
            .iter_mut()
            .find(|member| member.key == peer.key)
            .ok_or(Error::Conflict)?;
        let mut joined = member.extra.get("joinedWork").cloned();
        let new_work = joined.is_none() && work.is_some();
        if let Some(work) = work.filter(|_| new_work) {
            let carried = installer::carried::include(&self.files, &mut next, self.own()?, work)?;
            joined = Some(json!(carried));
            member.extra.shift_remove("joiningWork");
            member.extra.insert("joinedWork".into(), json!(carried));
        }
        // A reissued offer moves the recovery to a new invitation. A
        // delayed activation of the first claim is still from this exact
        // enrolled key, signing key and address. Close the guest's current
        // recovery before either activation can let it start work.
        let retired_recovery = recoveries.get(&peer.key)
            .is_some_and(|recovery| recovery["invite"] == id || recovery["rental"] == true);
        if retired_recovery {
            recoveries.shift_remove(&peer.key);
            installer::keep_recoveries(&mut next, &mut roster, recoveries)?;
        }
        if retired_recovery || new_work {
            next.put(
                self.own()?,
                SharedKind::MembershipAndAccess,
                serde_json::to_value(roster).expect("roster serializes"),
                None,
                None,
            )?;
        }
        invite_activated(&mut next, id)?;
        self.commit(next).await?;
        let mut answer = json!({"activated": true});
        if let Some(joined) = joined {
            answer["joinedWork"] = joined;
        }
        if portable {
            answer["portableActivation"] = json!(true);
        }
        self.installer_reply(to, nonce, answer).await;
        self.publish(false).await
    }

    async fn ack_installer_credentials(
        &mut self,
        to: &Host,
        nonce: &str,
        id: &str,
    ) -> Result<(), Error> {
        let mut next = self.link.clone();
        let invite = next.installer_invites.get_mut(id).ok_or(Error::Conflict)?;
        if invite.extra.get("credentialsCompleted") != Some(&Value::Bool(true)) {
            if !invite.extra.contains_key("credentialSeed")
                || invite.extra.get("activated") != Some(&Value::Bool(true))
            {
                return Ok(());
            }
            invite.extra.shift_remove("credentialSeed");
            invite.extra.shift_remove("credentialSelectionDigest");
            invite
                .extra
                .insert("credentialsCompleted".into(), json!(true));
            self.commit(next).await?;
        }
        self.installer_reply(to, nonce, json!({"credentialComplete": true}))
            .await;
        Ok(())
    }

    /// COMPAT(2027-03-11): Bring a released Mac's own machine into this setup as its signed update reaches it over
    /// SSH (`installer::brought`). Only a machine saved here under that identity, trusting no Mac
    /// or this one, and (for one the phone link knew) by the key it knew; never a key the setup
    /// can't take. The same machine asking again gets the same membership.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub(super) async fn bring_machine(
        &mut self,
        destination: &str,
        identity: &str,
        computer: crate::BroughtComputer,
    ) -> Result<Response, Error> {
        let allowed = self.add_admission()?;
        if allowed.status != 200 {
            return Ok(allowed);
        }
        let own_key = self.own()?.public.clone();
        let stays = |why: &str| Ok(refused(403, why));
        let saved = crate::saved_over_ssh::saved_machines(&self.files)?;
        if !saved
            .iter()
            .any(|row| row["destination"] == destination && row["identity"] == identity)
        {
            return stays("This computer didn't save that machine.");
        }
        if !computer.trusts.is_empty() && !computer.trusts.contains(&own_key) {
            return stays("That machine trusts another Mac.");
        }
        if crate::saved_over_ssh::saved_host_key(&self.files, destination)?
            .is_some_and(|known| known != computer.key)
        {
            return stays("That machine isn't the one this computer knew there.");
        }
        if decode_exact::<32>(&computer.key).is_none()
            || decode_exact::<32>(&computer.sign).is_none()
            || decode_exact::<16>(&computer.address).is_none()
        {
            return stays("That machine sent keys that can't be used.");
        }
        let mut roster = self.roster()?;
        let known = roster
            .boxes
            .iter()
            .find(|peer| peer.key == computer.key)
            .map(|peer| (peer.sign.clone(), peer.address.clone()));
        if let Some((sign, address)) = known {
            if sign.as_ref() != Some(&computer.sign) || address != computer.address {
                return stays("That machine sent keys that can't be used.");
            }
        } else {
            let sign = &computer.sign;
            if computer.key == own_key
                || roster.left.contains(&computer.key)
                || roster
                    .boxes
                    .iter()
                    .any(|each| each.sign.as_ref() == Some(sign))
                || roster
                    .extra
                    .get("computerHistory")
                    .and_then(|h| h["retiredSigns"].as_array())
                    .is_some_and(|rows| rows.iter().any(|old| old == sign))
                || roster
                    .extra
                    .get("removals")
                    .and_then(Value::as_object)
                    .is_some_and(|rows| rows.values().any(|old| old["peer"]["sign"] == *sign))
            {
                return stays("That machine sent keys that can't be used.");
            }
            if roster.boxes.len() >= 65 {
                return Ok(refused(
                    409,
                    "The setup already has the maximum number of computers.",
                ));
            }
            let name = computer
                .name
                .as_deref()
                .map(|name| crate::preferences::short_name(name, 100))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| crate::preferences::short_name(destination, 100));
            let mut extra = serde_json::Map::new();
            extra.insert("id".into(), json!(destination));
            let peer = Peer {
                key: computer.key.clone(),
                sign: Some(computer.sign.clone()),
                address: computer.address.clone(),
                kind: crate::model::ComputerKind::Machine,
                name,
                extra,
            };
            let setup = self.link.setup()?.position.id.clone();
            let history = roster
                .extra
                .entry("computerHistory")
                .or_insert_with(|| json!({"setup": setup, "slots": [], "retiredSigns": []}));
            if let Some(slots) = history["slots"].as_array_mut() {
                for each in
                    roster_keys(&roster.boxes, &own_key).chain(std::iter::once(peer.key.clone()))
                {
                    if !slots.iter().any(|slot| slot["key"] == each) {
                        slots.push(json!({"key": each}));
                    }
                }
            }
            roster.boxes.push(peer);
            let mut next = self.link.clone();
            let mut names = crate::names::chosen(&next);
            let before = names.len();
            crate::names::number_doubles(&mut roster, &mut names, &own_key, Some(&computer.key));
            if names.len() != before {
                next.put(self.own()?, SharedKind::SetupNames, Value::Object(names), None, None)?;
            }
            crate::saved_over_ssh::keep_ssh_host(&self.files, destination, roster.boxes.last().expect("just added"))?;
            next.put(
                self.own()?,
                SharedKind::MembershipAndAccess,
                serde_json::to_value(roster).expect("roster serializes"),
                None,
                None,
            )?;
            self.commit(next).await?;
        }
        let mut next = self.link.clone();
        let (exports, changed) = document::published(&mut next, self.own()?)?;
        if changed {
            self.commit(next).await?;
        }
        let Some((_, doc)) = exports.into_iter().find(|(kind, _)| *kind == Kind::Peers) else {
            return Ok(refused(503, "The setup's roster couldn't be signed now."));
        };
        let relay = self.link.relay.clone().ok_or(Error::Invalid("relay"))?;
        self.publish(false).await?;
        Ok(Response::ok(json!({"doc": doc, "relay": relay})))
    }

    async fn installer_membership(
        &mut self,
        to: &Host,
        id: &str,
        given: &Applicant,
    ) -> Result<(), Error> {
        let mut next = self.link.clone();
        let (exports, changed) = document::published(&mut next, self.own()?)?;
        if changed {
            self.commit(next).await?;
        }
        let Some((_, envelope)) = exports.into_iter().find(|(kind, _)| *kind == Kind::Peers) else {
            return Ok(());
        };
        let invite = self.link.installer_invites.get(id).ok_or(Error::Conflict)?;
        let seed = invite.extra.get("credentialSeed").and_then(Value::as_str);
        let mut answer = json!({"copyCredentials": seed.is_some()});
        if seed.is_some()
            && let Some(claim) = &invite.claim
        {
            answer["credentialUntil"] = json!(claim.until);
        }
        if given.activation_ack_capable {
            answer["activationReceipt"] = json!(true);
        }
        if self
            .link
            .installer_invites
            .get(id)
            .and_then(|invite| invite.claim.as_ref())
            .is_some_and(|claim| {
                claim
                    .extra
                    .get("recoveryBound")
                    .is_some_and(|flag| flag == true)
            })
        {
            answer["portableActivation"] = json!(true);
        }
        if envelope.d.len() + envelope.s.len() + 16 <= 48_000 {
            answer["docs"] = json!({"give": [envelope]});
            self.installer_reply(to, &given.nonce, answer).await;
        } else {
            for part in documents::split(&envelope)? {
                answer["docs"] = json!({"part": part});
                self.installer_reply(to, &given.nonce, answer.clone()).await;
            }
        }
        if let Some(seed) = seed {
            self.send_installer_credentials(to, &given.nonce, id, seed)
                .await?;
        }
        self.publish(false).await
    }

    async fn send_installer_credentials(
        &self,
        to: &Host,
        nonce: &str,
        id: &str,
        seed: &str,
    ) -> Result<(), Error> {
        use installer::credentials::{COPY_FAILED, open, split};
        match open(seed, &self.own()?.key, id) {
            Some(payload) if payload.len() < 34_000 => {
                let body = match serde_json::from_slice::<Value>(&payload) {
                    Ok(seed) => json!({"seed": seed}),
                    Err(_) => json!({"credentialProblem": COPY_FAILED}),
                };
                self.installer_reply(to, nonce, body).await;
            }
            Some(payload) => {
                for part in split(&payload)? {
                    self.installer_reply(to, nonce, json!({"seedPart": part}))
                        .await;
                }
            }
            None => {
                self.installer_reply(to, nonce, json!({"credentialProblem": COPY_FAILED}))
                    .await
            }
        }
        Ok(())
    }

    async fn installer_reply(&self, to: &Host, nonce: &str, mut answer: Value) {
        answer["nonce"] = json!(nonce);
        if let Some(network) = &self.network {
            let _ = network
                .sender
                .installer(
                    to.clone(),
                    serde_json::to_vec(&answer).expect("installer reply serializes"),
                )
                .await;
        }
    }
}

fn invite_activated(next: &mut crate::model::Link, id: &str) -> Result<(), Error> {
    next.installer_invites
        .get_mut(id)
        .ok_or(Error::Conflict)?
        .extra
        .insert("activated".into(), json!(true));
    Ok(())
}

fn refused(status: u16, message: &str) -> Response {
    Response {
        status,
        value: json!({"message": message}),
    }
}

fn roster_keys<'a>(boxes: &'a [Peer], own: &'a str) -> impl Iterator<Item = String> + 'a {
    boxes
        .iter()
        .map(|peer| peer.key.clone())
        .filter(move |key| key != own)
}

#[cfg(test)]
#[path = "unapproved_join_tests.rs"]
mod unapproved_join_tests;
