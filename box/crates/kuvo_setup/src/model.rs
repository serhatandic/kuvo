use std::collections::{BTreeMap, HashMap, HashSet};

use ed25519_dalek::SigningKey;
use kuvo_wire::{
    documents::{Envelope, Kind, MAX_SEQUENCE},
    keys::{Host, Identity as WireIdentity, address_of, decode_exact, encode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{Error, object, random};

pub(crate) type Outcomes = BTreeMap<String, StoredOutcome>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SharedKind {
    SetupNames,
    MembershipAndAccess,
    SetupDeparture,
    SetupSecurityAndReleaseChoice,
    QueueNumberAllocation,
    QueueLabels,
    OwnershipAssignments,
    OwnershipRecovery,
    MarketplaceInstallations,
    /// Vault item metadata and policy only; never values.
    VaultCatalog,
    /// What the Vault's list comes to, signed: its rows are beside the setup, on each computer. Once
    /// there is one, `VaultCatalog` counts no more.
    VaultList,
    SetupPersonalities,
    SetupTimeZone,
    SetupStarredModels,
    SetupUsageDisplay,
    /// Separate so the first explicit choice never publishes this computer's legacy switches.
    SetupUsageNotices,
    /// What counts on every computer (`choices`); a computer keeps its own where nothing was chosen.
    SetupChoices,
    /// The analytics switch and the setup's own random ID, for all its computers.
    SetupAnalytics,
    /// Your instructions for every session, given to every agent on all its computers.
    SetupInstructions,
    /// Whether agents use the Work Queue by default.
    SetupQueueUse,
    SetupSubagents,
    /// The setup's once-only Chief: its bot id, or settled when it was already deleted.
    SetupPrimaryBot,
    /// What each computer found on its disk about Chief and whether its person was welcomed.
    SetupPrimaryBotReports,
}

impl SharedKind {
    pub fn published(self) -> bool {
        self != Self::QueueNumberAllocation
    }

    fn seeded(self) -> bool {
        matches!(
            self,
            Self::SetupNames
                | Self::QueueLabels
                | Self::SetupPersonalities
                | Self::SetupTimeZone
                | Self::SetupStarredModels
                | Self::SetupUsageDisplay
        )
    }
}

/// The two maps share one namespace on disk and on the wire. Only the first is
/// available to settings code. Keep the complete JSON for everything else,
/// including fields this reader would omit on a typed round trip.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(try_from = "BTreeMap<String, Value>")]
pub(crate) struct Shared {
    #[serde(flatten)]
    pub known: BTreeMap<SharedKind, Entry>,
    #[serde(flatten)]
    pub unknown: BTreeMap<String, Value>,
}

impl TryFrom<BTreeMap<String, Value>> for Shared {
    type Error = serde_json::Error;

    fn try_from(entries: BTreeMap<String, Value>) -> Result<Self, Self::Error> {
        let mut shared = Self::default();
        for (name, entry) in entries {
            match serde_json::from_value(Value::String(name.clone())) {
                Ok(kind) => {
                    shared.known.insert(kind, serde_json::from_value(entry)?);
                }
                Err(_) => {
                    shared.unknown.insert(name, entry);
                }
            }
        }
        Ok(shared)
    }
}

impl Shared {
    pub fn len(&self) -> usize {
        self.known.len() + self.unknown.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&mut self) {
        self.known.clear();
        self.unknown.clear();
    }

    /// The Vault's list is in one place: once it's beside the setup, the catalogue goes.
    pub fn one_vault_list(&mut self) {
        if self.known.contains_key(&SharedKind::VaultList) {
            self.known.remove(&SharedKind::VaultCatalog);
        }
    }

    pub fn merge_unknown(&mut self, entries: BTreeMap<String, Value>) -> bool {
        // Without a comparable revision keep the first copy. A late replica
        // must never replace a numbered value with an unnumbered one.
        let revision = |entry: &Value| {
            entry["sequence"]
                .as_u64()
                .filter(|n| (1..=MAX_SEQUENCE).contains(n))
        };
        let mut changed = false;
        for (name, entry) in entries {
            if self
                .unknown
                .get(&name)
                .is_none_or(|old| revision(old) < revision(&entry))
            {
                self.unknown.insert(name, entry);
                changed = true;
            }
        }
        changed
    }

    pub fn extend(&mut self, other: Self) {
        self.known.extend(other.known);
        self.unknown.extend(other.unknown);
    }
}

impl std::ops::Deref for Shared {
    type Target = BTreeMap<SharedKind, Entry>;
    fn deref(&self) -> &Self::Target {
        &self.known
    }
}

impl std::ops::DerefMut for Shared {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.known
    }
}

impl<const N: usize> From<[(SharedKind, Entry); N]> for Shared {
    fn from(entries: [(SharedKind, Entry); N]) -> Self {
        Self {
            known: entries.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Entry {
    pub sequence: u64,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_edits: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Committed,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Outcome {
    pub kind: SharedKind,
    pub epoch: u64,
    pub sequence: u64,
    pub base_revision: u64,
    pub proposal: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_edit: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutation_digest: Option<String>,
}

/// Every operation reserves its ID. Only a fully understood receipt can
/// authorize a retry. A future status changes the meaning even for a known kind.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged, try_from = "Value")]
pub(crate) enum StoredOutcome {
    Known(Outcome),
    Unknown(Value),
}

impl TryFrom<Value> for StoredOutcome {
    type Error = serde_json::Error;

    fn try_from(raw: Value) -> Result<Self, Self::Error> {
        if SharedKind::deserialize(&raw["kind"]).is_err()
            || (raw["status"].is_string() && Status::deserialize(&raw["status"]).is_err())
        {
            return Ok(Self::Unknown(raw));
        }
        serde_json::from_value(raw).map(Self::Known)
    }
}

impl StoredOutcome {
    pub fn known(&self) -> Option<&Outcome> {
        match self {
            Self::Known(outcome) => Some(outcome),
            Self::Unknown(_) => None,
        }
    }

    pub fn known_mut(&mut self) -> Option<&mut Outcome> {
        match self {
            Self::Known(outcome) => Some(outcome),
            Self::Unknown(_) => None,
        }
    }

    // Sorting is the only use of an opaque record's epoch, sequence and kind.
    // A record without an ordering key still belongs in the full archive.
    pub fn position(&self) -> Option<(u64, u64)> {
        match self {
            Self::Known(o) => Some((o.epoch, o.sequence)),
            Self::Unknown(raw) => Some((raw["epoch"].as_u64()?, raw["sequence"].as_u64()?)),
        }
    }

    pub fn kind(&self) -> Value {
        match self {
            Self::Known(o) => json!(o.kind),
            Self::Unknown(raw) => json!(raw["kind"].as_str()),
        }
    }

    pub fn valid_through(&self, epoch: u64) -> bool {
        let Self::Known(o) = self else { return true };
        (1..=epoch).contains(&o.epoch)
            && (1..=MAX_SEQUENCE).contains(&o.sequence)
            && o.base_revision == o.sequence - 1
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    pub setup: String,
    pub epoch: u64,
    pub operation: String,
    pub proof: Envelope,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Role {
    Primary,
    Member,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Position {
    pub id: String,
    pub epoch: u64,
    pub primary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Setup {
    #[serde(flatten)]
    pub position: Position,
    pub sign: String,
    pub role: Role,
    #[serde(default, skip_serializing_if = "is_false")]
    pub aside: bool,
    #[serde(default)]
    pub managed: bool,
    #[serde(default)]
    pub checkpointed: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ComputerKind {
    Mac,
    Machine,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Peer {
    pub key: String,
    pub address: String,
    pub kind: ComputerKind,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Membership {
    pub boxes: Vec<Peer>,
    #[serde(default)]
    pub left: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Membership {
    pub fn parse(value: &Value, position: &Position, sign: &str) -> Result<Self, Error> {
        if value.get("fields").is_some() {
            return Err(Error::Version("setup membership"));
        }
        let members: Self = serde_json::from_value(value.clone())
            .map_err(|_| Error::Invalid("setup membership"))?;
        let mut keys = HashSet::new();
        let retired = members
            .extra
            .get("computerHistory")
            .and_then(|history| history.get("retiredSigns"))
            .and_then(Value::as_array);
        for peer in &members.boxes {
            if Host::from_text(&peer.key, &peer.address).is_none()
                || !keys.insert(&peer.key)
                || members.left.contains(&peer.key)
                || peer.sign.as_ref().is_some_and(|sign| {
                    decode_exact::<32>(sign).is_none()
                        || retired
                            .is_some_and(|rows| rows.iter().any(|row| row.as_str() == Some(sign)))
                })
            {
                return Err(Error::Invalid("setup roster"));
            }
        }
        if !members
            .boxes
            .iter()
            .any(|peer| peer.key == position.primary && peer.sign.as_deref() == Some(sign))
        {
            return Err(Error::Invalid("setup primary"));
        }
        Ok(members)
    }

    pub fn hosts<'a>(&'a self, own: &'a str) -> impl Iterator<Item = Host> + 'a {
        self.boxes
            .iter()
            .filter(move |peer| peer.key != own)
            .filter_map(|peer| Host::from_text(&peer.key, &peer.address))
    }

    pub(crate) fn removed_grant(&self, key: &str, pairing: &str) -> bool {
        let devices = self.extra.get("devices");
        let removed = devices
            .and_then(|devices| devices.get("removed"))
            .and_then(Value::as_array);
        removed.is_some_and(|rows| rows.iter().any(|row| matches_grant(row, key, pairing)))
    }

    pub fn devices(&self) -> impl Iterator<Item = &Value> {
        self.extra
            .get("devices")
            .and_then(|device| device.get("phones"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    }

    /// Whether the computer an app was let in by has left the setup: every computer refuses it.
    /// COMPAT(2027-03-11): One nobody is recorded for has its access: the main computer is of a release from before
    /// the record, and once it has its own, it ends those (`end_unvouched`) and each asks anew.
    /// Goes when no supported main computer saves an app without its computer.
    pub fn left_with_its_computer(&self, device: &Value) -> bool {
        device.get("by").is_some_and(|by| !by.is_null()) && !self.vouched(device)
    }

    /// Whether the computer an app was let in by (`by`) is recorded, and still in the setup: what a
    /// main computer keeps.
    pub fn vouched(&self, device: &Value) -> bool {
        device.get("by").and_then(Value::as_str).is_some_and(|by| self.boxes.iter().any(|peer| peer.key == by))
    }

    /// Ends the access of every app whose computer isn't in the setup. (Not among `removed`: it
    /// may come in by a computer that is.)
    pub fn end_unvouched(&mut self) -> bool {
        let gone: Vec<_> = self.devices().filter(|device| !self.vouched(device)).cloned().collect();
        if !gone.is_empty()
            && let Some(Value::Array(phones)) = self.extra.get_mut("devices").and_then(|devices| devices.get_mut("phones"))
        {
            phones.retain(|device| !gone.contains(device));
        }
        !gone.is_empty()
    }
}

pub(crate) fn matches_grant(device: &Value, key: &str, pairing: &str) -> bool {
    device.get("key").and_then(Value::as_str) == Some(key)
        && device
            .get("pairing")
            .and_then(Value::as_str)
            .unwrap_or_default()
            == pairing
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Link(pub kuvo_store::link::Link<Setup, AuthorityFields>);

impl std::ops::Deref for Link {
    type Target = kuvo_store::link::Link<Setup, AuthorityFields>;
    fn deref(&self) -> &Self::Target { &self.0 }
}
impl std::ops::DerefMut for Link {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.0 }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuthorityFields {
    #[serde(default, skip_serializing_if = "Shared::is_empty")]
    pub shared: Shared,
    #[serde(default)]
    pub shared_outcomes: Outcomes,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "leadership_by_epoch")]
    pub leadership: BTreeMap<u64, Envelope>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub installer_invites: BTreeMap<String, crate::installer::Invitation>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_machine_cleanup: BTreeMap<String, String>,
}

fn leadership_by_epoch<'de, D: serde::Deserializer<'de>>(given: D) -> Result<BTreeMap<u64, Envelope>, D::Error> {
    BTreeMap::<String, Envelope>::deserialize(given)?
        .into_iter()
        .map(|(epoch, envelope)| Ok((epoch.parse().map_err(serde::de::Error::custom)?, envelope)))
        .collect()
}

pub(crate) struct Identity {
    pub key: [u8; 32],
    pub seed: [u8; 32],
    pub secret: [u8; 32],
    pub public: String,
    pub sign: String,
}

impl Identity {
    pub fn read(link: &Link) -> Result<Self, Error> {
        let key = decode_exact(link.key.as_deref().unwrap_or_default())
            .ok_or(Error::Invalid("link static key"))?;
        let seed = decode_exact(link.sign.as_deref().unwrap_or_default())
            .ok_or(Error::Invalid("link signing seed"))?;
        let secret = decode_exact(link.secret.as_deref().unwrap_or_default())
            .ok_or(Error::Invalid("link relay secret"))?;
        Ok(Self {
            public: encode(&WireIdentity::from_bytes(key, secret).public()),
            sign: encode(SigningKey::from_bytes(&seed).verifying_key().as_bytes()),
            key,
            seed,
            secret,
        })
    }

    pub(crate) fn self_peer(&self, kind: ComputerKind, name: &str) -> Peer {
        Peer {
            key: self.public.clone(),
            sign: Some(self.sign.clone()),
            address: encode(&address_of(&self.secret)),
            name: name.into(),
            kind,
            extra: Map::new(),
        }
    }
}

pub(crate) fn safe_token(value: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn validate_position(position: &Position) -> Result<(), Error> {
    if !(1..=MAX_SEQUENCE).contains(&position.epoch)
        || !position
            .id
            .strip_prefix("set_")
            .is_some_and(|id| safe_token(id, 22, 22))
        || decode_exact::<32>(&position.primary).is_none()
    {
        return Err(Error::Invalid("setup position"));
    }
    Ok(())
}

pub(crate) fn validate_shared(values: &Shared) -> Result<(), Error> {
    if values
        .known
        .values()
        .any(|entry| !(1..=MAX_SEQUENCE).contains(&entry.sequence))
    {
        return Err(Error::Invalid("shared revision"));
    }
    Ok(())
}

pub(crate) fn membership(
    values: &Shared,
    position: &Position,
    sign: &str,
) -> Result<Membership, Error> {
    let entry = values
        .get(&SharedKind::MembershipAndAccess)
        .ok_or(Error::Invalid("missing membership"))?;
    Membership::parse(&entry.value, position, sign)
}

pub(crate) fn fingerprint(value: &Value) -> String {
    encode(&kuvo_wire::json::digest(value))
}

impl Link {
    pub fn setup(&self) -> Result<&Setup, Error> {
        self.setup
            .as_ref()
            .filter(|setup| !setup.aside)
            .ok_or(Error::Conflict)
    }

    pub(crate) fn member_list(&self) -> Result<Membership, Error> {
        let setup = self.setup()?;
        if self.shared_setup.as_ref() != Some(&setup.position.id) {
            return Err(Error::Invalid("shared setup scope"));
        }
        membership(&self.shared, &setup.position, &setup.sign)
    }

    /// Follows the main that removed this computer, also one that the list here doesn't name yet.
    pub(crate) fn follow_out(&mut self, position: &Position, sign: &str, main: &Peer) -> Result<(), Error> {
        self.setup = Some(crate::actor::new_setup(position.clone(), sign.into(), Role::Member));
        let entry = self.shared.get_mut(&SharedKind::MembershipAndAccess).ok_or(Error::Invalid("missing membership"))?;
        let mut members: Membership = serde_json::from_value(entry.value.clone()).map_err(|_| Error::Invalid("setup membership"))?;
        if !members.boxes.iter().any(|peer| peer.key == main.key) {
            members.boxes.push(main.clone());
            entry.value = serde_json::to_value(members).expect("membership serializes");
        }
        self.member_list().map(|_| ())
    }

    /// Only signed, admitted former members can be historical usage origins.
    /// Keep this authority check shared by backup restore and live Insights.
    pub(crate) fn historical_insight_origins(&self) -> Result<BTreeMap<String, String>, Error> {
        let setup = self.setup()?;
        self.historical_insight_origins_for(Some(&setup.position.id))
    }
    pub(crate) fn historical_insight_origins_for(
        &self,
        scope: Option<&str>,
    ) -> Result<BTreeMap<String, String>, Error> {
        let membership = self.member_list()?;
        let history = membership
            .extra
            .get("computerHistory")
            .filter(|history| history["setup"].as_str() == scope);
        let known = membership
            .left
            .iter()
            .chain(membership.boxes.iter().map(|peer| &peer.key))
            .collect::<HashSet<_>>();
        let mut origins = BTreeMap::new();
        for key in membership.left.iter() {
            let assignment = format!("replacement:{key}");
            let record = self
                .value(SharedKind::OwnershipRecovery)
                .and_then(|v| v.get(&assignment))
                .or_else(|| {
                    self.value(SharedKind::OwnershipAssignments)
                        .and_then(|v| v.get(&assignment))
                });
            let matched = record.is_some_and(|r| {
                r["source"].is_string()
                    && r["computer"].as_str().is_some_and(|computer| {
                        computer != key && known.iter().any(|k| k.as_str() == computer)
                    })
            });
            let recorded = history
                .and_then(|h| h["slots"].as_array())
                .is_some_and(|slots| {
                    slots.iter().any(|slot| {
                        slot["key"].as_str() == Some(key)
                            || slot["previous"]
                                .as_array()
                                .is_some_and(|keys| keys.iter().any(|k| k.as_str() == Some(key)))
                    })
                });
            if !matched && !recorded {
                continue;
            }
            let given = history
                .and_then(|h| h["retiredNames"][key].as_str())
                .or_else(|| {
                    membership
                        .extra
                        .get("removals")
                        .and_then(|removals| removals.get(key))
                        .and_then(|record| record.get("peer"))
                        .and_then(|peer| peer.get("name"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("")
                .trim();
            let name = if given.is_empty() {
                format!(
                    "Former computer ({})",
                    key.chars().take(8).collect::<String>()
                )
            } else {
                given
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(100)
                    .collect()
            };
            origins.insert(key.clone(), name);
        }
        Ok(origins)
    }

    pub fn disabled(&self, roster: &Membership, own: &str) -> bool {
        ["localWipe", "removalSource", "localUnlink", "macRotation"]
            .iter()
            .any(|field| {
                self.extra
                    .get(*field)
                    .is_some_and(|value| !value.is_null() && value != &Value::Bool(false))
            })
            || !roster.boxes.iter().any(|peer| peer.key == own)
    }

    pub fn grants(
        &self,
        roster: &Membership,
        own: &str,
    ) -> HashMap<[u8; 32], kuvo_server::ssh::Grant> {
        let Ok(setup) = self.setup() else {
            return HashMap::new();
        };
        if self.disabled(roster, own) {
            return HashMap::new();
        }
        let history = self.extra.get("formerDeviceRevocations");
        roster
            .devices()
            .filter_map(|device| {
                let key = device.get("key")?.as_str()?;
                let pairing = device
                    .get("pairing")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if roster.left_with_its_computer(device)
                    || (!pairing.is_empty() && !safe_token(pairing, 1, 32))
                    || roster.boxes.iter().any(|peer| peer.key == key)
                    || roster.removed_grant(key, pairing)
                    || crate::actor::removed_untold(self, &setup.position.id, key, pairing)
                    || [
                        Some(setup.position.id.as_str()),
                        (setup.role == Role::Member).then_some(setup.sign.as_str()),
                        Some("unattributed"),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|scope| {
                        history
                            .and_then(|history| history.get(scope))
                            .and_then(Value::as_array)
                            .is_some_and(|rows| {
                                rows.iter().any(|row| matches_grant(row, key, pairing))
                            })
                    })
                {
                    return None;
                }
                let name = device
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                Some((
                    decode_exact(key)?,
                    kuvo_server::ssh::Grant {
                        id: pairing.into(),
                        name,
                    },
                ))
            })
            .collect()
    }

    pub fn value(&self, kind: SharedKind) -> Option<&Value> {
        let setup = self.setup().ok()?;
        if self.shared_setup.as_ref() != Some(&setup.position.id) {
            return None;
        }
        self.shared.get(&kind).map(|entry| &entry.value)
    }

    pub fn retry(
        &self,
        identity: &Identity,
        kind: SharedKind,
        operation: &str,
        base_revision: Option<u64>,
        value: &Value,
    ) -> Result<Option<Receipt>, Error> {
        let Some(previous) = self.shared_outcomes.get(operation) else {
            return Ok(None);
        };
        let previous = previous.known().ok_or(Error::Conflict)?;
        let setup = self.setup()?;
        if setup.role == Role::Primary
            && setup.sign == identity.sign
            && setup.position.primary == identity.public
            && self.shared_setup.as_ref() == Some(&setup.position.id)
            && previous.status == Status::Committed
            && previous.kind == kind
            && previous.epoch == setup.position.epoch
            && base_revision == Some(previous.base_revision)
            && kind == SharedKind::SetupUsageDisplay
            && previous.mutation_digest.as_deref()
                == Some(fingerprint(&json!({"kind": kind, "value": value})).as_str())
        {
            return receipt(identity, &setup.position, operation.into(), previous).map(Some);
        }
        Err(Error::Conflict)
    }

    pub fn put(
        &mut self,
        identity: &Identity,
        kind: SharedKind,
        value: Value,
        expected: Option<u64>,
        operation: Option<String>,
    ) -> Result<Receipt, Error> {
        let setup = self.setup()?.clone();
        if setup.role != Role::Primary || setup.sign != identity.sign {
            return Err(Error::Conflict);
        }
        let operation = match operation {
            Some(operation) if safe_token(&operation, 22, 43) => operation,
            Some(_) => return Err(Error::Invalid("shared operation identifier")),
            None => encode(&random::<16>()?),
        };
        let digest = (kind == SharedKind::SetupUsageDisplay)
            .then(|| fingerprint(&json!({ "kind": kind, "value": value })));
        if let Some(previous) = self.retry(identity, kind, &operation, expected, &value)? {
            return Ok(previous);
        }
        let previous = self.shared.get(&kind);
        let base_revision = previous.map_or(0, |entry| entry.sequence);
        let room = self.room();
        if expected.is_some_and(|expected| expected != base_revision)
            || base_revision >= MAX_SEQUENCE
        {
            return Err(Error::Conflict);
        }
        if kind == SharedKind::SetupSecurityAndReleaseChoice {
            return Err(Error::Invalid("release save through setup"));
        }
        if kind == SharedKind::MembershipAndAccess {
            Membership::parse(&value, &setup.position, &setup.sign)?;
        }
        let mut edits = previous.and_then(|entry| entry.offline_edits.clone());
        if previous.is_none() && kind.seeded() {
            edits = Some(
                json!({"versions": [], "choices": [], "receipts": [], "additions": {"setup-seed:": "1"}}),
            );
        }
        let sequence = base_revision + 1;
        let outcome = Outcome {
            kind,
            epoch: setup.position.epoch,
            sequence,
            base_revision,
            proposal: fingerprint(&json!({ "kind": kind, "value": value, "operation": operation })),
            status: Status::Committed,
            offline_edit: None,
            mutation_digest: digest,
        };
        self.shared.insert(
            kind,
            Entry {
                sequence,
                value,
                offline_edits: edits,
            },
        );
        self.fit(room)?;
        let proof = receipt(identity, &setup.position, operation.clone(), &outcome)?;
        self.shared_outcomes.insert(operation, StoredOutcome::Known(outcome));
        Ok(proof)
    }

    /// The bytes of the Marketplace's list, and of everything else shared.
    fn sizes(&self) -> (usize, usize) {
        let library = self.shared.get(&SharedKind::MarketplaceInstallations)
            .map_or(0, |entry| serde_json::to_vec(&entry.value).expect("shared value serializes").len());
        let all = serde_json::to_vec(&self.shared).expect("shared values serialize").len();
        (library, all.saturating_sub(library))
    }

    /// The most a setup document of this link may be: what this release writes, or what it reads
    /// once a newer main made the setup larger than that. It could never lead that one otherwise.
    pub(crate) fn room(&self) -> usize {
        use kuvo_wire::documents::{MAX_BYTES, READ_BYTES};
        if self.sizes().1 > MAX_BYTES / 3 { READ_BYTES } else { MAX_BYTES }
    }

    /// Makes what's shared fit after a change (`room` is from before it): of what a preference was
    /// before, which only an edit made offline over it needs, the oldest go first.
    pub(crate) fn fit(&mut self, room: usize) -> Result<(), Error> {
        while self.sizes().1 > room / 3 && self.drop_an_earlier_version() {}
        self.check_capacity(room)
    }

    /// Drops the oldest version of the preference whose earlier ones take the most. The newest of each
    /// stays: it's what it is now, and what the next edit is made over.
    fn drop_an_earlier_version(&mut self) -> bool {
        let most = self.shared.known.values_mut()
            .filter_map(|entry| entry.offline_edits.as_mut()?.get_mut("versions")?.as_array_mut())
            .filter(|versions| versions.len() > 1)
            .max_by_key(|versions| versions[..versions.len() - 1].iter().map(|version| version.to_string().len()).sum::<usize>());
        most.map(|versions| versions.remove(0)).is_some()
    }

    /// Whether what's shared fits after a change; `room` is from before it.
    fn check_capacity(&self, room: usize) -> Result<(), Error> {
        // Reserve the original setup budget for settings, revisions and membership.
        // Only the Marketplace value itself gets the extra document allowance.
        let (library, rest) = self.sizes();
        if library > crate::marketplace_data::MAX_BYTES || rest > room / 3 {
            return Err(Error::Capacity);
        }
        Ok(())
    }

    /// Drops the Vault's older outcomes: no one asks for them again, and an import makes thousands.
    pub(crate) fn keep_recent_outcomes(&mut self) {
        const KEPT: usize = 256;
        let mut vault: Vec<_> = self
            .shared_outcomes
            .iter()
            .filter(|(_, outcome)| outcome.known().is_some_and(|o| matches!(o.kind, SharedKind::VaultCatalog | SharedKind::VaultList)))
            .map(|(operation, outcome)| (outcome.position(), operation.clone()))
            .collect();
        if vault.len() <= KEPT {
            return;
        }
        vault.sort();
        for (_, operation) in &vault[..vault.len() - KEPT] {
            self.shared_outcomes.remove(operation);
        }
    }
}

pub(crate) fn receipt(
    identity: &Identity,
    position: &Position,
    operation: String,
    outcome: &Outcome,
) -> Result<Receipt, Error> {
    let proof = kuvo_wire::documents::sign(
        &identity.seed,
        Kind::SetupShared,
        outcome.sequence,
        object(json!({
            "id": position.id, "epoch": position.epoch, "operation": operation, "kind": outcome.kind,
            "baseRevision": outcome.base_revision, "proposal": outcome.proposal,
        })),
    )?;
    Ok(Receipt {
        setup: position.id.clone(),
        epoch: position.epoch,
        operation,
        proof,
        status: "committed".into(),
    })
}

#[cfg(test)]
mod link_tests {
    use super::*;
    use crate::{actor::{LINK, update_link}, storage::Files};

    #[test]
    fn legacy_link_fields_and_unknown_shared_records_survive_an_actor_save() {
        let home = tempfile::tempdir().unwrap();
        let files = Files::new(home.path().to_owned());
        let kept = json!({
            "formatVersion": 1, "id": "legacy", "name": "Computer", "phones": [],
            "leadership": { "1": {"d":"old document","s":"old signature"} },
            "shared": {
                "setupTimeZone":{"sequence":1,"value":"UTC"},
                "setupFutureKind":{"sequence":2,"value":"keep"}
            }
        });
        files.write(LINK, &kept).unwrap();
        let before: Link = files.link().unwrap().unwrap();
        assert_eq!(before.id.as_deref(), Some("legacy"));
        assert_eq!(before.leadership[&1].d, "old document");
        let mut next = before.clone();
        next.shared.get_mut(&SharedKind::SetupTimeZone).unwrap().value = json!("Europe/Istanbul");
        // COMPAT(2027-03-11): Another writer changed a legacy field after the actor read its record.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        {
            let _lock = kuvo_store::link::lock(&files.path(LINK)).unwrap();
            let mut current = kept;
            current["phones"] = json!([{"key":"old device"}]);
            files.write(LINK, &current).unwrap();
        }
        update_link(&files, &before, &mut next, ComputerKind::Machine).unwrap();
        let actual: Value = files.link().unwrap().unwrap();
        assert_eq!(actual["phones"], json!([{"key":"old device"}]));
        assert_eq!(actual["shared"]["setupFutureKind"]["value"], "keep");
        assert_eq!(actual["shared"]["setupTimeZone"]["value"], "Europe/Istanbul");
        assert_eq!(actual["leadership"]["1"]["s"], "old signature");
        assert_eq!(next.extra["phones"], actual["phones"]);
    }
}
