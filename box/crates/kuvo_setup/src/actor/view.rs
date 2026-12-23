//! What clients are shown of the setup, made from the accepted link.
use super::*;

impl Owner {
    pub(super) fn refresh(&self) {
        if self.kind == ComputerKind::Machine
            && let Ok(Some(zone)) = preferences::follow_carried_zone(&self.files, &self.link, None)
            && let Err(error) = preferences::apply_zone(&self.files, &zone)
        {
            eprintln!("following the time zone from the Mac kit: {error}");
        }
        if let Ok(mut view) = make_view(
            &self.files,
            &self.link,
            self.identity.as_ref(),
            &self.lease,
            self.kind,
            &self.name,
            self.welcomed,
        ) {
            if self.subagents_dirty && let Some((_, revision)) = view.subagents_revision.as_mut() { *revision = 0; }
            self.views.send_if_modified(|old| {
                if old.setup == view.setup
                    && old.personalities == view.personalities
                    && old.clock == view.clock
                    && old.work_queue == view.work_queue
                    && old.marketplace == view.marketplace
                    && old.vault_catalog == view.vault_catalog
                    && old.usage == view.usage
                    && old.access == view.access
                    && old.pending_wipes == view.pending_wipes
                    && old.manage == view.manage
                    && old.local_wipe == view.local_wipe
                    && old.model_stars == view.model_stars
                    && old.secret == view.secret
                    && old.analytics == view.analytics
                    && old.queue_use_revision == view.queue_use_revision
                    && old.subagents_revision == view.subagents_revision
                    && old.whats_new_seen == view.whats_new_seen
                    && old.primary_bot_adoption == view.primary_bot_adoption
                    && old.ownership.id == view.ownership.id
                    && old.ownership.replacements == view.ownership.replacements
                    && old.ownership.grants_current == view.ownership.grants_current
                    && old.ownership.grants_disabled == view.ownership.grants_disabled
                {
                    return false;
                }
                *old = view;
                true
            });
        }
    }
}

pub(super) fn make_view(
    files: &Files,
    link: &Link,
    own: Option<&Identity>,
    lease: &lease::Client,
    kind: ComputerKind,
    name: &str,
    welcomed: bool,
) -> Result<View, Error> {
    let setup = link.setup().ok().filter(|_| own.is_some());
    // (Made by the computer that decided it, also once the main has moved on: the decision names
    // it, and no other computer would.)
    let primary_bot_adoption = setup.and_then(|setup| {
        let adoption = link.extra.get("primaryBotAdoption")?;
        let id = adoption["id"].as_str().filter(|id| kuvo_peers::directory::is_primary_bot(id))?;
        (adoption["setup"].as_str() == Some(&setup.position.id)).then(|| (id.to_owned(), setup.position.id.clone()))
    });
    let mut view = json!({
        "setup": null, "epoch": null, "primary": null,
        "you": { "key": own.map(|own| &own.public), "role": null },
        "computers": [], "heldBy": [], "welcomed": welcomed,
        "startsFromOthers": {
            "value": link.extra.get("startsFromOthers").and_then(Value::as_str).filter(|value| matches!(*value, "on" | "off")),
            "default": if setup.map_or(kind == ComputerKind::Mac, |s| s.role == Role::Primary) { "off" } else { "on" },
        },
    });
    if let Some(setup) = setup {
        let mut roster = link.member_list()?.boxes;
        roster.sort_by_key(|peer| peer.key != setup.position.primary);
        let mut computers = Vec::new();
        for peer in roster.into_iter().take(65) {
            let name = link
                .value(SharedKind::SetupNames)
                .and_then(|names| names.get(&peer.key))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(&peer.name);
            let primary = peer.key == setup.position.primary;
            if primary {
                view["primary"] = json!({"key": peer.key, "name": name, "kind": peer.kind});
            }
            computers.push(json!({
                "key": peer.key, "name": name, "kind": peer.kind,
                "role": if primary { Role::Primary } else { Role::Member }, "app": peer.kind == ComputerKind::Mac,
            }));
        }
        view["setup"] = json!(setup.position.id);
        view["epoch"] = json!(setup.position.epoch);
        view["you"]["role"] = json!(setup.role);
        view["computers"] = json!(computers);
        if let Some(conflict) = setup.extra.get("conflict") {
            view["conflict"] = conflict.clone();
        }
        if lease
            .seen
            .as_ref()
            .is_none_or(|l| l.holder == setup.position.primary)
        {
            let warning = if setup.role == Role::Primary
                && link
                    .member_list()
                    .is_ok_and(|roster| roster.boxes.len() > 1)
                && !lease.holds(link)
            {
                Some(Error::Fenced.to_string())
            } else if link
                .member_list()
                .is_ok_and(|roster| roster.boxes.len() > 1)
                && lease.seen.as_ref().is_some_and(|l| l.relay_host)
            {
                Some("The main computer also runs Kuvo's relay. If this computer goes offline, another computer can't take over.".into())
            } else {
                None
            };
            if let Some(warning) = warning {
                view["leadershipWarning"] = json!(warning);
            }
        }
    }
    let access = paired_access(link, own)?;
    let ownership = if let Some(setup) = setup {
        let roster = link.member_list()?;
        let mut replacements = std::collections::BTreeMap::new();
        for removed in &roster.left {
            let name = format!("replacement:{removed}");
            let replacement = link
                .value(SharedKind::OwnershipRecovery)
                .and_then(|entries| entries.get(&name))
                .or_else(|| {
                    link.value(SharedKind::OwnershipAssignments)
                        .and_then(|entries| entries.get(&name))
                });
            if let (Some(old), Some(next)) = (
                decode_exact(removed),
                replacement
                    .and_then(|row| row["computer"].as_str())
                    .and_then(decode_exact),
            ) {
                replacements.insert(old, next);
            }
        }
        kuvo_peers::ownership::SetupState {
            id: Some(setup.position.id.clone()),
            replacements,
            grants_disabled: access.disabled,
            // After restart, a member waits for this process to observe the
            // current setup holder instead of authorizing from a stale lease.
            // (Whether anyone had the first run here has nothing to do with it:
            // a headless member never does.)
            grants_current: setup.role == Role::Primary || lease.holds(link),
        }
    } else {
        kuvo_peers::ownership::SetupState::default()
    };
    Ok(View {
        setup: view,
        access,
        ownership,
        insight_origins: link.historical_insight_origins().unwrap_or_default(),
        analytics: super::analytics::Shared::of(link.value(SharedKind::SetupAnalytics)),
        queue_use_revision: super::queue_use::revision(link),
        subagents_revision: super::subagents::revision(link),
        whats_new_seen: super::whats_new::kept(link),
        primary_bot_adoption,
        model_stars: link
            .value(SharedKind::SetupStarredModels)
            .map(|value| model_stars::list(Some(value))),
        local_wipe: crate::wipe::ready_for_shutdown(files.root(), link),
        pending_wipes: removal::pending_wipes(link),
        manage: manage_facts::manage_facts(files, link, own, lease, kind),
        personalities: match preferences::library(files, link) {
            Ok(library) => Ok(library.document()),
            Err(Error::PersonalityVersion(version)) => Err(PersonalityProblem::Version(version)),
            Err(error) => {
                eprintln!("Kuvo could not read the personality library: {error}");
                Err(PersonalityProblem::Unreadable)
            },
        },
        clock: preferences::clock(files, link, name)?,
        zone: preferences::zone(files, link)?.map(|zone| zone.with_rules()),
        link_id: link.id.as_deref().filter(|id| !id.is_empty()).map(str::to_owned),
        secret: own.map(|own| own.secret),
        work_queue: work_queue::accepted(link),
        marketplace: marketplace::accepted(link, lease.waiting_for_skills()),
        vault_catalog: vault_catalog::accepted(link),
        usage: UsageSetup::accepted(link),
        choices: crate::choices::SetupChoices::accepted(link),
    })
}

pub(crate) fn project_membership(
    link: &mut Link,
    roster: &Membership,
    own: &Identity,
) -> Result<(), Error> {
    let setup = link.setup()?.clone();
    let primary = &setup.position.primary;
    let here = setup.role == Role::Primary;
    if here {
        for key in ["mac", "macNames", "macSeen", "macSigns"] {
            link.extra.shift_remove(key);
        }
        link.extra.insert("macs".into(), json!([]));
        link.extra.insert(
            "macPeers".into(),
            json!(
                roster
                    .boxes
                    .iter()
                    .filter(|peer| peer.key != own.public)
                    .collect::<Vec<_>>()
            ),
        );
        link.extra.insert(
            "left".into(),
            json!(roster.left.iter().rev().take(64).rev().collect::<Vec<_>>()),
        );
        link.extra.insert("removedHere".into(), json!(roster.left));
        for (field, portable) in [
            ("macMoved", "moved"),
            ("removalRevisions", "removalRevisions"),
            ("memberRemovals", "removals"),
            ("wipePreparations", "wipePreparations"),
            ("mergedComputers", "mergedComputers"),
        ] {
            if let Some(value) = roster.extra.get(portable) {
                link.extra.insert(field.into(), value.clone());
            } else {
                link.extra.shift_remove(field);
            }
        }
        let recoveries = crate::installer::recoveries(link, roster);
        if recoveries.is_empty() {
            link.extra.shift_remove("installerRecoveries");
        } else {
            link.extra
                .insert("installerRecoveries".into(), Value::Object(recoveries));
        }
    } else {
        let name = roster
            .boxes
            .iter()
            .find(|entry| &entry.key == primary)
            .map(|peer| &peer.name);
        link.extra.insert("mac".into(), json!(primary));
        link.extra.insert("macs".into(), json!([primary]));
        link.extra
            .insert("macNames".into(), json!({(primary): name}));
        link.extra
            .insert("macSigns".into(), json!({(primary): setup.sign}));
        for field in ["macPeers", "macMoved", "left", "removedHere"] {
            link.extra.shift_remove(field);
        }
    }
    let grants = link.grants(roster, &own.public);
    let mut projected = Vec::new();
    for device in roster.devices() {
        let Some(key) = device
            .get("key")
            .and_then(Value::as_str)
            .and_then(decode_exact::<32>)
        else {
            continue;
        };
        if let Some(grant) = grants.get(&key)
            && device
                .get("pairing")
                .and_then(Value::as_str)
                .unwrap_or_default()
                == grant.id
        {
            let old = link
                .extra
                .get("phones")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|old| old.get("key") == device.get("key"));
            let mut row = json!({
                "key": encode(&key), "name": grant.name, "pairing": grant.id,
                "from": if here { "pair" } else { "mac" },
                "added": old.and_then(|row| row.get("added")).and_then(Value::as_u64).unwrap_or_else(|| lease::wall() / 1000),
            });
            if let Some(address) = old
                .and_then(|row| row.get("address"))
                .or_else(|| device.get("address"))
            {
                row["address"] = address.clone();
            }
            if device.get("kind").and_then(Value::as_str) == Some("desktop") {
                row["kind"] = json!("desktop");
            }
            if !here {
                row["mac"] = json!(primary);
            }
            projected.push(row);
        }
    }
    link.extra.insert("phones".into(), json!(projected));
    if let Some(removed) = roster
        .extra
        .get("devices")
        .and_then(|devices| devices.get("removed"))
    {
        link.extra.insert("removed".into(), removed.clone());
    }
    if let Some(history) = roster
        .extra
        .get("computerHistory")
        .filter(|history| history.get("setup").and_then(Value::as_str) == Some(&setup.position.id))
    {
        link.extra.insert("computerHistory".into(), history.clone());
    } else {
        link.extra.shift_remove("computerHistory");
    }
    Ok(())
}
