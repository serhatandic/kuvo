//! The private invitation stays on the issuing computer until a decision. The relay
//! knows a lookup digest, two unrelated poll secrets, and, on approval only,
//! an invite sealed to the requesting installer's new key.
use hmac::{Hmac, Mac};
use kuvo_store::home::Home;
use kuvo_wire::{
    keys::{Identity, decode, decode_exact, encode},
    noise,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use super::{Code, INVITE_LIFETIME, hash};
use crate::{
    Error, SetupHandle, actor::Response, edits::Submitter, lease::wall, random,
    seed::source::Selection,
};

fn endpoint() -> Result<String, Error> {
    const LIVE: &str = "https://link.kuvo.run/setup-code";
    if kuvo_keeper::live_services::allows(LIVE) {
        return Ok(LIVE.into());
    }
    if let Ok(value) = std::env::var("KUVO_TEST_SETUP_PORT")
        && let Ok(port) = value.parse::<u16>()
    {
        return Ok(format!("http://127.0.0.1:{port}/setup-code"));
    }
    Err(problem(OFFLINE))
}

const ALPHABET: &[u8; 31] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const INVALID: &str = "That’s not a setup code. Check the letters and numbers and try again.";
const EXPIRED: &str = "That code is wrong or expired. Get a new one in Add a Computer.";
const USED: &str = "Someone already used that code. Get a new one in Add a Computer.";
const DENIED: &str = "The other computer denied this request. Check which computer you’re adding and get a new code.";
const LIMITED: &str = "Too many tries. Wait 15 minutes and get a new code in Add a Computer.";
const OFFLINE: &str =
    "Couldn’t check the code. Check your connection and get a new code in Add a Computer.";

fn problem(words: &str) -> Error {
    Error::Installer(words.to_owned())
}

// A prime modulus with distinct nonzero weights catches every substitution
// and every swap of distinct symbols, including the check character.
fn checksum(digits: &[u8]) -> u8 {
    (digits
        .iter()
        .enumerate()
        .map(|(i, d)| (i + 1) * usize::from(*d))
        .sum::<usize>()
        % 31) as u8
}

fn generate() -> Result<String, Error> {
    let mut digits = Vec::new();
    while digits.len() < 11 {
        let byte = random::<1>()?[0];
        if byte < 248 {
            digits.push(byte % 31);
        }
    }
    // Weight -1 for the last symbol.
    digits.push(checksum(&digits));
    Ok(digits
        .into_iter()
        .map(|d| ALPHABET[d as usize] as char)
        .collect())
}

fn grouped(code: &str) -> String {
    format!("{}-{}-{}", &code[..4], &code[4..8], &code[8..])
}

fn parse(text: &str) -> Result<String, Error> {
    let text = text.trim();
    let code = text.to_ascii_uppercase().replace('-', "");
    if code.len() != 12 || !code.is_ascii() {
        return Err(problem(INVALID));
    }
    if text.len() != 12 && !text.eq_ignore_ascii_case(&grouped(&code)) {
        return Err(problem(INVALID));
    }
    let mut digits = [0; 12];
    for (d, c) in digits.iter_mut().zip(code.bytes()) {
        *d = ALPHABET
            .iter()
            .position(|b| *b == c)
            .ok_or_else(|| problem(INVALID))? as u8;
    }
    if checksum(&digits[..11]) != digits[11] {
        return Err(problem(INVALID));
    }
    Ok(code)
}

fn index(code: &str) -> String {
    hash(&format!("kuvo short setup v1 {code}"))
}
fn public(key: [u8; 32]) -> [u8; 32] {
    Identity::from_bytes(key, [0; 32]).public()
}

fn proof(code: &str, key: &str, name: &str, system: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(code.as_bytes()).expect("HMAC accepts any key length");
    mac.update(format!("kuvo applicant v1\n{key}\n{name}\n{system}").as_bytes());
    mac
}

fn number(key: &str) -> String {
    let bytes = Sha256::digest(key);
    let n = u32::from_be_bytes(bytes[..4].try_into().unwrap()) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

#[derive(Clone)]
struct Relay {
    url: String,
    client: reqwest::Client,
}

impl Relay {
    fn new(url: &str) -> Result<Self, Error> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| problem(OFFLINE))?;
        Ok(Self {
            url: url.to_string(),
            client,
        })
    }

    async fn send(&self, body: Value) -> Result<Value, Error> {
        let mut response = self
            .client
            .post(&self.url)
            .json(&body)
            .send()
            .await
            .map_err(|_| problem(OFFLINE))?;
        if response.status().as_u16() == 429 {
            return Err(problem(LIMITED));
        }
        if !response.status().is_success() {
            return Err(problem(OFFLINE));
        }
        // A desktop claim needs no reply body. Older relays still send
        // the explicit waiting state and ignore the version.
        if response.status().as_u16() == 204 && body["action"] == "claim" && body["v"] == 2 {
            return Ok(json!({"state":"waiting"}));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| problem(OFFLINE))? {
            if bytes.len() + chunk.len() > 8192 {
                return Err(problem(OFFLINE));
            }
            bytes.extend_from_slice(&chunk);
        }
        let result: Value = serde_json::from_slice(&bytes).map_err(|_| problem(OFFLINE))?;
        match result["state"].as_str() {
            Some("expired") => Err(problem(EXPIRED)),
            Some("used") => Err(problem(USED)),
            Some("limited") => Err(problem(LIMITED)),
            Some("wrong") => Err(problem(INVALID)),
            Some("waiting" | "request" | "approved" | "denied") => Ok(result),
            _ => Err(problem(OFFLINE)),
        }
    }
}

struct Offer {
    code: String,
    invite: String,
    selection: Selection,
    expires: u64,
    owner: String,
    scope: (String, u64),
    by: Submitter,
    relay: Relay,
    // Only desktop requests which can be withdrawn need a check while shown.
    check: Mutex<Option<tokio::time::Instant>>,
}

#[derive(Clone, Default)]
pub(crate) struct Offers(Arc<Mutex<HashMap<String, Arc<Offer>>>>);

impl Offers {
    pub(crate) async fn start(
        &self,
        answer: &Value,
        selection: Selection,
        scope: Option<(String, u64)>,
        by: Submitter,
    ) -> Result<Value, Error> {
        let invite = field(answer, "code")?;
        let (full, _) = Code::read(invite).ok_or_else(|| problem(INVALID))?;
        let scope = scope
            .filter(|(id, _)| id == &full.setup)
            .ok_or_else(|| problem(EXPIRED))?;
        let expires = full.expires;
        let code = generate()?;
        let owner = encode(&random::<32>()?);
        let ticket = encode(&random::<32>()?);
        let relay = Relay::new(&endpoint()?)?;
        let result = relay
            .send(json!({"action":"register","id":index(&code),"owner":owner,"expires":expires}))
            .await?;
        if result["state"] != "waiting" {
            return Err(problem(OFFLINE));
        }
        let response = json!({"code":grouped(&code),"ticket":ticket,"expires":expires});
        let offer = Offer {
            code,
            invite: invite.to_owned(),
            selection,
            expires,
            owner,
            scope,
            by,
            relay,
            check: Mutex::new(None),
        };
        let mut offers = self.0.lock().unwrap();
        if offers.len() >= 64 {
            return Err(problem(LIMITED));
        }
        offers.insert(ticket.clone(), Arc::new(offer));
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(
                expires.saturating_sub(wall()).min(INVITE_LIFETIME),
            ))
            .await;
            if let Some(offers) = weak.upgrade() {
                offers.lock().unwrap().remove(&ticket);
            }
        });
        Ok(response)
    }

    pub(crate) async fn answer(
        &self,
        input: &Value,
        setup: &SetupHandle,
        by: Submitter,
    ) -> Result<Response, Error> {
        let ticket = field(input, "ticket")?;
        let offer = self
            .0
            .lock()
            .unwrap()
            .get(ticket)
            .cloned()
            .ok_or_else(|| problem(EXPIRED))?;
        if offer.by != by || Some(&offer.scope) != setup.config_receipt_scope().as_ref() || offer.expires <= wall() {
            return Err(problem(EXPIRED));
        }
        let action = field(input, "action")?;
        if !matches!(action, "poll" | "approve" | "deny") {
            return Err(problem(INVALID));
        }
        let result = offer.answer(action, input, setup).await?;
        if action != "poll" && result.status == 200 {
            self.0.lock().unwrap().remove(ticket);
        }
        Ok(result)
    }
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Error> {
    value[key].as_str().ok_or_else(|| problem(INVALID))
}

impl Offer {
    async fn answer(
        &self,
        action: &str,
        input: &Value,
        setup: &SetupHandle,
    ) -> Result<Response, Error> {
        let id = index(&self.code);
        let mut msg = json!({"action":action,"id":id,"owner":self.owner});
        if action == "poll" && input["request"].is_string() {
            // Share the old two-second poll budget with the applicant.
            let due = {
                let mut check = self.check.lock().unwrap();
                let now = tokio::time::Instant::now();
                if check.is_some_and(|last| now.duration_since(last) >= Duration::from_secs(6)) {
                    *check = Some(now);
                    true
                } else {
                    false
                }
            };
            if due {
                self.relay
                    .send(json!({"action":"check","id":id,"owner":self.owner}))
                    .await?;
            }
            return Ok(Response::ok(json!({"state":"waiting"})));
        }
        let poll = self
            .relay
            .send(json!({"action":"poll","id":id,"owner":self.owner}))
            .await?;
        if poll["state"] == "waiting" && action == "poll" {
            return Ok(Response::ok(json!({"state":"waiting"})));
        }
        let key = field(&poll, "key")?;
        let name = field(&poll, "name")?;
        let system = field(&poll, "system")?;
        let source = field(&poll, "source")?
            .parse::<std::net::IpAddr>()
            .map_err(|_| problem(INVALID))?;
        let proof_bytes =
            decode_exact::<32>(field(&poll, "proof")?).ok_or_else(|| problem(INVALID))?;
        proof(&self.code, key, name, system)
            .verify_slice(&proof_bytes)
            .map_err(|_| problem(INVALID))?;
        let remote = decode_exact(key).ok_or_else(|| problem(INVALID))?;
        let request = hash(&format!("{key} {name} {system} {source}"));
        if action == "poll" {
            if poll["v"] == 2 {
                self.check
                    .lock()
                    .unwrap()
                    .get_or_insert_with(tokio::time::Instant::now);
            }
            return Ok(Response::ok(
                json!({"state":"request","request":request,"name":name,"system":system,"source":source,"number":number(key)}),
            ));
        }
        if field(input, "request")? != request || self.expires <= wall() {
            return Err(problem(EXPIRED));
        }
        msg["key"] = json!(key);
        let expected = match action {
            "approve" => {
                // The main lets in only the key it knows was approved, so it hears that before the
                // other computer gets the invitation.
                let (full, _) = Code::read(&self.invite).ok_or_else(|| problem(INVALID))?;
                let noted = setup
                    .approve_on_main(hash(&full.token), self.selection.clone(), encode(&remote), self.by.clone())
                    .await;
                // (Otherwise nothing is decided: it can be allowed again.)
                match noted {
                    Ok(noted) if noted.status == 201 => {}
                    Ok(refused) => return Ok(refused),
                    Err(error) => return Ok(Response { status: 503, value: json!({"message": error.to_string()}) }),
                }
                let local = random::<32>()?;
                let (sealed, _) = noise::seal_one_way(
                    self.invite.as_bytes(),
                    &local,
                    &remote,
                    self.code.as_bytes(),
                )
                .map_err(|_| problem(INVALID))?;
                msg["sealed"] = json!(encode(&[&public(local)[..], &sealed].concat()));
                "approved"
            }
            "deny" => "denied",
            _ => return Err(problem(INVALID)),
        };
        if self.relay.send(msg).await?["state"] != expected {
            return Err(problem(OFFLINE));
        }
        Ok(Response::ok(json!({"state":expected,"name":name,"key":key})))
    }
}

pub struct ResolvedCode {
    pub invite: String,
    /// The key that was approved: this computer joins with it and no other.
    pub(super) key: Option<[u8; 32]>,
}

impl From<String> for ResolvedCode {
    fn from(invite: String) -> Self {
        Self { invite, key: None }
    }
}

/// Resolve typed input before a fresh or kept install changes anything.
pub async fn resolve_join_code(home: &Home, input: String, name: &str) -> Result<ResolvedCode, Error> {
    let code = parse(&input)?;
    let key = match super::join::kept_key(home) {
        Some(key) => key,
        None => random::<32>()?,
    };
    request(code, name, key, None).await
}

/// Whether a code couldn't be made or asked about because the relay didn't answer.
pub(crate) fn unreached(error: &Error) -> bool {
    matches!(error, Error::Installer(message) if message == OFFLINE)
}

pub(crate) fn desktop_code(text: &str) -> Option<String> {
    parse(text).ok()
}

pub(crate) fn failure(error: &Error) -> Value {
    match error {
        Error::Installer(message) if message == DENIED => json!({"state":"denied"}),
        Error::Installer(message) if [EXPIRED, USED, INVALID].contains(&message.as_str()) => {
            json!({"state":"expired"})
        }
        Error::Installer(message) if message == LIMITED => {
            json!({"state":"blocked","message":LIMITED})
        }
        _ => json!({"state":"offline"}),
    }
}

/// Both clients make the same claim. A running box keeps its reader across
/// transient disconnects, even when the window watching it has closed.
pub(crate) async fn request(
    code: String,
    name: &str,
    local: [u8; 32],
    desktop: Option<(
        &tokio::sync::watch::Sender<Value>,
        &mut tokio::sync::oneshot::Receiver<()>,
    )>,
) -> Result<ResolvedCode, Error> {
    let (progress, mut withdrawn) = desktop.unzip();
    let relay = Relay::new(&endpoint()?)?;
    let code = code.as_str();
    let name: String = name
        .chars()
        .take(100)
        .map(|c| {
            if c.is_ascii_alphanumeric() || ".-_".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let system = match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        os => os,
    };
    let id = index(code);
    let key = encode(&public(local));
    let reader = encode(&random::<32>()?);
    let tag = encode(&proof(code, &key, &name, system).finalize().into_bytes());
    let mut claim = json!({"action":"claim","id":id,"reader":reader,"key":key,"name":name,"system":system,"proof":tag});
    if progress.is_some() {
        claim["v"] = json!(2);
    }
    let claim = relay.send(claim).await;
    let waiting = json!({"state":"waiting","name":name,"number":number(&key)});
    match claim {
        Ok(reply) if reply["state"] == "waiting" => {
            if let Some(tx) = progress {
                tx.send_replace(waiting.clone());
            } else {
                eprintln!(
                    "Check that Add a Computer shows {name} and {}. Allow it there only if both match.",
                    number(&key)
                );
            }
        }
        // A lost response can still mean the claim reached the relay.
        // Collect with the original reader instead of spending the code twice.
        Err(Error::Installer(message)) if message == OFFLINE && progress.is_some() => {
            if let Some(tx) = progress {
                tx.send_replace(json!({"state":"offline"}));
            }
        }
        Err(error) => return Err(error),
        _ => return Err(problem(INVALID)),
    }
    let end = tokio::time::Instant::now() + Duration::from_millis(INVITE_LIFETIME);
    loop {
        if let Some(stop) = withdrawn.as_mut() {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(4)) => {}
                _ = &mut **stop => {
                    // Spend this claim instead of collecting an invitation.
                    // A lost reply never puts us back into enrollment.
                    let cancel = json!({"action":"cancel","id":id,"reader":reader});
                    while tokio::time::Instant::now() < end {
                        match relay.send(cancel.clone()).await {
                            Err(error) if unreached(&error) => tokio::time::sleep(Duration::from_secs(4)).await,
                            _ => break,
                        }
                    }
                    return Err(problem(DENIED));
                }
            }
        } else {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        if tokio::time::Instant::now() >= end {
            return Err(problem(EXPIRED));
        }
        let answer = match relay
            .send(json!({"action":"collect","id":id,"reader":reader}))
            .await
        {
            Err(Error::Installer(message)) if message == OFFLINE && progress.is_some() => {
                if let Some(tx) = progress {
                    tx.send_replace(json!({"state":"offline"}));
                }
                continue;
            }
            answer => answer?,
        };
        match field(&answer, "state")? {
            "waiting" => {
                if let Some(tx) = progress {
                    tx.send_replace(waiting.clone());
                }
                continue;
            }
            "denied" => return Err(problem(DENIED)),
            "approved" => (),
            _ => return Err(problem(INVALID)),
        }
        let bytes = decode(field(&answer, "sealed")?).ok_or_else(|| problem(INVALID))?;
        let (remote, cipher) = bytes
            .split_first_chunk::<32>()
            .ok_or_else(|| problem(INVALID))?;
        let (payload, _) = noise::open_one_way(cipher, &local, remote, code.as_bytes())
            .map_err(|_| problem(INVALID))?;
        let invite = String::from_utf8(payload).map_err(|_| problem(INVALID))?;
        super::check_join_code(&invite, false)?;
        return Ok(ResolvedCode {
            invite,
            key: Some(local),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nowhere() -> Home {
        Home::new(std::env::temp_dir().join("kuvo-no-home-here")).unwrap()
    }

    #[tokio::test]
    async fn a_full_invitation_is_not_a_setup_code() {
        assert!(matches!(
            resolve_join_code(&nowhere(), "kuvo-add-1.e30".into(), "studio").await,
            Err(Error::Installer(message)) if message == INVALID
        ));
    }

    #[tokio::test]
    async fn every_single_typo_and_swap_is_refused_before_contacting_the_relay() {
        let code = "K7QF2MXDAB2G".to_owned();
        assert_eq!(parse(&grouped(&code).to_lowercase()).unwrap(), code);
        for i in 0..12 {
            for ch in b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789" {
                if *ch == code.as_bytes()[i] {
                    continue;
                }
                let mut typo = code.clone();
                typo.replace_range(i..i + 1, &(*ch as char).to_string());
                assert_eq!(
                    resolve_join_code(&nowhere(), typo, "studio")
                        .await
                        .err()
                        .unwrap()
                        .to_string(),
                    INVALID
                );
            }
            for j in 0..i {
                if code.as_bytes()[i] == code.as_bytes()[j] {
                    continue;
                }
                let mut typo = code.as_bytes().to_vec();
                typo.swap(i, j);
                assert!(parse(std::str::from_utf8(&typo).unwrap()).is_err());
            }
        }
    }
}
