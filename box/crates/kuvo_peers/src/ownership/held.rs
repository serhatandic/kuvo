//! A relay receipt stops uploads. Only the owner's answer can finish an operation.
//! After a restart recover each hold by ID, including those behind the head.
use super::*;
use tokio::time::Instant;

pub(crate) const CHECK: &str = "line.custody-check";
const LIFETIME: Duration = Duration::from_secs(300);
const AGAIN: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Book {
    sent: Mutex<BTreeMap<Key, Sent>>,
    received: Mutex<BTreeMap<Key, Received>>,
    pub(super) released: tokio::sync::Notify,
}

type Key = (ComputerKey, String, String);

fn key(peer: ComputerKey, request: &Request) -> Key {
    (peer, request.setup.clone(), request.operation.clone())
}

struct Sent {
    session: String,
    until: Instant,
    status: CustodyStatus,
    asked: bool,
    retried: bool,
    recheck: bool,
}

pub(super) enum Plan {
    Send,
    Wait(CustodyStatus),
    Check(CustodyStatus),
}

impl Book {
    pub(super) fn reconnected(&self) {
        for row in self.sent.lock().unwrap().values_mut() {
            row.recheck = true;
            row.asked = false;
        }
    }

    // None means the sender has no current knowledge of this operation.
    // Ask after a restart, a reconnect or a wait that crossed expiry.
    fn known(&self, peer: ComputerKey, request: &Request) -> Option<CustodyStatus> {
        let sent = self.sent.lock().unwrap();
        let row = sent.get(&key(peer, request))?;
        if row.recheck || row.asked || row.until <= Instant::now() { return None; }
        Some(row.status)
    }

    pub(super) fn defer(&self, peer: ComputerKey, request: &Request, delay: Duration) {
        self.remember(peer, request, CustodyStatus::Unknown);
        if let Some(row) = self.sent.lock().unwrap().get_mut(&key(peer, request)) {
            row.until = Instant::now() + delay;
            row.retried = true;
        }
    }

    /// Checked both before a direct request and before a hold, including the
    /// following rows in this conversation. No change of reach cancels a hold.
    pub(super) fn plan(
        &self,
        peer: ComputerKey,
        request: &Request,
        direct: bool,
        reachable: bool,
        ready: bool,
    ) -> Plan {
        let mut sent = self.sent.lock().unwrap();
        if sent.is_empty() {
            return Plan::Send;
        }
        let Some(row) = sent.get_mut(&key(peer, request)) else {
            return Plan::Send;
        };
        if row.status == CustodyStatus::Refused || row.until <= Instant::now() {
            return Plan::Send;
        }
        let status = row.status;
        if !reachable {
            row.asked = false;
        } else if direct && !ready {
            // Setup mail can arrive before the owner has subscribed to requests.
            // Wait for its current announcement, even if the cached one looked ready.
            row.asked = false;
            if matches!(status, CustodyStatus::Held(_)) {
                return Plan::Wait(CustodyStatus::Held(row.until.min(Instant::now() + AGAIN)));
            }
        } else if direct && !row.asked {
            row.asked = true;
            return Plan::Check(status);
        }
        Plan::Wait(status)
    }

    /// Near the cutoff the relay may have already discarded the first
    /// draft. A later draft on its own could then be taken out of order.
    /// Allow for both ends of the 30s clock tolerance and one HTTP trip
    /// each for the original answer and a new hold.
    pub(super) fn batch_ending(&self, peer: ComputerKey, request: &Request) -> bool {
        let now = Instant::now();
        self.sent
            .lock()
            .unwrap()
            .iter()
            .any(|((owner, setup, _), row)| {
                *owner == peer
                    && *setup == request.setup
                    && row.session == request.session
                    && matches!(row.status, CustodyStatus::Held(_))
                    && row.until > now
                    && row.until <= now + Duration::from_secs(70)
            })
    }

    pub(super) fn remember(&self, peer: ComputerKey, request: &Request, status: CustodyStatus) {
        let mut sent = self.sent.lock().unwrap();
        let now = Instant::now();
        // A delivery that lost its reply needs to remember whether it used
        // the quick retry for as long as the longest wake pause.
        sent.retain(|_, row| {
            row.until > now || (row.status == CustodyStatus::Unknown && row.until + Duration::from_secs(3600) > now)
        });
        let key = key(peer, request);
        let retried =
            status == CustodyStatus::Refused || sent.get(&key).is_some_and(|row| row.status == CustodyStatus::Unknown);
        let until = match status {
            // No copy exists to check while the scheduler holds off a
            // new attempt. A real attempt replaces this entry immediately.
            CustodyStatus::Refused => now + Duration::from_secs(3600),
            CustodyStatus::Held(until) => until,
            CustodyStatus::Unknown => now + AGAIN,
        };
        sent.insert(
            key,
            Sent {
                session: request.session.clone(),
                until,
                status,
                asked: false,
                retried,
                recheck: false,
            },
        );
    }
}

impl Book {
    /// Only recover the HTTP receipt once. This probe explicitly forbids
    /// a start, even if the lost request never reached the relay.
    pub(super) fn recover(&self, peer: ComputerKey, request: &Request) -> bool {
        self.sent.lock().unwrap().get(&key(peer, request))
            .is_some_and(|row| row.status == CustodyStatus::Unknown && !row.retried)
    }
}

/// A question may arrive before or after the take. Both identify exactly
/// the same intent, even if an operation id was reused with different content.
#[derive(Serialize, Deserialize)]
pub(super) struct Question {
    setup: String,
    operation: String,
    digest: String,
    nonce: String,
}

fn digest(request: &Request) -> String {
    encode(&kuvo_wire::json::digest(&json!(request)))
}

impl Question {
    pub(super) fn new(packet: &RequestPacket) -> Self {
        Self {
            setup: packet.request.setup.clone(),
            operation: packet.request.operation.clone(),
            digest: digest(&packet.request),
            nonce: packet.nonce.clone(),
        }
    }
}

pub(super) fn compact(reply: Reply) -> Reply {
    // The outbox needs the stable message id, acceptance time or refusal.
    // Never keep or echo a restored draft, attachments or an action's effect.
    let mut body = json!({});
    for field in ["message", "acceptedAt", "ambiguous"] {
        if let Some(value) = reply.body.get(field) {
            body[field] = value.clone();
        }
    }
    if let Some(error) = reply.body.pointer("/answer/error").and_then(Value::as_str) {
        body["answer"] = json!({"error":error});
    }
    Reply {
        status: reply.status,
        body,
    }
}

struct Received {
    digest: String,
    until: Instant,
    result: Result<Reply, String>, // the owner's answer, or the question's nonce
}

impl Handle {
    /// Only the head can resume a start. Check on a new connection and
    /// before spending a scheduled retry, never on ordinary queue reads.
    pub async fn resume_delivery(&self, peer: ComputerKey, request: Request, wait: Duration) -> Result<Reply, Failed> {
        request.validate().map_err(Failed::Unsent)?;
        let Some(custody) = &self.custody else { return self.request_validated(peer, request, wait).await };
        if !self.is_rental(&peer) || self.answering(&peer) || request.needs_direct_delivery() {
            return self.request_validated(peer, request, wait).await;
        }
        if !self.direct_route(&peer) { return Err(Failed::Unanswered(Error::Offline)); }
        self.address(peer, &request.setup).map_err(Failed::Unsent)?;
        let known = self.held.known(peer, &request);
        let demand = Demand::Queued { newest: self.newest_send(&peer) };
        let reserved = match known {
            Some(CustodyStatus::Held(until)) => {
                let next = self.active_rental(&peer).then(|| self.schedule(peer, demand))
                    .flatten().and_then(|(_, answer)| answer);
                if next.is_none() {
                    return Err(Failed::Custody(until.min(Instant::now() + Duration::from_secs(60))));
                }
                next
            }
            Some(CustodyStatus::Refused) => {
                // A plan refresh can reach the queue before the guest.
                // If it is already starting, wait for the direct route.
                if !self.active_rental(&peer)
                    || matches!(self.reader.wake_status(peer), Some(WakeStatus::Starting | WakeStatus::Delayed))
                {
                    return Err(Failed::Unsent(Error::Unreachable));
                }
                return self.request_validated(peer, request, wait).await;
            }
            Some(CustodyStatus::Unknown) => return Err(Failed::Unanswered(Error::Unreachable)),
            None => None,
        };
        let receipt = custody.receipt(peer, &request).await;
        if let Some(answer) = reserved {
            let start = matches!(receipt, CustodyReceipt::Held(_) | CustodyReceipt::Unsupported)
                && self.direct_route(&peer) && self.sleeping_rental(&peer);
            let _ = answer.send(Some(start && custody.wake(peer).await));
        }
        match receipt {
            CustodyReceipt::Taken(Some(reply)) => return Ok(reply),
            CustodyReceipt::Taken(None) | CustodyReceipt::Unavailable => {
                // A bare release is not a decision. Wait for a direct
                // replay, or let the short-lived release marker expire.
                let delay = if matches!(receipt, CustodyReceipt::Taken(_)) { LIFETIME } else { Duration::from_secs(60) };
                self.held.defer(peer, &request, delay);
                return Err(Failed::Unanswered(Error::Unreachable));
            }
            CustodyReceipt::Held(until) => {
                self.held.remember(peer, &request, CustodyStatus::Held(until));
                if known.is_none() && self.direct_route(&peer) && self.sleeping_rental(&peer) {
                    let _ = self.attempt(peer, demand);
                }
            }
            CustodyReceipt::Missing => {
                if !self.held.recover(peer, &request) {
                    self.held.sent.lock().unwrap().remove(&key(peer, &request));
                }
            }
            CustodyReceipt::Unsupported => {}
        }
        let result = self.request_validated(peer, request.clone(), wait).await;
        if matches!(result, Err(Failed::Unsent(_))) && !self.answering(&peer) {
            // A missing copy followed by no handoff is still missing.
            // An older relay cannot tell us, so keep that case uncertain.
            if matches!(receipt, CustodyReceipt::Missing) {
                self.held.remember(peer, &request, CustodyStatus::Refused);
            } else {
                self.held.defer(peer, &request, Duration::from_secs(60));
            }
        }
        result
    }

    pub(super) async fn check_held(&self, peer: ComputerKey, check: Question) {
        if !self.receive_custody
            || self.address(peer, &check.setup).is_err()
            || decode_exact::<32>(&check.operation).is_none()
            || decode_exact::<32>(&check.digest).is_none()
            || decode_exact::<16>(&check.nonce).is_none()
        {
            return;
        }
        let key = (peer, check.setup, check.operation);
        let reply = {
            let mut rows = self.held.received.lock().unwrap();
            trim(&mut rows);
            match rows.get(&key) {
                Some(Received {
                    digest,
                    result: Ok(reply),
                    ..
                }) => {
                    if *digest != check.digest {
                        return;
                    }
                    reply.clone()
                }
                _ => {
                    rows.insert(
                        key,
                        Received {
                            digest: check.digest,
                            until: Instant::now() + LIFETIME,
                            result: Err(check.nonce),
                        },
                    );
                    return;
                }
            }
        };
        self.answer_held(key, check.nonce, reply).await;
    }

    pub(super) async fn decided(&self, incoming: &Incoming, reply: Reply) {
        let key = key(incoming.peer, &incoming.request);
        let digest = digest(&incoming.request);
        let previous = {
            let mut rows = self.held.received.lock().unwrap();
            trim(&mut rows);
            rows.insert(
                key.clone(),
                Received {
                    digest: digest.clone(),
                    until: Instant::now() + LIFETIME,
                    result: Ok(reply.clone()),
                },
            )
        };
        if let Some(Received {
            digest: asked,
            result: Err(nonce),
            ..
        }) = previous
            && digest == asked
        {
            self.answer_held(key, nonce, reply).await;
        }
    }

    async fn answer_held(&self, (peer, setup, operation): Key, nonce: String, reply: Reply) {
        let (Some(relay), Ok((_, host))) = (&self.relay, self.address(peer, &setup)) else {
            return;
        };
        let answer = ReplyPacket {
            nonce,
            to: peer,
            setup,
            operation,
            reply,
        };
        if let Some(mails) = work_queue_mails(json!({"ownerReply":answer}), self.reader.now()) {
            for mail in mails {
                let _ = relay.sender.mail(host.clone(), mail).await;
            }
        }
    }
}

fn trim(rows: &mut BTreeMap<Key, Received>) {
    let now = Instant::now();
    rows.retain(|_, r| r.until > now);
    // The relay holds at most 32 operations per setup, including released rows.
    if rows.len() >= 64
        && let Some(key) = rows
            .iter()
            .min_by_key(|(_, r)| r.until)
            .map(|(k, _)| k.clone())
    {
        rows.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{directory::Roster, session::ComputerKind, setup_lists::ResidentPeers};
    use std::sync::atomic::{AtomicI64, Ordering};

    #[derive(Default)]
    struct Expired(std::sync::atomic::AtomicUsize);

    impl Custody for Expired {
        fn receipt<'a>(&'a self, _: ComputerKey, _: &'a Request) -> CustodyFuture<'a, CustodyReceipt> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { CustodyReceipt::Missing })
        }
        fn hold<'a>(&'a self, _: ComputerKey, _: &'a Request, _: bool) -> CustodyFuture<'a, (CustodyStatus, HoldWake)> {
            Box::pin(async { (CustodyStatus::Held(Instant::now() + LIFETIME), HoldWake::Refused) })
        }
        fn take(&self) -> CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, Error>> { unreachable!() }
        fn ack<'a>(&'a self, _: ComputerKey, _: &'a str) -> CustodyFuture<'a, ()> { unreachable!() }
    }

    async fn expired_hold(home: &std::path::Path) -> (Handle, ComputerKey, Request, Arc<Expired>) {
        let peer = [7; 32];
        let roster = Roster {
            here: Some([1; 32]), name: "Here".into(), main: Some([1; 32]),
            members: vec![Member { id: None, key: peer, name: "Guest".into(), address: Some([8; 16]), kind: ComputerKind::Machine }],
        };
        let peers = ResidentPeers::start(home, roster, None, None, Arc::new(|| 1_800_000_000_000)).await.unwrap();
        let devices = Devices::load(home, "Here".into(), ComputerKind::Machine).await.unwrap().devices;
        let relay = Arc::new(Expired::default());
        let owner = Handle::new(peers.reader().with_delivery_socket(true), None, devices, || SetupState {
            id: Some(format!("set_{}", encode(&[1; 16]))), grants_current: true, ..Default::default()
        }).with_custody(Some(relay.clone()), false, |_, _| true);
        let request = Request {
            setup: format!("set_{}", encode(&[1; 16])), session: "ses_waiting".into(),
            operation: encode(&[9; 32]), submitter: Submitter::Computer,
            action: Action::Submit { draft: json!({"id":"msg_expired"}) },
        };
        assert!(matches!(owner.request(peer, request.clone(), AGAIN).await, Err(Failed::Custody(_))));
        // Expire the relay's copy while the sender's start reservation is still in force.
        tokio::time::pause();
        tokio::time::advance(LIFETIME + AGAIN).await;
        (owner, peer, request, relay)
    }

    #[tokio::test]
    async fn an_ended_plan_does_not_poll_for_an_expired_hold() {
        let home = tempfile::tempdir().unwrap();
        let (owner, peer, request, relay) = expired_hold(home.path()).await;
        let ended = owner.with_ended_rentals(|_, _| true);
        for _ in 0..10 {
            assert!(ended.resume_delivery(peer, request.clone(), AGAIN).await.is_err());
            tokio::time::advance(AGAIN).await;
        }
        assert_eq!(relay.0.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_missing_hold_can_go_direct_while_starts_are_paused() {
        let home = tempfile::tempdir().unwrap();
        let (owner, peer, request, relay) = expired_hold(home.path()).await;
        assert!(matches!(owner.resume_delivery(peer, request.clone(), AGAIN).await, Err(Failed::Unsent(_))));
        assert!(matches!(owner.held.plan(peer, &request, true, true, true), Plan::Send),
            "the guest has no draft to check");
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(61)).await;
            assert!(owner.resume_delivery(peer, request.clone(), AGAIN).await.is_err());
        }
        assert_eq!(relay.0.load(Ordering::SeqCst), 1, "no new copy went to the relay");
    }

    #[tokio::test]
    async fn a_known_miss_waits_for_the_open_in_progress_without_uploading_again() {
        let home = tempfile::tempdir().unwrap();
        let (owner, peer, request, relay) = expired_hold(home.path()).await;
        assert!(matches!(owner.resume_delivery(peer, request.clone(), AGAIN).await, Err(Failed::Unsent(_))));
        let (_, opening) = owner.schedule(peer, Demand::Direct).unwrap();
        opening.unwrap().send(Some(true)).unwrap();
        // The plan refresh is visible to the lane before the owner announces itself.
        assert!(matches!(owner.resume_delivery(peer, request.clone(), AGAIN).await, Err(Failed::Unsent(_))),
            "a direct open should not upload the expired draft again");
        assert_eq!(relay.0.load(Ordering::SeqCst), 1);
        assert!(matches!(owner.held.plan(peer, &request, true, true, true), Plan::Send));
    }

    struct Holds(Mutex<Vec<String>>);
    impl Custody for Holds {
        fn hold<'a>(&'a self, _: ComputerKey, r: &'a Request, _: bool) -> CustodyFuture<'a, (CustodyStatus, crate::ownership::HoldWake)> {
            self.0.lock().unwrap().push(r.operation.clone());
            Box::pin(async move {
                if r.operation == encode(&[3; 32]) {
                    (CustodyStatus::Unknown, HoldWake::Unavailable)
                } else {
                    (CustodyStatus::Held(Instant::now() + LIFETIME), HoldWake::Accepted)
                }
            })
        }
        fn take(&self) -> CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, Error>> {
            unreachable!()
        }
        fn ack<'a>(&'a self, _: ComputerKey, _: &'a str) -> CustodyFuture<'a, ()> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn ten_messages_share_each_expiry_and_a_lost_answer_gets_one_quick_retry() {
        let folder = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicI64::new(1_800_000_000_000));
        let now = clock.clone();
        let peer = [7; 32];
        let roster = Roster {
            here: Some([1; 32]),
            name: "Here".into(),
            main: Some([1; 32]),
            members: vec![Member {
                id: None,
                key: peer,
                name: "Guest".into(),
                address: Some([8; 16]),
                kind: ComputerKind::Machine,
            }],
        };
        let peers = ResidentPeers::start(
            folder.path(),
            roster,
            None,
            None,
            Arc::new(move || now.load(Ordering::SeqCst)),
        )
        .await
        .unwrap();
        let devices = Devices::load(folder.path(), "Here".into(), ComputerKind::Machine)
            .await
            .unwrap()
            .devices;
        let setup = format!("set_{}", encode(&[1; 16]));
        let request = |n| Request {
            setup: setup.clone(),
            session: "ses_waiting".into(),
            operation: encode(&[n; 32]),
            submitter: Submitter::Computer,
            action: Action::Submit {
                draft: json!({"id":format!("msg_waiting{n}")}),
            },
        };
        let holds = Arc::new(Holds(Mutex::default()));
        let owner = Handle::new(peers.reader().with_delivery_socket(true), None, devices, || SetupState {
            id: Some(format!("set_{}", encode(&[1; 16]))),
            grants_current: true,
            ..Default::default()
        })
        .with_custody(Some(holds.clone()), false, |_, _| true);
        let count = || holds.0.lock().unwrap().len();
        async fn advance(clock: &AtomicI64, seconds: i64) {
            clock.fetch_add(seconds * 1000, Ordering::SeqCst);
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(seconds as u64)).await;
            tokio::time::resume();
        }
        for round in 1..=4 {
            for n in 10..20 {
                assert!(matches!(
                    owner.hold_if_rental(peer, &request(n)).await,
                    CustodyStatus::Held(_)
                ));
            }
            for n in 10..20 {
                assert!(matches!(
                    owner.hold_if_rental(peer, &request(n)).await,
                    CustodyStatus::Held(_)
                ));
            }
            let ended = owner.clone().with_ended_rentals(|_, _| true);
            assert!(matches!(
                ended.request(peer, request(10), AGAIN).await,
                Err(Failed::Custody(_))
            ));
            assert_eq!(count(), round * 10);
            assert!(!owner.held.batch_ending(peer, &request(25)));
            advance(&clock, 250).await;
            assert!(owner.held.batch_ending(peer, &request(25)));
            advance(&clock, 51).await;
        }
        // The fourth reservation is for ten minutes, despite the five-minute TTL.
        assert_eq!(
            owner.hold_if_rental(peer, &request(10)).await,
            CustodyStatus::Refused
        );
        assert_eq!(count(), 40);
        owner.delivery_waiting([(peer, clock.load(Ordering::SeqCst) as u64)].into());
        let lost = request(3);
        assert_eq!(
            owner.hold_if_rental(peer, &lost).await,
            CustodyStatus::Unknown
        );
        assert_eq!(
            owner.hold_if_rental(peer, &lost).await,
            CustodyStatus::Unknown
        );
        assert_eq!(count(), 41);
        advance(&clock, 6).await;
        assert_eq!(
            owner.hold_if_rental(peer, &lost).await,
            CustodyStatus::Unknown
        );
        advance(&clock, 6).await;
        owner.hold_if_rental(peer, &lost).await;
        assert_eq!(count(), 42);
        advance(&clock, 49).await;
        assert_eq!(
            owner.hold_if_rental(peer, &lost).await,
            CustodyStatus::Unknown
        );
        assert_eq!(count(), 43);
    }
}
