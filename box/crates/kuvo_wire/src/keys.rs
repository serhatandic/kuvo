//! A device's keys on the link (PROTOCOL.md, "Keys and addresses"): its static X25519 key, which
//! the boxes it's paired with know it by, and its relay secret, which only the relay sees.
//!
//! Nothing here prints a key or a secret: `Debug` shows only the public half.

use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

/// Base64url without padding, as keys, addresses and tokens are written in text.
pub fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Text back to bytes; none for what isn't base64url.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text.trim_end_matches('='))
        .ok()
}

/// Exactly `N` bytes from text, else none.
pub fn decode_exact<const N: usize>(text: &str) -> Option<[u8; N]> {
    decode(text)?.try_into().ok()
}

/// Where a device is on the relay: the first 16 bytes of `SHA-256("kuvo-link address v1" || secret)`.
pub type Address = [u8; 16];

pub fn address_of(secret: &[u8; 32]) -> Address {
    let mut hash = Sha256::new();
    hash.update(b"kuvo-link address v1");
    hash.update(secret);
    let digest = hash.finalize();
    let mut address = [0u8; 16];
    address.copy_from_slice(&digest[..16]);
    address
}

/// A box's public facts on the link: its static key and where it is on the relay.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Host {
    pub key: [u8; 32],
    pub address: Address,
}

impl Host {
    /// From the text a box's `kuvo/computers` (or a pairing link) gives.
    pub fn from_text(key: &str, address: &str) -> Option<Host> {
        Some(Host {
            key: decode_exact(key)?,
            address: decode_exact(address)?,
        })
    }
}

/// This device on the link: its static key and its relay secret, made once and kept by the app in
/// the system's keychain. The same key for every computer; a secret of its own on
/// each relay, so two relays can't tell it's the same device.
#[derive(Clone)]
pub struct Identity {
    key: [u8; 32],
    secret: [u8; 32],
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never its key or secret.
        f.debug_struct("Identity")
            .field("public", &encode(&self.public()))
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// A new one, from the system's randomness.
    pub fn new() -> Identity {
        let (mut key, mut secret) = ([0u8; 32], [0u8; 32]);
        getrandom::fill(&mut key).expect("the system gives random bytes");
        getrandom::fill(&mut secret).expect("the system gives random bytes");
        Identity { key, secret }
    }

    pub fn from_bytes(key: [u8; 32], secret: [u8; 32]) -> Identity {
        Identity { key, secret }
    }

    /// As it's kept: `<key>.<secret>`, base64url. For the identity store.
    pub fn kept(&self) -> String {
        format!("{}.{}", encode(&self.key), encode(&self.secret))
    }

    /// One read back from where it's kept; none for what isn't one.
    pub fn from_kept(text: &str) -> Option<Identity> {
        let (key, secret) = text.trim().split_once('.')?;
        Some(Identity {
            key: decode_exact(key)?,
            secret: decode_exact(secret)?,
        })
    }

    /// The static key's public half, which a box keeps once this device is paired.
    pub fn public(&self) -> [u8; 32] {
        PublicKey::from(&StaticSecret::from(self.key)).to_bytes()
    }

    pub fn initiate(&self, remote: [u8; 32], prologue: &[u8]) -> crate::noise::Initiator {
        crate::noise::Initiator::new(self.key, remote, prologue)
    }

    pub fn respond(&self, prologue: &[u8]) -> crate::noise::Responder {
        crate::noise::Responder::new(self.key, prologue)
    }

    /// Its secret on `relay` (HMAC of `kuvo-link relay v1 <url>` under the one secret), as a phone
    /// derives its own.
    pub fn secret_on(&self, relay: &str) -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret).expect("any length is a key");
        mac.update(format!("kuvo-link relay v1 {relay}").as_bytes());
        mac.finalize().into_bytes().into()
    }

    /// Where it is on `relay`.
    pub fn address_on(&self, relay: &str) -> Address {
        address_of(&self.secret_on(relay))
    }
}

impl Default for Identity {
    fn default() -> Self {
        Identity::new()
    }
}

/// The lifecycle broker authenticates a heartbeat with the computer's existing X25519 identity.
/// The proof is scoped to a rental and a nonce, never a bearer for the account or provider API.
/// The caller must durably reserve the nonce before sending this payload.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RentalHeartbeat {
    pub nonce: u64,
    pub at: u64,
    pub revision: u64,
    pub deadline: Option<u64>,
    pub drained: bool,
    pub joined: bool,
    pub demand_revision: u64,
    /// Whether it's its setup's main computer, signed last when said (a box from before it
    /// says nothing, and its proof ends with `demand_revision`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_main: Option<bool>,
}

impl RentalHeartbeat {
    pub fn proof(&self, rental: &str, key: [u8; 32], broker: [u8; 32]) -> Option<String> {
        let secret = StaticSecret::from(key).diffie_hellman(&PublicKey::from(broker));
        if !secret.was_contributory() {
            return None;
        }
        // The account broker's wire representation is hex of the shared key, followed by
        // ordinary compact JSON of these ordered fields. No secret is included in the body.
        let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let mut hmac = Hmac::<Sha256>::new_from_slice(hex(secret.as_bytes()).as_bytes()).ok()?;
        let mut signed = serde_json::json!([
            "rental-heartbeat-v1", rental, self.nonce, self.at, self.revision,
            self.deadline, self.drained, self.joined, self.demand_revision,
        ]);
        if let (Some(main), Some(fields)) = (self.is_main, signed.as_array_mut()) {
            fields.push(main.into());
        }
        let message = serde_json::to_vec(&signed).ok()?;
        hmac.update(&message);
        Some(hex(&hmac.finalize().into_bytes()))
    }
}
