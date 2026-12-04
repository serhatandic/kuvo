//! Signed short-lived relay custody for a conversation's already durable owner request.
use ed25519_dalek::{Signer, SigningKey};
use kuvo_peers::{
    directory::ComputerKey,
    ownership::{self, CustodyStatus, Request},
};
use kuvo_wire::{
    frames::{self, Kind},
    keys::{decode, decode_exact, encode},
    mail::Envelope,
};
use serde_json::{Value, json};
use std::sync::Arc;

const DOMAIN: &[u8] = b"kuvo-link custody v1\0";
const LIMIT: usize = 24 * 1024;
struct Client {
    setup: String,
    computer: String,
    key: [u8; 32],
    seed: [u8; 32],
    endpoint: reqwest::Url,
    http: reqwest::Client,
}

pub(crate) fn client(
    setup: String,
    relay: &str,
    identity: &crate::model::Identity,
) -> Option<Arc<dyn ownership::Custody>> {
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
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .ok()?;
    Some(Arc::new(Client {
        setup,
        computer: identity.public.clone(),
        key: identity.key,
        seed: identity.seed,
        endpoint,
        http,
    }))
}

impl Client {
    fn signed(&self, mut body: Value) -> Option<reqwest::RequestBuilder> {
        body["setup"] = json!(self.setup);
        body["computer"] = json!(self.computer);
        body["at"] = json!(crate::lease::wall());
        let data = serde_json::to_vec(&body).ok()?;
        let signature = SigningKey::from_bytes(&self.seed).sign(&[DOMAIN, &data].concat());
        Some(
            self.http
                .post(self.endpoint.clone())
                .json(&json!({"data":encode(&data),"signature":encode(&signature.to_bytes())})),
        )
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
            self.signed(body)?
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?,
        )
        .await
    }
    async fn remove(&self, peer: ComputerKey, operation: &str) {
        let _ = self
            .send(json!({"action":"ack","sender":encode(&peer),"id":operation}))
            .await;
    }
}

impl ownership::Custody for Client {
    fn wake(&self, peer: ComputerKey) -> ownership::CustodyFuture<'_, bool> {
        Box::pin(async move {
            self.send(json!({"action":"wake","recipient":encode(&peer)})).await.is_some_and(|answer| answer["accepted"] == true)
        })
    }
    fn hold<'a>(
        &'a self,
        peer: ComputerKey,
        request: &'a Request,
    ) -> ownership::CustodyFuture<'a, CustodyStatus> {
        Box::pin(async move {
            if request.setup != self.setup {
                return CustodyStatus::Refused;
            }
            let Some(fields) = json!({"custodyRequest":request}).as_object().cloned() else {
                return CustodyStatus::Refused;
            };
            let Ok(sealed) = Envelope(fields).seal(&self.key, &peer) else {
                return CustodyStatus::Refused;
            };
            if sealed.len() > LIMIT {
                return CustodyStatus::Refused;
            }
            let Some(request) = self.signed(json!({"action":"hold","recipient":encode(&peer),"id":request.operation,"payload":encode(&sealed)})) else { return CustodyStatus::Refused };
            let Ok(response) = request.send().await else {
                return CustodyStatus::Unknown;
            };
            if response.status().is_client_error() {
                return CustodyStatus::Refused;
            }
            if response.status().is_success()
                && Self::read(response)
                    .await
                    .is_some_and(|answer| answer["held"] == true)
            {
                CustodyStatus::Held
            } else {
                CustodyStatus::Unknown
            }
        })
    }
    fn take(&self) -> ownership::CustodyFuture<'_, Option<(ComputerKey, Request)>> {
        Box::pin(async move {
            let answer = self.send(json!({"action":"take"})).await?;
            for row in answer["messages"].as_array()? {
                let (Some(peer), Some(id)) = (
                    row["sender"].as_str().and_then(decode_exact::<32>),
                    row["id"].as_str(),
                ) else {
                    continue;
                };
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
                    return Some((peer, request));
                }
                // An authenticated sender gave a malformed envelope; it cannot be an owner request.
                self.remove(peer, id).await;
            }
            None
        })
    }
    fn ack<'a>(
        &'a self,
        peer: ComputerKey,
        operation: &'a str,
    ) -> ownership::CustodyFuture<'a, ()> {
        Box::pin(self.remove(peer, operation))
    }
}
