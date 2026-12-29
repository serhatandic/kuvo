//! Signed short-lived relay custody for a conversation's already durable owner request.
use ed25519_dalek::{Signer, SigningKey};
use kuvo_peers::{
    directory::ComputerKey,
    ownership::{self, CustodyReceipt, CustodyStatus, HoldWake, Reply, Request},
};
use kuvo_wire::{
    frames::{self, Kind},
    keys::{decode, decode_exact, encode},
    mail::Envelope,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::{Arc, Mutex}, time::Duration};
use tokio::time::Instant;

const DOMAIN: &[u8] = b"kuvo-link custody v1\0";
const LIMIT: usize = 24 * 1024;
const DECISION: usize = 4096;
/// Handles outlive the standalone setup. Each request uses one complete
/// snapshot for both sealing and signing, including after a re-enrollment.
pub(crate) struct Current(tokio::sync::watch::Sender<Arc<Client>>);

impl Current {
    pub fn select(&self, setup: &str, identity: &crate::model::Identity) {
        let current = self.0.borrow().clone();
        self.0.send_replace(Arc::new(Client {
            setup: setup.to_owned(),
            computer: identity.public.clone(),
            key: identity.key,
            seed: identity.seed,
            endpoint: current.endpoint.clone(),
            http: current.http.clone(),
            head: Mutex::default(),
            cutoffs: Mutex::default(),
        }));
    }
}

impl ownership::Custody for Current {
    fn receipt<'a>(&'a self, peer: ComputerKey, request: &'a Request) -> ownership::CustodyFuture<'a, CustodyReceipt> {
        let client = self.0.borrow().clone();
        Box::pin(async move { client.receipt(peer, request).await })
    }

    fn acknowledge<'a>(&'a self, peer: ComputerKey, request: &'a Request, reply: &'a Reply) -> ownership::CustodyFuture<'a, ()> {
        let client = self.0.borrow().clone();
        Box::pin(async move { client.acknowledge(peer, request, reply).await })
    }

    fn wake(&self, peer: ComputerKey) -> ownership::CustodyFuture<'_, bool> {
        let client = self.0.borrow().clone();
        Box::pin(async move { client.wake(peer).await })
    }

    fn hold<'a>(&'a self, peer: ComputerKey, request: &'a Request, wake: bool) -> ownership::CustodyFuture<'a, (CustodyStatus, HoldWake)> {
        let client = self.0.borrow().clone();
        Box::pin(async move { client.hold(peer, request, wake).await })
    }

    fn take(&self) -> ownership::CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, ownership::Error>> {
        let client = self.0.borrow().clone();
        Box::pin(async move { client.take().await })
    }

    fn ack<'a>(&'a self, peer: ComputerKey, operation: &'a str) -> ownership::CustodyFuture<'a, ()> {
        let client = self.0.borrow().clone();
        Box::pin(async move { client.ack(peer, operation).await })
    }
}

#[derive(Clone, serde::Serialize, PartialEq)]
struct Head {
    sender: String,
    id: String,
    expires: u64,
}

enum Taking {
    Open(Head),
    Releasing(Head, Option<String>),
}

struct Client {
    setup: String,
    computer: String,
    key: [u8; 32],
    seed: [u8; 32],
    endpoint: reqwest::Url,
    http: reqwest::Client,
    head: Mutex<Option<Taking>>,
    cutoffs: Mutex<BTreeMap<u64, Instant>>,
}

pub(crate) fn client(
    setup: String,
    relay: &str,
    identity: &crate::model::Identity,
    name: &str,
) -> Option<Arc<Current>> {
    if !crate::relay_allowed(relay) { return None; }
    let url = reqwest::Url::parse(relay).ok()?;
    let mut endpoint = match url.scheme() {
        "ws" => reqwest::Url::parse(&format!("http{}", &url.as_str()[2..])),
        "wss" => reqwest::Url::parse(&format!("https{}", &url.as_str()[3..])),
        _ => return None,
    }
    .ok()?;
    endpoint.set_path("/custody");
    endpoint.set_query(None);
    endpoint.set_fragment(None);
    let http = http(name)?;
    let client = Arc::new(Client {
        setup,
        computer: identity.public.clone(),
        key: identity.key,
        seed: identity.seed,
        endpoint,
        http,
        head: Mutex::default(),
        cutoffs: Mutex::default(),
    });
    Some(Arc::new(Current(tokio::sync::watch::Sender::new(client))))
}

/// (The relay sits behind a proxy that may turn away requests naming no client.)
fn http(name: &str) -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .user_agent(name)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .ok()
}

/// The relay checked the signed timestamp within 30 seconds of its clock.
/// Therefore at most this much time can be left when the reply arrives.
/// Remember one monotonic deadline for the whole batch, including a retry
/// after a lost answer. A local clock ahead of the relay cannot cause a loop.
fn cutoff(batch: &mut BTreeMap<u64, Instant>, at: u64, expires: u64, now: Instant) -> CustodyStatus {
    let left = expires.saturating_sub(at.saturating_sub(30_000)).min(300_000);
    if left == 0 {
        return CustodyStatus::Unknown;
    }
    batch.retain(|_, until| *until > now);
    let until = batch.entry(expires).or_insert(now + Duration::from_millis(left));
    CustodyStatus::Held(*until)
}

impl Client {
    fn signed(&self, mut body: Value, at: u64) -> Option<reqwest::RequestBuilder> {
        body["setup"] = json!(self.setup);
        body["computer"] = json!(self.computer);
        body["at"] = json!(at);
        let data = serde_json::to_vec(&body).ok()?;
        let signature = SigningKey::from_bytes(&self.seed).sign(&[DOMAIN, &data].concat());
        let envelope = json!({"json":String::from_utf8(data).ok()?,"signature":encode(&signature.to_bytes())});
        Some(self.http.post(self.endpoint.clone()).json(&envelope))
    }
    async fn read(mut response: reqwest::Response) -> Option<Value> {
        const MAX_REPLY: usize = 400 * 1024;
        if response
            .content_length()
            .is_some_and(|len| len > MAX_REPLY as u64)
        {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len() + chunk.len() > MAX_REPLY {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).ok()
    }
    async fn send(&self, body: Value) -> Option<Value> {
        Self::read(
            self.signed(body, crate::lease::wall())?
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?,
        )
        .await
    }
    fn seal_reply(&self, peer: &ComputerKey, request: &Request, reply: &Reply) -> Option<String> {
        if request.setup != self.setup { return None; }
        let decision = json!({"custodyReceipt":{
            "setup":self.setup, "sender":encode(peer), "recipient":self.computer,
            "operation":request.operation, "digest":encode(&kuvo_wire::json::digest(&json!(request))),
            "reply":reply,
        }});
        let bytes = Envelope(decision.as_object()?.clone()).seal(&self.key, peer).ok()?;
        (bytes.len() <= DECISION).then(|| encode(&bytes))
    }

    fn open_reply(&self, peer: &ComputerKey, request: &Request, sealed: &str) -> Option<Reply> {
        if request.setup != self.setup || sealed.len() > DECISION * 4 / 3 + 2 { return None; }
        let bytes = decode(sealed)?;
        if bytes.len() > DECISION { return None; }
        let (Kind::Mail, 0, body) = frames::read_frame(&bytes)? else { return None };
        let envelope = Envelope::open(body, &self.key, peer).ok()?;
        let row = envelope.0.get("custodyReceipt")?;
        if row["setup"] != self.setup || row["sender"] != self.computer || row["recipient"] != encode(peer)
            || row["operation"] != request.operation
            || row["digest"] != encode(&kuvo_wire::json::digest(&json!(request)))
        {
            return None;
        }
        let reply: Reply = serde_json::from_value(row["reply"].clone()).ok()?;
        ((200..300).contains(&reply.status) || reply.status == 403).then_some(reply)
    }

    async fn release(&self, head: Head, receipt: Option<String>) -> bool {
        // A lost answer retries the same signed action with the original
        // sealed decision. A bare take marker must never replace it.
        let mut body = json!({"action":"ack","sender":head.sender,"id":head.id});
        if let Some(value) = &receipt { body["receipt"] = json!(value); }
        *self.head.lock().unwrap() = Some(Taking::Releasing(head, receipt));
        let released = self.send(body).await.is_some_and(|answer| answer["acknowledged"] == true);
        if released {
            *self.head.lock().unwrap() = None;
        }
        released
    }
}

fn hold_body(peer: &ComputerKey, operation: &str, sealed: &[u8], wake: bool) -> Value {
    let mut body = json!({"action":"hold","recipient":encode(peer),"id":operation,"payload":encode(sealed)});
    if !wake { body["wake"] = json!(false); }
    body
}

impl ownership::Custody for Client {
    fn receipt<'a>(&'a self, peer: ComputerKey, request: &'a Request) -> ownership::CustodyFuture<'a, CustodyReceipt> {
        Box::pin(async move {
            if request.setup != self.setup { return CustodyReceipt::Unavailable; }
            let at = crate::lease::wall();
            let body = json!({"action":"receipt","recipient":encode(&peer),"id":request.operation});
            let Some(call) = self.signed(body, at) else { return CustodyReceipt::Unavailable };
            let Ok(response) = call.send().await else { return CustodyReceipt::Unavailable };
            // Relays predating receipt lookup reject an unknown action.
            if matches!(response.status().as_u16(), 400 | 404) { return CustodyReceipt::Unsupported; }
            if !response.status().is_success() { return CustodyReceipt::Unavailable; }
            let Some(answer) = Self::read(response).await else { return CustodyReceipt::Unavailable };
            match answer["state"].as_str() {
                Some("taken") => CustodyReceipt::Taken(answer["receipt"].as_str()
                    .and_then(|sealed| self.open_reply(&peer, request, sealed))),
                Some("held") => match answer["expires"].as_u64().map(|expires|
                    cutoff(&mut self.cutoffs.lock().unwrap(), at, expires, Instant::now()))
                {
                    Some(CustodyStatus::Held(until)) => CustodyReceipt::Held(until),
                    _ => CustodyReceipt::Unavailable,
                },
                Some("missing") => CustodyReceipt::Missing,
                _ => CustodyReceipt::Unavailable,
            }
        })
    }

    fn acknowledge<'a>(&'a self, peer: ComputerKey, request: &'a Request, reply: &'a Reply) -> ownership::CustodyFuture<'a, ()> {
        Box::pin(async move {
            let head = match &*self.head.lock().unwrap() {
                Some(Taking::Open(head)) if head.sender == encode(&peer) && head.id == request.operation => head.clone(),
                _ => return,
            };
            self.release(head, self.seal_reply(&peer, request, reply)).await;
        })
    }


    fn wake(&self, peer: ComputerKey) -> ownership::CustodyFuture<'_, bool> {
        Box::pin(async move {
            self.send(json!({"action":"wake","recipient":encode(&peer)})).await.is_some_and(|answer| answer["accepted"] == true)
        })
    }
    fn hold<'a>(
        &'a self,
        peer: ComputerKey,
        request: &'a Request,
        wake: bool,
    ) -> ownership::CustodyFuture<'a, (CustodyStatus, HoldWake)> {
        Box::pin(async move {
            if request.setup != self.setup {
                return (CustodyStatus::Refused, HoldWake::Unavailable);
            }
            let Some(fields) = json!({"custodyRequest":request}).as_object().cloned() else {
                return (CustodyStatus::Refused, HoldWake::Unavailable);
            };
            let Ok(sealed) = Envelope(fields).seal(&self.key, &peer) else {
                return (CustodyStatus::Refused, HoldWake::Unavailable);
            };
            if sealed.len() > LIMIT {
                return (CustodyStatus::Refused, HoldWake::Unavailable);
            }
            let at = crate::lease::wall();
            let body = hold_body(&peer, &request.operation, &sealed, wake);
            let Some(request) = self.signed(body, at) else { return (CustodyStatus::Refused, HoldWake::Unavailable) };
            let Ok(response) = request.send().await else {
                return (CustodyStatus::Unknown, HoldWake::Unavailable);
            };
            if response.status().is_client_error() {
                return (CustodyStatus::Refused, HoldWake::Unavailable);
            }
            let duplicate = response.status() == reqwest::StatusCode::OK;
            if response.status().is_success()
                && let Some(answer) = Self::read(response).await
                && answer["held"] == true
                && let Some(expires) = answer["expires"].as_u64()
            {
                let result = if duplicate {
                    HoldWake::Duplicate
                } else {
                    match answer["wake"].as_str() {
                        Some("accepted") => HoldWake::Accepted,
                        Some("refused") => HoldWake::Refused,
                        Some("unavailable") => HoldWake::Unavailable,
                        // Older relays acknowledged custody before asking for a start.
                        _ => HoldWake::Pending,
                    }
                };
                (cutoff(&mut self.cutoffs.lock().unwrap(), at, expires, Instant::now()), result)
            } else {
                (CustodyStatus::Unknown, HoldWake::Unavailable)
            }
        })
    }
    fn take(&self) -> ownership::CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, ownership::Error>> {
        Box::pin(async move {
            // A lost ack can leave the committed head at the relay. Release
            // it by marker and fetch the next row without waiting a retry.
            // Bound the work even if the relay keeps returning the same row.
            let pending = match &*self.head.lock().unwrap() {
                Some(Taking::Releasing(head, receipt)) => Some((head.clone(), receipt.clone())),
                _ => None,
            };
            if let Some((head, receipt)) = pending && !self.release(head, receipt).await {
                return Err(ownership::Error::Offline);
            }
            for _ in 0..2 {
                let answer = self.send(json!({"action":"take","head":null})).await;
                let rows = answer.as_ref().and_then(|answer| answer["messages"].as_array()).ok_or(ownership::Error::Offline)?;
                if rows.is_empty() {
                    *self.head.lock().unwrap() = None;
                    return Ok(None);
                }
                // Always examine just the head, even with an older relay.
                let row = &rows[0];
                let (Some(peer), Some(id)) = (
                    row["sender"].as_str().and_then(decode_exact::<32>),
                    row["id"].as_str(),
                ) else {
                    return Err(ownership::Error::Invalid);
                };
                let expires = row["expires"].as_u64().ok_or(ownership::Error::Invalid)?;
                let head = Head { sender:encode(&peer), id:id.to_owned(), expires };
                if !row["payload"].is_string() { return Err(ownership::Error::Invalid) }
                let request = row["payload"]
                    .as_str()
                    .and_then(decode)
                    .filter(|bytes| bytes.len() <= LIMIT)
                    .and_then(|bytes| {
                        let (Kind::Mail, 0, body) = frames::read_frame(&bytes)? else {
                            return None;
                        };
                        let envelope = Envelope::open(body, &self.key, &peer).ok()?;
                        serde_json::from_value::<Request>(envelope.0.get("custodyRequest")?.clone())
                            .ok()
                    });
                if let Some(request) = request.filter(|request| {
                    request.setup == self.setup
                        && request.operation == id
                        && request.validate().is_ok()
                        && matches!(
                            &request.action,
                            ownership::Action::Deliver { .. } | ownership::Action::Submit { .. }
                        )
                }) {
                    *self.head.lock().unwrap() = Some(Taking::Open(head));
                    return Ok(Some((peer, request)));
                }
                // An authenticated sender gave a malformed envelope; it cannot be an owner request.
                if !self.release(head, None).await { return Err(ownership::Error::Offline) }
            }
            Err(ownership::Error::Invalid)
        })
    }
    fn ack<'a>(
        &'a self,
        peer: ComputerKey,
        operation: &'a str,
    ) -> ownership::CustodyFuture<'a, ()> {
        Box::pin(async move {
            let head = match &*self.head.lock().unwrap() {
                Some(Taking::Open(head)) if head.sender == encode(&peer) && head.id == operation => head.clone(),
                _ => return,
            };
            self.release(head, None).await;
        })
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_hold_without_a_start_costs_only_the_flag() {
        use super::*;
        let client = Client {
            setup: format!("set_{}", encode(&[4; 16])),
            computer: encode(&[1; 32]),
            key: [2; 32], seed: [3; 32],
            endpoint: reqwest::Url::parse("http://localhost/custody").unwrap(),
            http: http("Kuvo/test").unwrap(),
            head: Mutex::default(), cutoffs: Mutex::default(),
        };
        let peer = [5; 32];
        let bytes = |body| {
            let request = client.signed(body, 1_800_000_000_000).unwrap().build().unwrap();
            request.body().unwrap().as_bytes().unwrap().len()
        };
        let hold = |wake| hold_body(&peer, &encode(&[6; 32]), &vec![7; LIMIT], wake);
        assert_eq!(bytes(hold(true)), 33_158);
        assert_eq!(bytes(hold(false)), 33_173);
        assert_eq!(bytes(json!({"action":"wake","recipient":encode(&peer)})), 318);
    }

    #[tokio::test]
    async fn only_the_owner_decision_for_this_request_can_finish_it() {
        use super::*;
        use kuvo_wire::keys::Identity;
        let public = |key| Identity::from_bytes(key, [3; 32]).public();
        let client = |key| Client {
            setup: format!("set_{}", encode(&[4; 16])), computer: encode(&public(key)),
            key, seed: [3; 32], endpoint: reqwest::Url::parse("http://localhost/custody").unwrap(),
            http: http("Kuvo/test").unwrap(), head: Mutex::default(), cutoffs: Mutex::default(),
        };
        let (sender, owner) = (client([1; 32]), client([2; 32]));
        let (from, to) = (public(sender.key), public(owner.key));
        let at = 1_800_000_000_000u64;
        let mut request = Request {
            setup: sender.setup.clone(), session: "ses_ready".into(), operation: encode(&[7; 32]),
            submitter: ownership::Submitter::Computer,
            action: ownership::Action::Submit { draft: json!({"id":"msg_ready", "text":"a".repeat(20_000)}) },
        };
        let decision = Reply { status: 200, body: json!({"message":"msg_ready", "acceptedAt":at}) };
        let sealed = owner.seal_reply(&from, &request, &decision).unwrap();
        let bytes = |client: &Client, body| client.signed(body, at).unwrap().build().unwrap()
            .body().unwrap().as_bytes().unwrap().len();
        assert_eq!(bytes(&owner, json!({"action":"ack","id":request.operation,"sender":sender.computer,"receipt":sealed})), 966);
        assert_eq!(bytes(&sender, json!({"action":"receipt","id":request.operation,"recipient":owner.computer})), 376);
        assert_eq!(serde_json::to_vec(&json!({"state":"taken","receipt":sealed})).unwrap().len(), 610);
        assert_eq!(sender.open_reply(&to, &request, &sealed), Some(decision));
        assert_eq!(sender.open_reply(&from, &request, &sealed), None);
        assert_eq!(owner.open_reply(&from, &request, &sealed), None);
        request.session = "ses_different".into();
        assert_eq!(sender.open_reply(&to, &request, &sealed), None);
    }

    #[test]
    fn a_fast_clock_never_reopens_a_live_hold() {
        use super::*;
        let now = Instant::now();
        let mut batch = BTreeMap::new();
        let expires = 1_800_000_300_000;
        let held = CustodyStatus::Held(now + Duration::from_secs(300));
        assert_eq!(cutoff(&mut batch, expires - 290_000, expires, now), held);
        // Even the last operation in a batch has the first one's cutoff.
        assert_eq!(cutoff(&mut batch, expires, expires, now + Duration::from_secs(290)), held);
        // The first answer after restarting at the same point can be late,
        // but it must still cover the remaining ten seconds.
        let fresh = &mut BTreeMap::new();
        assert_eq!(cutoff(fresh, expires, expires, now), CustodyStatus::Held(now + Duration::from_secs(30)));
        assert_eq!(cutoff(fresh, expires + 30_001, expires, now), CustodyStatus::Unknown);
    }

    #[test]
    fn it_names_itself_to_the_relay() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut buffer).unwrap();
                if n == 0 { break; }
                request.extend_from_slice(&buffer[..n]);
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").unwrap();
            String::from_utf8_lossy(&request).to_lowercase().lines().any(|line| line == "user-agent: kuvo/0.8.1")
        });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async { super::http("Kuvo/0.8.1").unwrap().post(url).body("{}").send().await.unwrap() });
        assert!(server.join().unwrap(), "custody calls name their client");
    }
}
