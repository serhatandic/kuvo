//! The shared additions from a standalone computer. Membership still uses ordinary enrollment:
//! the old roster, devices and settings are never imported.
use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Error, QueueLabel, QueueLabelLibrary, SharedKind,
    model::{Identity, Link},
    preferences,
    storage::Files,
};

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Work {
    previous: String,
    setup: String,
    labels: Vec<QueueLabel>,
    personalities: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    marketplace: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct JoinedWork {
    pub previous: String,
    pub setup: String,
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    personalities: BTreeMap<String, String>,
}

fn labels(files: &Files, link: &Link) -> Result<QueueLabelLibrary, Error> {
    let value = match link.value(SharedKind::QueueLabels) {
        Some(value) => value.clone(),
        None => files
            .queue_state(kuvo_store::work_queue::state::LABELS)?
            .unwrap_or_default(),
    };
    Ok(QueueLabelLibrary {
        labels: serde_json::from_value(value.get("labels").cloned().unwrap_or(json!([])))
            .map_err(|_| Error::Invalid("Work Queue labels"))?,
        removed: serde_json::from_value(value.get("removed").cloned().unwrap_or(json!([])))
            .map_err(|_| Error::Invalid("Work Queue labels"))?,
    })
}

impl Work {
    pub(super) fn read(files: &Files, link: &Link) -> Result<Option<Self>, Error> {
        // Older retained work can predate a setup identity. Give that numbering
        // space an origin too, kept in the enrollment record until activation.
        let previous = match Identity::read(link) {
            Ok(own) => own.public,
            Err(_) => kuvo_wire::keys::encode(&crate::random::<32>()?),
        };
        let setup = match link.setup() {
            Ok(setup) => setup.position.id.clone(),
            Err(_) => format!("set_{}", kuvo_wire::keys::encode(&crate::random::<16>()?)),
        };
        let labels = labels(files, link)?;
        let personalities = preferences::library(files, link)?.shared();
        Ok(Some(Self {
            previous,
            setup,
            labels: labels
                .labels
                .into_iter()
                .filter(|label| !labels.removed.contains(&label.id))
                .collect(),
            personalities,
            marketplace: match link.value(SharedKind::MarketplaceInstallations) {
                Some(value) => Some(value.clone()),
                None if link.setup.is_none() => files.read("box/marketplace/standalone-v1.json")?,
                None => None,
            }.map(|doc| crate::marketplace_data::blobs::inline(files.root(), &doc, true)
                .map_err(|_| Error::Invalid("joining skill files"))).transpose()?,
        }))
    }

    pub(super) fn keep_origin(&mut self, old: Work) {
        self.previous = old.previous;
        self.setup = old.setup;
    }
}

/// Add the incoming labels and map their IDs, using the main's names and definitions. A label
/// with an ID in use by a different name (or a removed label) gets a fresh ID.
fn merge_labels(
    library: &mut QueueLabelLibrary,
    offered: &[QueueLabel],
) -> Result<BTreeMap<String, String>, Error> {
    let mut ids: HashSet<_> = library
        .removed
        .iter()
        .cloned()
        .chain(library.labels.iter().map(|label| label.id.clone()))
        .collect();
    let mut map = BTreeMap::new();
    for label in offered {
        if !crate::actor::work_queue::label_id(&label.id)
            || !(1..=40).contains(&label.name.encode_utf16().count())
            || !(1..=20).contains(&label.color.len())
        {
            return Err(Error::Invalid("Work Queue label library"));
        }
        let id = if let Some(known) = library
            .labels
            .iter()
            .find(|known| known.name.to_lowercase() == label.name.to_lowercase())
        {
            known.id.clone()
        } else {
            let mut label = label.clone();
            if !ids.insert(label.id.clone()) {
                loop {
                    let id = format!("lbl_{}", hex::encode(crate::random::<12>()?));
                    if ids.insert(id.clone()) {
                        label.id = id;
                        break;
                    }
                }
            }
            let id = label.id.clone();
            library.labels.push(label);
            id
        };
        map.insert(label.id.clone(), id);
    }
    Ok(map)
}

/// The Marketplace registry is keyed by app ID or skill name. Main definitions (and removed
/// skills) take precedence; only live additions are brought into it.
fn merge_marketplace(main: Option<&Value>, offered: &Value) -> Result<Value, Error> {
    use crate::marketplace_data::{MAX_BYTES, parse_installations, removal_for};
    let bad = |_| Error::Invalid("Marketplace installations");
    let mut main = parse_installations(main).map_err(bad)?;
    // A reference alone on a joining computer isn't available here.
    if crate::marketplace_data::blobs::has_refs(offered) {
        return Err(Error::Invalid("joining skill files"));
    }
    let offered = parse_installations(Some(offered)).map_err(bad)?;
    for app in offered.apps {
        if !main.removed_apps.contains(&app.id) && !main.apps.iter().any(|old| old.id == app.id) {
            main.apps.push(app);
        }
    }
    for skill in offered.skills {
        if removal_for(&main, &skill.name).is_none()
            && !main.skills.iter().any(|old| old.name == skill.name)
        {
            main.skills.push(skill);
        }
    }
    let value = json!(main);
    if serde_json::to_vec(&value)
        .map_err(|_| Error::Invalid("Marketplace installations"))?
        .len()
        > MAX_BYTES
    {
        return Err(Error::Capacity);
    }
    Ok(value)
}

pub(crate) fn include(
    files: &Files,
    main: &mut Link,
    own: &Identity,
    work: &Work,
) -> Result<JoinedWork, Error> {
    if kuvo_wire::keys::decode_exact::<32>(&work.previous).is_none()
        || !work
            .setup
            .strip_prefix("set_")
            .is_some_and(|id| crate::model::safe_token(id, 22, 22))
    {
        return Err(Error::Invalid("joining computer"));
    }
    let mut library = labels(files, main)?;
    let before = library.clone();
    let label_map = merge_labels(&mut library, &work.labels)?;
    if before != library {
        main.put(own, SharedKind::QueueLabels, json!(library), None, None)?;
    }
    let mut personalities = preferences::library(files, main)?;
    let before = personalities.shared();
    let personality_map = personalities.include_joining(&work.personalities)?;
    if before != personalities.shared() {
        main.put(
            own,
            SharedKind::SetupPersonalities,
            personalities.shared(),
            None,
            None,
        )?;
    }
    if let Some(offered) = &work.marketplace {
        let combined =
            merge_marketplace(main.value(SharedKind::MarketplaceInstallations), offered)?;
        if main.value(SharedKind::MarketplaceInstallations) != Some(&combined) {
            main.put(
                own,
                SharedKind::MarketplaceInstallations,
                combined,
                None,
                None,
            )?;
        }
    }
    Ok(JoinedWork {
        previous: work.previous.clone(),
        setup: work.setup.clone(),
        labels: label_map,
        personalities: personality_map,
    })
}

pub(super) fn map_bots(files: &Files, work: &JoinedWork, key: &str) -> Result<(), Error> {
    if files
        .path("bots")
        .symlink_metadata()
        .is_ok_and(|info| !info.is_dir())
    {
        return Err(Error::Invalid("bot folder"));
    }
    for bot in files.names("bots")? {
        if !bot
            .strip_prefix("bot_")
            .is_some_and(|id| crate::model::safe_token(id, 1, 80))
        {
            continue;
        }
        let folder = files.path(&format!("bots/{bot}"));
        let relative = format!("bots/{bot}/bot.json");
        if !folder.symlink_metadata().is_ok_and(|info| info.is_dir())
            || !files
                .path(&relative)
                .symlink_metadata()
                .is_ok_and(|info| info.is_file())
        {
            continue;
        }
        let mut record = match files.read::<Value>(&relative) {
            Ok(Some(record)) => record,
            Ok(None) => continue,
            Err(error) => {
                eprintln!("Couldn't read a bot while adding this computer: {error}");
                continue;
            }
        };
        let mut changed = false;
        // Membership has been accepted. The former setup's primary is no longer
        // primary here. The resident settles this marker before publishing bots,
        // using the normal conversation/cleanup machinery.
        if record["id"] == bot
            && record["primarySetup"] == work.setup
            && bot.strip_prefix("bot_primary").is_some_and(|tail| {
                tail.len() == 20 && tail.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            && let Some(fields) = record.as_object_mut()
        {
            fields.remove("primarySetup");
            fields.insert("primaryJoin".into(), json!(work.setup));
            changed = true;
        }
        if record["personalityJoined"] != key
            && let Some(id) = record["personality"].as_str()
            && let Some(mapped) = work.personalities.get(id)
            && id != mapped
        {
            record["personality"] = json!(mapped);
            record["personalityJoined"] = json!(key);
            changed = true;
        }
        if changed {
            files.write(&relative, &record)?;
        }
    }
    Ok(())
}
