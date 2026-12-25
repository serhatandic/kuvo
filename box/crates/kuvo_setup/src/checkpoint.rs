use std::collections::HashSet;

use kuvo_wire::{
    documents::{self, Document, Envelope, Kind},
    keys::{decode_exact, encode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Error, document,
    model::{
        Identity, Link, Membership, Outcomes, Position, Role, Shared, membership, safe_token,
        validate_position, validate_shared,
    },
    object,
    storage::Files,
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Certificate {
    pub setup: Position,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    pub relay_term: u64,
    pub checkpoint: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub id: String,
    pub shared: Shared,
    pub archives: Vec<String>,
    /// See `introductions`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub introduced: Vec<Envelope>,
}

/// How many of the lists that name an added computer a checkpoint carries on, and their size.
const INTRODUCED: usize = 16;
const INTRODUCED_BYTES: usize = 32_000;

fn digest(doc: &Document) -> String {
    let mut hash = Sha256::new();
    if doc.body.get("archive").and_then(|value| value.as_bool()) == Some(true) {
        hash.update(b"outcomes\0");
        hash.update(serde_json::to_vec(&doc.body).expect("document body serializes"));
    } else {
        hash.update(doc.envelope.d.as_bytes());
    }
    encode(&hash.finalize())
}

fn location(hash: &str) -> Result<String, Error> {
    if hash.len() != 43 || decode_exact::<32>(hash).is_none() {
        return Err(Error::Invalid("checkpoint hash"));
    }
    Ok(format!("run/setup-checkpoints/{hash}.json"))
}

pub(crate) fn read(files: &Files, hash: &str) -> Result<Document, Error> {
    let envelope = files
        .read(&location(hash)?)?
        .ok_or(Error::Invalid("missing setup checkpoint"))?;
    let doc = documents::verify(envelope)?;
    if doc.kind != Kind::SetupCheckpoint || digest(&doc) != hash {
        return Err(Error::Invalid("checkpoint hash"));
    }
    Ok(doc)
}

pub(crate) fn preserve(files: &Files, doc: &Document) -> Result<(), Error> {
    let hash = digest(doc);
    if read(files, &hash).is_ok() {
        return Ok(());
    }
    files.write(&location(&hash)?, &doc.envelope)
}

fn body<T: serde::de::DeserializeOwned>(doc: &Document) -> Result<T, Error> {
    serde_json::from_value(serde_json::Value::Object(doc.body.clone()))
        .map_err(|_| Error::Invalid("checkpoint fields"))
}

pub(crate) fn certificate(doc: &Document) -> Result<Certificate, Error> {
    if doc.kind != Kind::Leadership
        || doc.body.contains_key("standby")
        || doc.body.contains_key("successorChain")
    {
        return Err(Error::Version("setup leadership"));
    }
    let cert: Certificate = body(doc)?;
    validate_position(&cert.setup)?;
    location(&cert.checkpoint)?;
    if doc.n != cert.setup.epoch || cert.relay_term == 0 {
        return Err(Error::Invalid("leadership epoch or relay term"));
    }
    Ok(cert)
}

pub(crate) fn manifest(doc: &Document) -> Result<Manifest, Error> {
    if doc.kind != Kind::SetupCheckpoint || doc.body.contains_key("archive") {
        return Err(Error::Invalid("setup checkpoint manifest"));
    }
    let manifest: Manifest = body(doc)?;
    validate_shared(&manifest.shared)?;
    let mut seen = HashSet::new();
    for reference in &manifest.archives {
        location(reference)?;
        if !seen.insert(reference) {
            return Err(Error::Invalid("duplicate outcome archive"));
        }
    }
    Ok(manifest)
}

#[derive(Deserialize)]
struct Archive {
    archive: bool,
    id: String,
    outcomes: Outcomes,
}

pub(crate) fn outcomes(doc: &Document, setup: &str, epoch: u64) -> Result<Outcomes, Error> {
    let page: Archive = body(doc)?;
    if doc.kind != Kind::SetupCheckpoint
        || !page.archive
        || page.id != setup
        || page.outcomes.iter().any(|(operation, outcome)| {
            !safe_token(operation, 22, 43)
                || !outcome.valid_through(epoch.saturating_sub(1))
        })
    {
        return Err(Error::Invalid("setup outcome archive"));
    }
    Ok(page.outcomes)
}

/// The setup's lists that named a computer added since, each signed by the main of its time, oldest
/// first. One that was off as another was added, and led next, finds the way to that one from the
/// computers it knows (`vouched`).
fn introductions(files: &Files, identity: &Identity, link: &Link) -> Result<Vec<Envelope>, Error> {
    let Ok(setup) = link.setup() else { return Ok(Vec::new()) };
    let Some(tip) = link.leadership.get(&setup.position.epoch) else { return Ok(Vec::new()) };
    let cert = certificate(&documents::verify(tip.clone())?)?;
    let last = manifest(&read(files, &cert.checkpoint)?)?;
    let mut lists = last.introduced;
    let now = if setup.role == Role::Primary {
        document::published(&mut link.clone(), identity)?.0.into_iter().find(|(kind, _)| *kind == Kind::Peers).map(|(_, list)| list)
    } else {
        document::cached(link, Kind::Peers).map(|doc| doc.envelope)
    };
    if let Some(list) = now {
        let before = signers(&membership(&last.shared, &setup.position, &setup.sign)?);
        let (_, after) = listed(&list)?;
        if !after.is_subset(&before) {
            lists.push(list);
        }
    }
    while lists.len() > INTRODUCED || lists.iter().map(|list| list.d.len()).sum::<usize>() > INTRODUCED_BYTES {
        lists.remove(0);
    }
    Ok(lists)
}

type Signers = HashSet<(String, String)>;

fn signers(list: &Membership) -> Signers {
    list.boxes.iter().filter_map(|peer| Some((peer.key.clone(), peer.sign.clone()?))).collect()
}

/// A main's own list: which main of which setup it is, as (setup, (key, signing key)), and whom it names.
fn listed(list: &Envelope) -> Result<((String, (String, String)), Signers), Error> {
    let doc = documents::verify(list.clone())?;
    let position: Position = doc.body.get("setup").and_then(|value| serde_json::from_value(value.clone()).ok())
        .filter(|_| doc.kind == Kind::Peers).ok_or(Error::Invalid("introduction"))?;
    let sign = encode(&doc.origin);
    let names = signers(&Membership::parse(&Value::Object(doc.body), &position, &sign)?);
    Ok(((position.id, (position.primary, sign)), names))
}

/// Whether the setup itself names this computer with this signing key: the list here does, or one of
/// `introduced` that a computer known so signed as main. What the relay says never counts for that.
pub(crate) fn vouched(link: &Link, key: &str, sign: &str, introduced: &[Envelope]) -> Result<bool, Error> {
    let setup = &link.setup()?.position.id;
    let mut known = signers(&link.member_list()?);
    for list in introduced.iter().take(INTRODUCED) {
        if let Ok(((of, main), names)) = listed(list)
            && of == *setup
            && known.contains(&main)
        {
            known.extend(names);
        }
    }
    Ok(known.contains(&(key.to_owned(), sign.to_owned())))
}

pub(crate) fn build(
    files: &Files,
    identity: &Identity,
    next: Position,
    previous: Option<String>,
    term: u64,
    link: &Link,
) -> Result<Document, Error> {
    validate_position(&next)?;
    validate_shared(&link.shared)?;
    membership(&link.shared, &next, &identity.sign)?;
    let mut entries: Vec<_> = link.shared_outcomes.iter().collect();
    entries.sort_by(|(ka, a), (kb, b)| {
        a.position()
            .cmp(&b.position())
            .then_with(|| a.kind().as_str().cmp(&b.kind().as_str()))
            .then_with(|| ka.cmp(kb))
    });
    let mut archives = Vec::new();
    for entries in entries.chunks(256) {
        let ordered: serde_json::Map<_, _> = entries
            .iter()
            .map(|(operation, outcome)| ((*operation).clone(), json!(outcome)))
            .collect();
        let page = documents::verify(documents::sign(
            &identity.seed,
            Kind::SetupCheckpoint,
            1,
            object(json!({"archive": true, "id": next.id, "outcomes": ordered})),
        )?)?;
        outcomes(&page, &next.id, next.epoch)?;
        preserve(files, &page)?;
        archives.push(digest(&page));
    }
    // Computers on older versions read this too, and take a value it leaves out as none at all.
    // So a library with larger skills goes as the copy they can read, never missing. Updated
    // computers keep their own whole one (`Link::take_marketplace`). One still too big for an
    // older computer's document limit makes it refuse this checkpoint and keep what it has.
    let library = match link.shared.get(&crate::SharedKind::MarketplaceInstallations) {
        Some(entry) if crate::marketplace_data::blobs::has_refs(&entry.value) => {
            let mut copy = entry.clone();
            copy.value = crate::marketplace_data::blobs::checkpoint_copy(files.root(), &entry.value)
                .map_err(|_| Error::Invalid("Marketplace files"))?;
            Some(copy)
        }
        _ => link.marketplace_for_older_computers(),
    };
    let mut body = json!({"id": next.id, "shared": link.shared, "archives": archives});
    // (Without them it's still a checkpoint: a computer that lacks one waits.)
    let introduced = introductions(files, identity, link).unwrap_or_default();
    if !introduced.is_empty() {
        body["introduced"] = json!(introduced);
    }
    if let Some(copy) = library {
        body["shared"]["marketplaceInstallations"] = json!(copy);
    }
    let checkpoint = documents::verify(documents::sign_up_to(
        &identity.seed,
        Kind::SetupCheckpoint,
        next.epoch,
        object(body),
        link.room(),
    )?)?;
    let certificate = Certificate {
        setup: next,
        previous,
        relay_term: term,
        checkpoint: digest(&checkpoint),
    };
    let signed = documents::verify(documents::sign(
        &identity.seed,
        Kind::Leadership,
        certificate.setup.epoch,
        object(json!(certificate)),
    )?)?;
    preserve(files, &checkpoint)?;
    Ok(signed)
}

pub(crate) fn resolve(
    files: &Files,
    doc: &Document,
    cert: &Certificate,
) -> Result<(Shared, Outcomes), Error> {
    let checkpoint = read(files, &cert.checkpoint)?;
    let manifest = manifest(&checkpoint)?;
    if manifest.id != cert.setup.id || doc.origin != checkpoint.origin || checkpoint.n != doc.n {
        return Err(Error::Invalid("leadership checkpoint binding"));
    }
    membership(&manifest.shared, &cert.setup, &encode(&doc.origin))?;
    let mut all = Outcomes::new();
    for reference in manifest.archives {
        for (operation, outcome) in outcomes(&read(files, &reference)?, &cert.setup.id, doc.n)? {
            if all.insert(operation, outcome).is_some() {
                return Err(Error::Invalid("duplicate archived setup operation"));
            }
        }
    }
    Ok((manifest.shared, all))
}

pub(crate) fn packet(files: &Files, envelope: &Envelope) -> Result<Vec<Envelope>, Error> {
    let doc = documents::verify(envelope.clone())?;
    let cert = certificate(&doc)?;
    let checkpoint = read(files, &cert.checkpoint)?;
    let manifest = manifest(&checkpoint)?;
    let mut packet = vec![checkpoint.envelope];
    for reference in manifest.archives {
        packet.push(read(files, &reference)?.envelope);
    }
    packet.push(envelope.clone());
    Ok(packet)
}

pub(crate) fn reference(doc: &Document) -> String {
    digest(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SetupRuntime, storage::Files};

    /// A computer as a list names it, and how it signs.
    fn computer(n: u8) -> ([u8; 32], Value) {
        let keys = kuvo_wire::keys::Identity::from_bytes([n; 32], [n + 100; 32]);
        let signed = documents::sign(&[n; 32], Kind::Peers, 1, object(json!({}))).unwrap();
        let sign = encode(&documents::verify(signed).unwrap().origin);
        ([n; 32], json!({"key": encode(&keys.public()), "address": encode(&[n; 16]), "sign": sign, "kind": "machine", "name": "Computer"}))
    }

    #[tokio::test]
    async fn an_added_computer_is_known_by_the_lists_of_mains_known_before_it_and_by_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("box");
        SetupRuntime::prepare(&home, "Studio".into(), false, None).await.unwrap();
        let link: Link = Files::new(home).read("run/link.json").unwrap().unwrap();
        let own = Identity::read(&link).unwrap();
        let studio = json!(link.member_list().unwrap().boxes[0]);
        let setup = link.setup().unwrap().position.id.clone();
        let (attic, bolt, stranger) = (computer(1), computer(2), computer(3));
        let list = |setup: &str, by: (&[u8; 32], &Value), names: &[&Value]| {
            let position = json!({"id": setup, "epoch": 2, "primary": by.1["key"]});
            documents::sign(by.0, Kind::Peers, 1, object(json!({"boxes": names, "left": [], "setup": position}))).unwrap()
        };
        let known = |who: &Value, lists: &[Envelope]| vouched(&link, who["key"].as_str().unwrap(), who["sign"].as_str().unwrap(), lists).unwrap();
        let adds_attic = list(&setup, (&own.seed, &studio), &[&studio, &attic.1]);
        let adds_bolt = list(&setup, (&attic.0, &attic.1), &[&attic.1, &bolt.1]);

        assert!(known(&studio, &[]) && !known(&attic.1, &[]) && !known(&bolt.1, &[]));
        assert!(known(&attic.1, &[adds_attic.clone()]));
        assert!(known(&bolt.1, &[adds_attic.clone(), adds_bolt.clone()]));
        assert!(!known(&bolt.1, &[adds_bolt.clone()]), "nobody here knows who signed it");
        assert!(!known(&stranger.1, &[list(&setup, (&stranger.0, &stranger.1), &[&studio, &stranger.1])]), "it named itself");
        let as_studio = json!({"key": studio["key"], "address": studio["address"], "sign": stranger.1["sign"], "kind": "machine", "name": "Studio"});
        assert!(!known(&stranger.1, &[list(&setup, (&stranger.0, &as_studio), &[&as_studio, &stranger.1])]), "it called itself Studio");
        assert!(!known(&as_studio, &[]), "Studio with another signing key");
        assert!(!known(&attic.1, &[list("set_AAAAAAAAAAAAAAAAAAAAAA", (&own.seed, &studio), &[&studio, &attic.1])]), "of another setup");
        let mut changed = adds_attic;
        changed.s = adds_bolt.s;
        assert!(!known(&attic.1, &[changed]), "not what was signed");
    }
}
