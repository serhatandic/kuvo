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
        }));
    }
}

impl ownership::Custody for Current {
    fn wake(&self, peer: ComputerKey) -> ownership::CustodyFuture<'_, bool> {
        let client = self.0.borrow().clone();
        Box::pin(async move { client.wake(peer).await })
    }

    fn hold<'a>(&'a self, peer: ComputerKey, request: &'a Request) -> ownership::CustodyFuture<'a, CustodyStatus> {
        let client = self.0.borrow().clone();
        Box::pin(async move { client.hold(peer, request).await })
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
    fn take(&self) -> ownership::CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, ownership::Error>> {
        Box::pin(async move {
            let answer = self.send(json!({"action":"take"})).await;
            let rows = answer.as_ref().and_then(|answer| answer["messages"].as_array()).ok_or(ownership::Error::Offline)?;
            for row in rows {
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
                    return Ok(Some((peer, request)));
                }
                // An authenticated sender gave a malformed envelope; it cannot be an owner request.
                self.remove(peer, id).await;
            }
            Ok(None)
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

#[cfg(test)]
mod tests {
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
