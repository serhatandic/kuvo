use super::*;
use crate::queue::acts::{records as forward_core, scoped};

// The acts other computers send this one: the Work Queue's writes on the main, labels, and the
// Library, Marketplace, session-write and archive acts that go by the same transport.

impl Writer {
    /// A paired device's change to one of this computer's items or conversations, sent on by
    /// `peer` with the device's grant (TypeScript `takeScopedAct`). Decided once for its operation
    /// and kept, so a retry is answered the same. None: it isn't admitted here (the record isn't
    /// here, or the device's access is being checked), so nothing is answered and nothing kept.
    pub(super) async fn respond_to_scoped(
        &self,
        peer: &str,
        given: scoped::Given,
        now: i64,
    ) -> Result<Option<forward_core::Reply>, Error> {
        use kuvo_peers::forward_ledger::{EXPIRED, Earlier, REVOKED, Reference};
        let here = self.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key));
        let setup = self.setup.queue_setup().map(|setup| setup.id);
        if setup.as_deref() != Some(given.grant.setup.as_str())
            || here.as_deref() != Some(given.owner.as_str())
        {
            return Ok(None);
        }
        async fn off<T: Send + 'static>(
            work: impl FnOnce() -> Result<T, Error> + Send + 'static,
        ) -> Result<T, Error> {
            tokio::task::spawn_blocking(work).await.map_err(io::Error::other)?
        }
        // The record it changes, and whether it takes a change now (TypeScript `acceptsMutation`).
        let (reference, admitted) = match given.act.kind() {
            Some(forward_core::RequestKind::SessionWrite { session, kind }) => {
                let owned = self
                    .owners
                    .scope(session, None)
                    .is_ok_and(|scope| !scope.held && scope.owner.is_some_and(|owner| owner.local));
                (
                    Some(Reference {
                        kind: kind.into(),
                        id: Some(session.into()),
                        queue: None,
                    }),
                    owned,
                )
            }
            Some(forward_core::RequestKind::Archive { session, .. }) => {
                let held = self.owners.scope(session, None).is_ok_and(|scope| scope.held);
                let reference = Reference {
                    kind: "conversations".into(),
                    id: Some(session.into()),
                    queue: None,
                };
                (Some(reference), !held)
            }
            _ => return Ok(None),
        };
        let run = self.store.root.parent().expect("Work Queue under run").to_owned();
        let ledger = std::sync::Arc::new(given.ledger(&run, reference));
        let kept = ledger.clone();
        if let Earlier::Answer(answer) = off(move || Ok(kept.earlier()?)).await? {
            return Ok(Some(answer));
        }
        let (key, pairing) = given.grant.device().expect("a read grant names its device");
        let pairing_id = pairing.to_owned();
        let pairing = self.forward.pairing_state(&key, &pairing_id);
        let veto = if given.replay_only || matches!(pairing, ownership::PairingState::Revoked) {
            Some(forward_core::Reply::refused(REVOKED))
        } else if !admitted || matches!(pairing, ownership::PairingState::Checking) {
            return Ok(None);
        } else {
            given.expired(now).then(|| forward_core::Reply::refused(EXPIRED))
        };
        let answer = match veto {
            Some(veto) => veto,
            None => {
                let kept = ledger.clone();
                off(move || Ok(kept.claim()?)).await?;
                let owners = self.owners.clone();
                let current_id = pairing_id.clone();
                let caller = kuvo_server::Caller::Paired {
                    transport: kuvo_server::Transport::Relay,
                    pairing: kuvo_server::Pairing::verified(
                        key,
                        pairing_id,
                        String::new(),
                        true,
                        move || {
                            owners.current_pairing(&key, &current_id)
                                == ownership::PairingState::Allowed
                        },
                    ),
                };
                self.respond_to_act(peer, given.act, now, Some(caller))
                    .await?
            }
        };
        let decided = answer.clone();
        off(move || Ok(ledger.decide(&decided, now)?)).await?;
        Ok(Some(answer))
    }

    async fn answer_library(&self, act: &forward_core::Act) -> forward_core::Reply {
        let (status, value) = match self.library.get() {
            Some(kuvo_services::library::LibraryHandle::Ready(service))
                if service.artifacts_ready() =>
            {
                let method = match act.method {
                    forward_core::Method::Get => "GET",
                    forward_core::Method::Post => "POST",
                    _ => unreachable!("validated Library operation"),
                };
                kuvo_services::library::library_for_peer(
                    service,
                    method,
                    &act.item,
                    act.body.as_ref().and_then(Value::as_object),
                )
                .await
            }
            _ => (
                503,
                json!({"message":"This computer’s Library can’t be read right now. Try again in a moment."}),
            ),
        };
        forward_core::Reply { status, value }
    }

    async fn answer_session_write(
        &self,
        session: &str,
        act: &forward_core::Act,
        now: i64,
        forwarded_caller: Option<kuvo_server::Caller>,
    ) -> Result<forward_core::Reply, Error> {
        use http_body_util::BodyExt;
        let scope = self.owners.scope(session, None).ok();
        let Some(scope) = scope
            .filter(|scope| !scope.held && scope.owner.as_ref().is_some_and(|owner| owner.local))
        else {
            return Ok(forward_core::Reply::refused(
                "This computer couldn’t confirm it owns that record.",
            ));
        };
        let Some(dispatch) = self
            .archives
            .get()
            .and_then(|(_, dispatch)| dispatch.upgrade())
        else {
            return Ok(forward_core::Reply {
                status: 503,
                value: json!({"message":"The session list isn’t ready."}),
            });
        };
        let caller =
            forwarded_caller.unwrap_or(kuvo_server::Caller::Local(kuvo_server::Transport::Ssh {
                internal: true,
            }));
        if caller
            .pairing()
            .is_some_and(|pairing| !pairing.is_current())
        {
            return Ok(forward_core::Reply::refused(
                kuvo_peers::forward_ledger::REVOKED,
            ));
        }
        let mut value = act
            .body
            .as_ref()
            .map_or(Value::Null, |body| body["value"].clone());
        if let Some(body) = value.as_object_mut() {
            body.remove("operation");
        }
        let mutation = act.operation.as_ref().map(|operation| {
            let run = self.store.root.parent().expect("Work Queue under run");
            Arc::new(forward_core::Mutation::new(
                run,
                scope.setup.as_deref().unwrap_or_default(),
                operation,
                &act.item,
                &value,
            ))
        });
        if let Some(mutation) = mutation.as_ref() {
            let copy = mutation.clone();
            if let Some(answer) = tokio::task::spawn_blocking(move || copy.claim())
                .await
                .map_err(io::Error::other)??
            {
                return Ok(answer);
            }
        }
        let mut extensions = http::Extensions::new();
        extensions.insert(kuvo_engine::OwnerWriteHere);
        let answer = dispatch
            .dispatch_scoped(
                kuvo_server::DispatchRequest {
                    method: http::Method::POST,
                    path: act.item.clone(),
                    headers: http::HeaderMap::new(),
                    body: serde_json::to_vec(&value).map_err(io::Error::other)?.into(),
                    caller,
                },
                tokio_util::sync::CancellationToken::new(),
                extensions,
            )
            .await;
        let status = answer.status.as_u16();
        let bytes = answer
            .body
            .collect()
            .await
            .map_err(io::Error::other)?
            .to_bytes();
        let reply = forward_core::Reply {
            status,
            value: serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        };
        if let Some(mutation) = mutation {
            let kept = reply.clone();
            tokio::task::spawn_blocking(move || mutation.decide(&kept, now))
                .await
                .map_err(io::Error::other)??;
        }
        Ok(reply)
    }

    pub(super) async fn respond_to_act(
        &self,
        peer: &str,
        act: forward_core::Act,
        now: i64,
        forwarded_caller: Option<kuvo_server::Caller>,
    ) -> Result<forward_core::Reply, Error> {
        use forward_core::{Reply, RequestKind};
        use http_body_util::BodyExt;
        let Some(kind) = act.kind() else {
            return Ok(Reply {
                status: 400,
                value: json!({"message":"That isn't a Work Queue operation."}),
            });
        };
        if !act.current(now) {
            let view = self.peers.view();
            let here = &view.roster.name;
            let there = kuvo_wire::keys::decode_exact(peer)
                .and_then(|key| view.roster.member(&key))
                .map_or("", |peer| peer.name.as_str());
            return Ok(Reply {
                status: 409,
                value: json!({"message":format!("{here}'s clock and {there}'s are too far apart to take it: check both computers' time.")}),
            });
        }
        if matches!(kind, RequestKind::Main | RequestKind::LabelEdit | RequestKind::LabelRestore)
            && let Err(error) = self.store.check_ready()
        {
            // Don't claim an operation receipt before the Work Queue can take it.
            return Ok(Reply { status: storage_refusal(error).status().as_u16(),
                value: json!({"message":"This computer's Work Queue can't be read yet. Try again in a moment."}) });
        }
        if matches!(kind, RequestKind::Library) && matches!(act.method, forward_core::Method::Get) {
            return Ok(self.answer_library(&act).await);
        }
        let store = self.store.clone();
        let id = act.id.clone();
        let sender = peer.to_owned();
        let at = act.at;
        let action_for_receipt = act.receipt();
        let main_write = matches!(kind, RequestKind::Main);
        if let Some(before) = tokio::task::spawn_blocking(move || {
            forward_core::receipt(&store, &sender, &action_for_receipt, now, None)
        })
        .await
        .map_err(io::Error::other)??
        {
            let here = self.peers.view().roster.name.clone();
            if let Some(answer) = before.answer {
                return Ok(answer);
            }
            // (A write made on the main is made again: each is kept by its operation.)
            if !matches!(kind, RequestKind::Main) {
                return Ok(Reply {
                    status: 409,
                    value: json!({"message":format!("{here} stopped while it was doing this, so it can't tell whether it was done. Look again in a moment.")}),
                });
            }
        }
        // Marketplace has its own status contract (including 201 for Add Agent).
        // Keep its complete answer in the same replay receipt as other forwarded acts.
        let mut status = 200;
        let result = match kind {
            RequestKind::Library => {
                let answer = self.answer_library(&act).await;
                status = answer.status;
                Ok(answer.value)
            }
            RequestKind::Marketplace => {
                let (code, value) = match self.marketplace.get() {
                    Some(service) => service
                        .marketplace_for_peer(kuvo_services::marketplace::routes::PeerAct {
                            method: match act.method {
                                forward_core::Method::Get => "GET",
                                forward_core::Method::Post => "POST",
                                _ => unreachable!("validated Marketplace operation"),
                            }
                            .into(),
                            item: act.item,
                            body: act.body.unwrap_or_default(),
                        })
                        .await,
                    None => (
                        503,
                        json!({"message":"Marketplace isn't ready yet. Try again in a moment."}),
                    ),
                };
                status = code;
                Ok(value)
            }
            RequestKind::Main => {
                let reply = self.from_member(act, peer).await;
                status = reply.status;
                Ok(reply.value)
            }
            RequestKind::LabelEdit => labels::peer_edit(
                &self.store,
                &self.setup,
                act.body.unwrap_or_default()["value"].clone(),
            )
            .await,
            RequestKind::LabelRestore => {
                let value = act.body.unwrap_or_default()["value"].clone();
                if value.get("dryRun").is_some_and(|given| given != false) {
                    let view = self.peers.view();
                    let sender = kuvo_wire::keys::decode_exact(peer)
                        .and_then(|key| view.roster.member(&key))
                        .map_or("This computer", |member| member.name.as_str());
                    Err(bad(kuvo_peers::needs_newer_kuvo(sender, "preview a label restore")))
                } else {
                    self.reads.restore_labels.here(value, false).await
                }
            }
            RequestKind::SessionWrite { session, .. } => {
                let answer = self
                    .answer_session_write(session, &act, now, forwarded_caller)
                    .await?;
                status = answer.status;
                Ok(answer.value)
            }
            RequestKind::Archive { session, action } => {
                let owned = self
                    .owners
                    .scope(session, None)
                    .is_ok_and(|scope| !scope.held && scope.owner.is_some_and(|owner| owner.local));
                if !owned {
                    Err(Refusal::new(
                        StatusCode::CONFLICT,
                        "This computer couldn’t confirm it owns that record.",
                    ))
                } else if let Some((settings, dispatch)) = self
                    .archives
                    .get()
                    .and_then(|(settings, dispatch)| Some((settings, dispatch.upgrade()?)))
                {
                    match act
                        .body
                        .as_ref()
                        .and_then(|body| body["value"]["was"].as_str())
                    {
                        Some(was) => {
                            settings
                                .owner_action(dispatch.clone(), session, action, was)
                                .await
                        }
                        None => Err(Refusal::new(StatusCode::FORBIDDEN, "")),
                    }
                } else {
                    Err(Refusal::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "The session list isn’t ready.",
                    ))
                }
            }
        };
        let answer = match result {
            Ok(value) => Reply { status, value },
            Err(error) => {
                let reply = error.reply();
                if reply.status == StatusCode::NOT_FOUND {
                    let here = self.peers.view().roster.name.clone();
                    Reply {
                        status: 404,
                        value: json!({"message":format!("It's no longer on {here}: it may have moved. Look again in a moment.")}),
                    }
                } else {
                    let data = reply
                        .body
                        .collect()
                        .await
                        .map_err(io::Error::other)?
                        .to_bytes();
                    let value = serde_json::from_slice(&data).map_err(io::Error::other)?;
                    Reply {
                        status: reply.status.as_u16(),
                        value,
                    }
                }
            }
        };
        let store = self.store.clone();
        let reply = answer.clone();
        let peer = peer.to_owned();
        let receipt_ref = forward_core::ReceiptRef { id, at };
        // (A write the main didn't make, not being ready for it, isn't kept as its answer: sent
        // again, it's made then.)
        let unmade = main_write && answer.status == 503;
        tokio::task::spawn_blocking(move || match unmade {
            true => forward_core::forget_receipt(&store, &peer, &receipt_ref.id),
            false => forward_core::receipt(&store, &peer, &receipt_ref, now, Some(reply)).map(drop),
        })
        .await
        .map_err(io::Error::other)??;
        Ok(answer)
    }
}
