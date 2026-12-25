//! Explicit, local-client export. No plaintext is sent over a route.
use kuvo_protocol::routes::post_kuvo_vault_export;
use kuvo_server::{Access, Registry};
use serde_json::{Value, json};
use std::{io::Write, path::Path, sync::Arc};
use zeroize::{Zeroize, Zeroizing};

use super::{
    Error, Item, Kind, Result, Values,
    routes::{Resident, VerifiedVaultClient, on_this_computer, typed},
};

/// A temporary JSON tree containing plaintext. Wipe all string values on drop.
pub(super) struct PlainJson(pub Value);
impl Drop for PlainJson {
    fn drop(&mut self) {
        fn wipe(value: &mut Value) {
            match value {
                Value::String(s) => s.zeroize(),
                Value::Array(a) => a.iter_mut().for_each(wipe),
                Value::Object(o) => o.values_mut().for_each(wipe),
                _ => {}
            }
        }
        wipe(&mut self.0);
    }
}

pub(super) const META: &str = "kuvo.metadata.v1";
pub(super) const FIELD: &str = "kuvo.value.";

fn encode(item: &Item, values: &Values) -> Value {
    let secret = |name: &str| values.get(name).map(|v| v.expose());
    let (kind, native) = match item.kind {
        Kind::Login => (1, Some("password")),
        Kind::Key if values.contains_key("private_key") => (5, Some("private_key")),
        Kind::Note => (2, Some("text")),
        _ => (2, None),
    };
    // Native Bitwarden fields hold the main value. Other Kuvo fields use its hidden
    // custom fields; metadata records the Kuvo kind and item options, not grants.
    let mut fields = vec![json!({"type":1,"name":META,"value":json!({
        "kind":item.kind,"sites":item.sites,"username":item.username,
        "readable":item.readable,"signInOnly":item.sign_in_only,"fields":item.fields
    }).to_string()})];
    for (name, value) in values {
        if native != Some(name.as_str()) {
            fields.push(json!({"type":1,"name":format!("{FIELD}{name}"),"value":value.expose()}));
        }
    }
    let mut out = json!({"name":item.name,"type":kind,"folderId":null,"favorite":false,
        "reprompt":0,"fields":fields,"notes":null});
    match kind {
        1 => {
            out["login"] = json!({"uris":item.sites.iter().map(|site|json!({"uri":format!("https://{site}"),"match":null})).collect::<Vec<_>>(),
            "username":item.username,"password":secret("password"),"totp":null})
        }
        5 => {
            out["sshKey"] = json!({"privateKey":secret("private_key"),"publicKey":item.ssh_public_key,
            "keyFingerprint":item.ssh_description().map(|key|key.ssh_fingerprint)})
        }
        _ => {
            out["secureNote"] = json!({"type":0});
            if item.kind == Kind::Note {
                out["notes"] = json!(secret("text"));
            }
        }
    }
    out
}

#[derive(Default)]
struct CountBytes(u64);
impl Write for CountBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len() as u64);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn too_large() -> Error {
    Error::refused(
        400,
        "The Vault is too large for one importable export file.",
    )
}

fn snapshot(
    resident: &Resident,
    local: &mut super::routes::Local,
) -> Result<(PlainJson, usize, Vec<Value>)> {
    local.require_unlocked()?;
    let before = local.vault.state(true)?;
    if before.tampered {
        return Err(Error::refused(409, super::TAMPERED));
    }
    let local_items = local.vault.items()?;
    let catalogue = resident
        .fleet
        .get()
        .map(|f| f.catalogue())
        .transpose()?
        .flatten();
    if catalogue.is_none() && resident.fleet.get().is_some_and(|f| f.managed()) {
        return Err(Error::refused(
            503,
            "The shared Vault is not available yet.",
        ));
    }
    let mut items = catalogue
        .as_ref()
        .map(|c| c.items.clone())
        .unwrap_or_default();
    for item in &local_items {
        if !items.iter().any(|i| i.id == item.id) {
            items.push(item.clone());
        }
    }
    let mut doc = PlainJson(json!({"encrypted":false,"folders":[],"items":[]}));
    let mut excluded = Vec::new();
    let mut bytes = CountBytes::default();
    for item in items {
        let reason = if item.integration_credential() {
            Some("Integration token")
        } else if item.kind == Kind::File {
            Some("Files are not included in this format")
        } else if !local_items
            .iter()
            .any(|i| i.id == item.id && i.revision == item.revision && i.changed == item.changed)
        {
            Some("Not available on this computer")
        } else {
            None
        };
        if let Some(reason) = reason {
            excluded.push(json!({"name":item.name,"reason":reason}));
            continue;
        }
        let values = local.vault.values(&item.id)?;
        let encoded = PlainJson(encode(&item, &values));
        serde_json::to_writer(&mut bytes, &encoded.0)
            .map_err(|_| Error::refused(503, "Couldn't encode the export."))?;
        let entries = doc.0["items"].as_array_mut().expect("items array");
        // Bound the snapshot itself, not only its final serialized file.
        if bytes.0 > super::import::formats::MAX_FILE_BYTES
            || entries.len() >= super::import::formats::MAX_LOGINS
        {
            return Err(too_large());
        }
        let mut encoded = encoded;
        entries.push(std::mem::take(&mut encoded.0));
    }
    let after = local.vault.state(true)?;
    let after_catalogue = resident
        .fleet
        .get()
        .map(|f| f.catalogue())
        .transpose()?
        .flatten();
    let stamp = |c: Option<std::sync::Arc<super::copies::Catalogue>>| {
        c.map(|c| {
            c.items
                .iter()
                .map(|i| (i.id.clone(), i.revision.clone(), i.changed))
                .collect::<Vec<_>>()
        })
    };
    if after.tampered
        || after.generations != before.generations
        || stamp(catalogue) != stamp(after_catalogue)
    {
        return Err(Error::refused(
            409,
            "Your Vault changed during export. Try again.",
        ));
    }
    let count = doc.0["items"].as_array().unwrap().len();
    Ok((doc, count, excluded))
}

fn write(path: &Path, doc: &PlainJson) -> Result<()> {
    let parent = path
        .parent()
        .filter(|_| path.is_absolute() && path.file_name().is_some())
        .ok_or_else(|| Error::refused(400, "Choose a file on this computer."))?;
    // A private temporary file, complete before publication, never replaces any file.
    let bytes = Zeroizing::new(
        serde_json::to_vec_pretty(&doc.0)
            .map_err(|_| Error::refused(503, "Couldn't encode the export."))?,
    );
    if bytes.len() as u64 > super::import::formats::MAX_FILE_BYTES
        || doc.0["items"]
            .as_array()
            .is_some_and(|v| v.len() > super::import::formats::MAX_LOGINS)
    {
        return Err(too_large());
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| Error::disk("Couldn't create the export.", e))?;
    file.write_all(&bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|e| Error::disk("Couldn't write the export.", e))?;
    file.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            Error::refused(409, "That file already exists. Choose a new name.")
        } else {
            Error::disk("Couldn't save the export.", e.error)
        }
    })?;
    Ok(())
}

pub(super) fn register(resident: &Arc<Resident>, routes: &mut Registry) {
    let resident = resident.clone();
    routes.register::<post_kuvo_vault_export::Spec, _, _>(Access::Any, move |call| {
        let resident = resident.clone();
        async move {
            if !on_this_computer(&call.request) {
                return Err(Error::refused(403, "Export works only on this computer.").into());
            }
            let request = call.request.clone();
            let verified = call.extension::<VerifiedVaultClient>().cloned();
            let (doc, count, excluded) = resident
                .on_lane(move |r| {
                    r.with(|local| {
                        local.client_as(&request, verified.as_ref())?;
                        snapshot(r, local)
                    })
                })
                .await?;
            let path = call.body.path;
            let target = path.clone();
            tokio::task::spawn_blocking(move || write(Path::new(&target), &doc))
                .await
                .map_err(|_| Error::refused(503, "Couldn't save the export."))??;
            typed::<post_kuvo_vault_export::Spec, 200>(
                json!({"path":path,"items":count,"excluded":excluded}),
            )
        }
    });
}
