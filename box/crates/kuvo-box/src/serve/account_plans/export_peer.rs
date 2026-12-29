//! Only the account holder fetches a manifest. Only the requesting app's computer
//! downloads files. These replies use live, authenticated mail, never an outbox.
use super::*;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub(crate) const FEATURE: &str = "rental.export.peer";
const PART: usize = 44 * 1024; // fits even as base64 in an unpacked envelope
const LIMIT: usize = 8 * 1024 * 1024;

fn request(id: &str, scope: &str, rental: &str, renew: Option<&str>) -> Envelope {
    account_mail("accountCall", json!({"id":id, "setup":scope, "export":rental, "renew":renew}))
}

fn parts<'a>(id: &'a str, scope: &'a str, bytes: &'a [u8]) -> impl Iterator<Item = Envelope> + 'a {
    bytes.chunks(PART).enumerate().map(move |(index, data)| {
        account_mail("accountExportPart", json!({"id":id, "setup":scope, "part":index,
            "last":index+1 == bytes.len().div_ceil(PART), "data":encode(data)}))
    })
}

// The holder needn't keep anything between calls. Leave every immutable field
// (including the snapshot, opening key and hashes) in the identity, in file order.
fn split(mut manifest: Value) -> Option<(Zeroizing<Vec<u8>>, Value)> {
    let ttl = manifest.as_object_mut()?.remove("expiresInSeconds");
    let mut urls = Vec::new();
    if let Some(inventory) = manifest.get_mut("inventory") {
        urls.push(inventory.as_object_mut()?.remove("url")?);
    }
    for entry in manifest.get_mut("entries")?.as_array_mut()? {
        for chunk in entry.get_mut("chunks")?.as_array_mut()? {
            urls.push(chunk.as_object_mut()?.remove("url")?);
        }
    }
    Some((Zeroizing::new(serde_json::to_vec(&manifest).ok()?), json!({"ttl":ttl,"urls":urls})))
}

fn renew(identity: &[u8], mut links: Value) -> Option<Value> {
    let mut manifest: Value = serde_json::from_slice(identity).ok()?;
    manifest["expiresInSeconds"] = links["ttl"].take();
    let mut urls = links.get_mut("urls")?.as_array_mut()?.drain(..);
    if let Some(inventory) = manifest.get_mut("inventory") {
        inventory["url"] = urls.next()?;
    }
    for entry in manifest.get_mut("entries")?.as_array_mut()? {
        for chunk in entry.get_mut("chunks")?.as_array_mut()? {
            chunk["url"] = urls.next()?;
        }
    }
    urls.next().is_none().then_some(manifest)
}

impl Account {
    pub(super) fn export_owner(&self, scope: &str) -> Option<ComputerKey> {
        if is_rental(&self.home) || (self.setup)().as_deref() != Some(scope) { return None; }
        let scoped = Some(scope.to_owned());
        if !self.session_path(&scoped).exists()
            && let Some((_, Some(holder))) = self.cache(&scoped).holder {
            return Some(holder);
        }
        self.owner()
    }

    pub(super) fn export_offer(&self, scope: Option<&str>) -> Result<(), String> {
        let view = self.peers.view();
        let Some(owner) = scope.and_then(|s| self.export_owner(s)) else {
            return Err("Export it from the computer that holds your Kuvo Account.".into());
        };
        if Some(owner) == view.roster.here {
            return self.session_path(&(self.setup)()).is_file().then_some(())
                .ok_or_else(|| "Sign in to your Kuvo Account to export your files.".into());
        }
        let Some(member) = view.roster.member(&owner) else {
            return Err("Turn on the computer that holds your Kuvo Account and open Kuvo there.".into());
        };
        if view.advertises(&owner, "rental.guest") {
            return Err("Open Kuvo on the computer that holds your Kuvo Account.".into());
        }
        if view.lacks(&owner, FEATURE) {
            return Err(format!("Export it from {}, which holds your Kuvo Account.", member.name));
        }
        if !view.relay_connected || view.confirmed_announcement(&encode(&owner)).is_none()
            || view.peer_is_away(&encode(&owner), kuvo_peers::setup_lists::system_clock())
            || !view.advertises(&owner, FEATURE) || member.host().is_none() {
            return Err(format!("To export your files, turn on {} and make sure Kuvo is running there.", member.name));
        }
        Ok(())
    }

    fn may_send_export(&self, scope: &str, peer: &ComputerKey) -> bool {
        let view = self.peers.view();
        view.roster.here.is_some() && self.export_owner(scope) == view.roster.here
            && view.roster.member(peer).is_some()
            && view.confirmed_announcement(&encode(peer)).is_some()
            && view.advertises(peer, super::FEATURE) && view.advertises(peer, FEATURE) && !view.advertises(peer, "rental.guest")
            && !known_rental(&self.home, scope, peer)
            && self.update_enrolled(&Some(scope.to_owned()), |_| false)
                .is_some_and(|enrolled| !enrolled.invited.contains(&encode(peer)))
    }

    pub(super) async fn send_export(&self, scope: &str, peer: ComputerKey, id: &str, rental: &str, renewal: Option<&str>) {
        if !self.may_send_export(scope, &peer) { return; }
        let Some(relay) = &self.relay else { return };
        let result = self.export_manifest(scope, rental, "Export unavailable.").await.ok()
            .and_then(|manifest| {
                let Some(expected) = renewal else { return Some(manifest) };
                let (identity, links) = split(manifest)?;
                (encode(&Sha256::digest(&*identity)) == expected).then_some(links)
            });
        // Null is a terminal refusal. No account error body goes to a peer.
        let Ok(bytes) = serde_json::to_vec(&result).map(Zeroizing::new) else { return };
        for part in parts(id, scope, &bytes) {
            if !self.may_send_export(scope, &peer) { return; }
            let Some(host) = self.peers.view().roster.member(&peer).and_then(|m| m.host()) else { return };
            if relay.sender.mail(host, part).await.is_err() { return; }
        }
    }

    async fn receive_export(&self, owner: ComputerKey, scope: &str, rental: &str, renewal: Option<&str>) -> Option<Value> {
        if self.export_owner(scope) != Some(owner) || Some(owner) == self.peers.view().roster.here || self.export_offer(Some(scope)).is_err() { return None; }
        let mut membership = self.peers.watch();
        let host = membership.view().roster.member(&owner)?.host()?;
        let relay = self.relay.as_ref()?;
        let mut events = relay.subscribe()?;
        let id = random_id()?;
        relay.sender.mail(host, request(&id, scope, rental, renewal)).await.ok()?;
        let mut bytes = Zeroizing::new(Vec::new());
        loop {
            // A removal can race the request. Stop waiting when the link or
            // membership ends, even if the holder can no longer answer.
            let received = tokio::select! {
                event = events.recv() => event,
                changed = membership.changed() => {
                    changed.ok()?;
                    let view = membership.view();
                    if !view.relay_connected || view.away(&owner) || view.roster.member(&owner).is_none()
                        || (self.setup)().as_deref() != Some(scope) { return None; }
                    continue;
                }
            };
            let event = match received {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            };
            if matches!(event.as_ref(), RelayEvent::Disconnected(_)) { return None; }
            let RelayEvent::Mail { key, envelope, .. } = event.as_ref() else { continue };
            let Some(part) = envelope.0.get("accountExportPart") else { continue };
            if *key != owner || part["id"] != id || part["setup"] != scope { continue; }
            if self.export_owner(scope) != Some(owner) || self.peers.view().roster.member(&owner).is_none()
                || part["part"].as_u64()? != (bytes.len()/PART) as u64 { return None; }
            let data = Zeroizing::new(kuvo_wire::keys::decode(part["data"].as_str()?)?);
            if data.len() > PART || bytes.len() + data.len() > LIMIT { return None; }
            bytes.extend_from_slice(&data);
            if part["last"].as_bool()? {
                let value: Value = serde_json::from_slice(&bytes).ok()?;
                return (!value.is_null()).then_some(value);
            }
            if data.len() != PART { return None; }
        }
    }

    pub(super) async fn peer_download(&self, scope: String, rental: String) -> Option<super::super::rental_export::Download> {
        let owner = self.export_owner(&scope)?;
        let timeout = TIMEOUT * 2 + Duration::from_secs(5);
        let manifest = tokio::time::timeout(timeout, self.receive_export(owner, &scope, &rental, None)).await.ok()??;
        let (identity, _) = split(manifest.clone())?;
        let identity = Arc::new(identity);
        let account = self.clone();
        super::super::rental_export::Download::new(manifest, move || {
            let (account, scope, rental, identity) = (account.clone(), scope.clone(), rental.clone(), identity.clone());
            async move {
                let digest = encode(&Sha256::digest(identity.as_slice()));
                let links = tokio::time::timeout(timeout, account.receive_export(owner, &scope, &rental, Some(&digest))).await.ok()??;
                renew(&identity, links)
            }
        }).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Like the relay meter, count both directions once, including each
    // envelope's number, authenticated frame and 17-byte destination header.
    fn cost(mut mail: Envelope) -> usize {
        mail.0.insert("at".into(), json!(1798491600123_i64));
        mail.0.insert("n".into(), json!(1798491600123456_i64));
        mail.packed_frame_size().expect("fits one frame") + 17
    }

    #[test]
    fn export_mail_for_fifty_gib_and_renewal() {
        let id = encode(&Sha256::digest(b"request")[..24]);
        let scope = format!("set_{}", encode(&Sha256::digest(b"scope")[..16]));
        let rental = "sbx_34fc6ffefce697ddcf7434363f81d365";
        let hash = |n: usize| format!("{:x}", Sha256::digest(n.to_string()));
        let snapshot = "8e8a72a3-6279-48ac-8f3f-4c28026a679b";
        for count in [800, 3200] {
            let size = (50_u64 << 30) / count as u64;
            let list = |revision: usize| {
                let url = |n: usize| format!("https://storage.example.invalid/bucket/snapshots/{snapshot}/chunk-{n}?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=EXAMPLE%2F20261229%2Fauto%2Fs3%2Faws4_request&X-Amz-Date=20261229T0{revision}0000Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Signature={}", hash(n+count*(revision+1)));
                let chunks = (0..count).map(|n| json!({"size":size, "sha256":hash(n), "url":url(n)})).collect::<Vec<_>>();
                json!({"format":"chunks-v2","layout":"tar-zstd","expiresInSeconds":3600,
                    "inventory":{"snapshotId":snapshot,"objectId":hash(count),"url":url(count)},
                    "entries":[{"name":"generation-000000.tar.zst","size":(50_u64<<30),"sourceId":snapshot,
                        "seal":{"snapshotId":snapshot,"key":(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [1u8; 32]))},"chunks":chunks}]})
            };
            let manifest = list(0);
            let (identity, _) = split(manifest.clone()).unwrap();
            let digest = encode(&Sha256::digest(&*identity));
            let (new_identity, links) = split(list(1)).unwrap();
            assert!(identity == new_identity);
            assert!(renew(&identity, links.clone()).unwrap() == list(1));
            let measure = |value, renewal| {
                let bytes = serde_json::to_vec(&value).unwrap();
                cost(request(&id, &scope, rental, renewal)) + parts(&id, &scope, &bytes).map(cost).sum::<usize>()
            };
            let first = measure(manifest, None);
            let next = measure(links, Some(&digest));
            println!("{count} chunks: {first} bytes initially, {next} per renewal");
            assert!(first < count * 110 && next < count * 62);
        }
    }
}
