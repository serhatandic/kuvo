//! A rented resident renews its own lease and mirrors scheduled wake/check deadlines. This
//! also bootstraps a fresh computer through the existing installer. It deliberately does not
//! assert a drained state until activity fencing is present.
use kuvo_wire::keys::{Identity, RentalHeartbeat, decode_exact, encode};
use kuvo_work::wakes::{self, Wakes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Serialize, Deserialize)]
struct State {
    rental: String,
    computer: String,
    broker: String,
    nonce: u64,
    revision: u64,
    deadline: Option<u64>,
    demand_revision: u64,
    setup: Option<String>,
    #[serde(default)]
    enrolled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    invitation: Option<String>,
}

struct Guest {
    id: String,
    key: [u8; 32],
    computer: String,
    claim: Option<String>,
    url: reqwest::Url,
    http: reqwest::Client,
    file: PathBuf,
}

impl Guest {
    fn from_environment(home: &Path, key: [u8; 32]) -> Option<Self> {
        let id = std::env::var("KUVO_RENTAL_ID").ok()?;
        if !id.starts_with("sbx_")
            || id.len() > 80
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return None;
        }
        let mut url = reqwest::Url::parse(&std::env::var("KUVO_RENTAL_BROKER").ok()?).ok()?;
        if !(url.scheme() == "https"
            || (cfg!(debug_assertions)
                && url.scheme() == "http"
                && url.host_str() == Some("127.0.0.1")))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        // The configured origin points to the broker proxy, not an arbitrary URL from a reply.
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(["v1", "rentals", &id]);
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .ok()?;
        Some(Self {
            id,
            key,
            computer: encode(&Identity::from_bytes(key, [0; 32]).public()),
            claim: std::env::var("KUVO_RENTAL_CLAIM").ok(),
            url,
            http,
            file: home.join("run/rental-broker.json"),
        })
    }

    async fn post(&self, route: &str, body: &Value) -> Option<Value> {
        let mut url = self.url.clone();
        url.path_segments_mut().ok()?.push(route);
        let mut response = self
            .http
            .post(url)
            .json(body)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let mut bytes = Vec::new();
        while let Some(part) = response.chunk().await.ok()? {
            if bytes.len() + part.len() > 96 * 1024 {
                return None;
            }
            bytes.extend_from_slice(&part);
        }
        serde_json::from_slice(&bytes).ok()
    }

    fn save(&self, state: &State) -> std::io::Result<()> {
        kuvo_store::files::write_secret(
            &self.file,
            &serde_json::to_vec(state).map_err(std::io::Error::other)?,
        )
    }

    async fn open(&mut self) -> Option<State> {
        // Do not overwrite a state from another enrollment or reset a nonce after corruption.
        match std::fs::read(&self.file) {
            Ok(bytes) => {
                let state: State = serde_json::from_slice(&bytes).ok()?;
                return (state.rental == self.id && state.computer == self.computer)
                    .then_some(state);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        let claim = self.claim.as_ref()?;
        let answer = self
            .post("claim", &json!({"claim":claim,"computerKey":self.computer}))
            .await?;
        let broker = answer["brokerKey"].as_str()?;
        decode_exact::<32>(broker)?;
        let state = State {
            rental: self.id.clone(),
            computer: self.computer.clone(),
            broker: broker.into(),
            nonce: 0,
            revision: 0,
            deadline: None,
            demand_revision: 0,
            setup: None,
            enrolled: false,
            invitation: None,
        };
        self.save(&state).ok()?;
        self.claim = None;
        Some(state)
    }

    async fn heartbeat(
        &self,
        state: &mut State,
        deadline: Option<u64>,
        setup: Option<String>,
    ) -> Option<Value> {
        if deadline != state.deadline {
            let Some(revision) = state.revision.checked_add(1) else {
                return None;
            };
            state.revision = revision;
            state.deadline = deadline;
        }
        let Some(nonce) = state.nonce.checked_add(1) else {
            return None;
        };
        state.nonce = nonce;
        let Ok(at) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
            return None;
        };
        let Ok(at) = u64::try_from(at.as_millis()) else {
            return None;
        };
        let message = RentalHeartbeat {
            nonce,
            at,
            revision: state.revision,
            deadline: state.deadline,
            drained: false,
            joined: setup.is_some() && setup == state.setup,
            demand_revision: state.demand_revision,
        };
        let Some(broker) = decode_exact(&state.broker) else {
            return None;
        };
        let Some(proof) = message.proof(&self.id, self.key, broker) else {
            return None;
        };
        // Persist the reservation before sending; even a lost response cannot reuse the nonce.
        if self.save(state).is_err() {
            return None;
        }
        let mut body = json!(message);
        body["proof"] = json!(proof);
        if let Some(answer) = self.post("heartbeat", &body).await {
            if let Some(revision) = answer["demandRevision"].as_u64() {
                state.demand_revision = revision;
            }
            state.setup = answer["setupId"].as_str().map(str::to_owned);
            // A roster confirmation may clear the broker copy before the installer finishes
            // activation. Keep the encrypted offer locally until the installer returns success.
            if !state.enrolled
                && let Some(invitation) = answer["invitation"].as_str()
            {
                state.invitation = Some(invitation.to_owned());
            }
            self.save(state).ok()?;
            return Some(answer);
        }
        None
    }
}

pub(super) fn start(
    home: &Path,
    key: [u8; 32],
    wakes: Wakes,
    setup: kuvo_setup::SetupHandle,
) -> Option<tokio::task::JoinHandle<()>> {
    let mut guest = Guest::from_environment(home, key)?;
    Some(tokio::spawn(async move {
        let mut changes = wakes.changes();
        let mut timer = tokio::time::interval(Duration::from_secs(60));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut state = None;
        loop {
            tokio::select! {
                _ = timer.tick() => {},
                result = changes.changed() => if result.is_err() { break },
            }
            if state.is_none() {
                state = guest.open().await;
            }
            if let Some(state) = state.as_mut() {
                let roots = wakes.roots().clone();
                let deadline = tokio::task::spawn_blocking(move || {
                    let scheduled = wakes::next_wake(&roots)
                        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                        .map(|seconds| (seconds * 1000.0) as u64);
                    let watches = roots.folders().any(|(_, folder)| {
                        folder.join("session").exists()
                            && !folder.join("paused").exists()
                            && !wakes::folder::names(&folder.join("watches")).is_empty()
                    });
                    if watches {
                        Some(scheduled.map_or((wakes::now() as u64 + 60) * 1000, |at| {
                            at.min((wakes::now() as u64 + 60) * 1000)
                        }))
                    } else {
                        scheduled
                    }
                })
                .await;
                if let Ok(deadline) = deadline {
                    let _ = guest
                        .heartbeat(state, deadline, setup.queue_setup().map(|scope| scope.id))
                        .await;
                }
            }
        }
    }))
}

/// Runs before the template's keeper, not while a resident holds the enrollment home lock.
pub(crate) async fn bootstrap(
    home: &kuvo_store::home::Home,
) -> Result<(), Box<dyn std::error::Error>> {
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Rental bootstrap is not configured for this computer",
        )
    };
    let key_file = home.root().join("run/rental-boot-key");
    if let Some((key, setup)) = kuvo_setup::installer::rental_setup_identity(home) {
        let guest = Guest::from_environment(home.root(), key).ok_or_else(invalid)?;
        let state: State = serde_json::from_slice(&std::fs::read(&guest.file)?)?;
        if state.rental != guest.id || state.computer != guest.computer {
            return Err(invalid().into());
        }
        if state.enrolled && state.setup.as_deref() == Some(setup.as_str()) {
            if key_file.is_file() {
                std::fs::remove_file(&key_file)?;
            }
            return Ok(());
        }
        if !key_file.is_file() {
            return Err(invalid().into());
        }
    }
    let key = match std::fs::read_to_string(&key_file) {
        Ok(stored) => decode_exact::<32>(stored.trim()).ok_or_else(invalid)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut key = [0; 32];
            getrandom::fill(&mut key).map_err(std::io::Error::other)?;
            if Guest::from_environment(home.root(), key).is_none() {
                return Err(invalid().into());
            }
            kuvo_store::files::write_secret(&key_file, encode(&key).as_bytes())?;
            key
        }
        Err(error) => return Err(error.into()),
    };
    let mut guest = Guest::from_environment(home.root(), key).ok_or_else(invalid)?;
    let mut state = None;
    loop {
        if state.is_none() {
            state = guest.open().await;
        }
        if let Some(saved) = state.as_mut()
            && let Some(answer) = guest.heartbeat(saved, None, None).await
        {
            if answer["paid"] != true {
                return Err(std::io::Error::other("Rental entitlement ended").into());
            }
            if let Some(setup) = answer["setupId"].as_str()
                && let Some(invitation) = saved.invitation.as_deref()
                && let Ok(offer) = serde_json::from_str::<Value>(invitation)
                && let Some(from) = offer["from"].as_str().and_then(decode_exact::<32>)
                && let Some(sealed) = offer["sealed"].as_str().and_then(kuvo_wire::keys::decode)
                && let Some((kuvo_wire::frames::Kind::Mail, 0, body)) =
                    kuvo_wire::frames::read_frame(&sealed)
                && let Ok(envelope) = kuvo_wire::mail::Envelope::open(body, &key, &from)
                && envelope.0.get("setup").and_then(Value::as_str) == Some(setup)
                && let Some(code) = envelope.0.get("code").and_then(Value::as_str)
            {
                let name = hostname::get()?.to_string_lossy().into_owned();
                if kuvo_setup::installer::join_rental(home, name, code, setup, key)
                    .await
                    .is_ok()
                {
                    saved.enrolled = true;
                    saved.invitation = None;
                    guest.save(saved)?;
                    std::fs::remove_file(&key_file)?;
                    return Ok(());
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}
