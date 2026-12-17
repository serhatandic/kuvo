//! Opening the setup from what's saved, and starting its owner.
use super::*;

impl SetupRuntime {
    pub async fn prepare(
        home: &Path,
        name: String,
        mac: bool,
        relay: Option<String>,
    ) -> Result<PreparedSetup, Error> {
        let files = Files::new(home.to_owned());
        let kind = if mac {
            ComputerKind::Mac
        } else {
            ComputerKind::Machine
        };
        let test_clock = relay
            .as_deref()
            .and_then(|value| reqwest::Url::parse(value).ok())
            .is_some_and(|url| matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")));
        let overlay = if mac {
            validate_disk(&files)?;
            mac_host::read(&files, &name, relay.clone()).await?
        } else {
            None
        };
        if let Some(overlay) = &overlay {
            predecessor::convert(&files, overlay, test_clock).await?;
        }
        let (link, identity) = tokio::task::spawn_blocking({
            let (home, files, name) = (home.to_owned(), files.clone(), name.clone());
            move || {
                let (link, identity) = open(&home, &files, &name, kind, relay, overlay)?;
                if kind == ComputerKind::Machine {
                    preferences::follow_carried_zone(
                        &files,
                        &link,
                        std::env::var("KUVO_TZ").ok().as_deref(),
                    )?;
                }
                if let Some(zone) = preferences::zone(&files, &link)? {
                    preferences::apply_zone(&files, &zone)?;
                }
                Ok::<_, Error>((link, identity))
            }
        })
        .await
        .map_err(|_| Error::Invalid("setup startup task"))??;
        let lease = lease::Client::new(&files, &link, test_clock)?;
        let welcomed = read_welcome(&files)?;
        Ok(PreparedSetup {
            files,
            link,
            identity,
            kind,
            name,
            lease,
            welcomed,
        })
    }

    pub fn handle(&self) -> SetupHandle {
        self.handle.clone()
    }
}


impl PreparedSetup {
    pub fn has_mac_identity(&self) -> bool {
        self.kind == ComputerKind::Mac && self.identity.is_some()
    }

    pub fn is_set_aside(&self) -> bool {
        self.link.setup.as_ref().is_some_and(|setup| setup.aside)
    }

    /// The native keeper checks this resident build identifier, including the foreground Mac.
    pub fn record_build(&self, build: &str) -> Result<(), Error> {
        self.files.write_bytes("run/link.version", build.as_bytes())
    }

    pub fn custody(&self) -> Option<std::sync::Arc<dyn kuvo_peers::ownership::Custody>> {
        let identity = self.identity.as_ref()?;
        let setup = self.link.setup().ok()?;
        crate::custody::client(setup.position.id.clone(), self.link.relay.as_deref()?, identity)
    }

    pub fn relay_config(&self) -> Result<Option<relay::Config>, Error> {
        self.identity
            .as_ref()
            .zip(self.link.relay.as_ref())
            .filter(|_| self.link.setup().is_ok())
            .map(|(own, url)| relay_config(&self.link, own, url, self.kind))
            .transpose()
    }

    /// Only the computer that actually originated this fresh setup receives the creation intent.
    /// A joined computer or an older setup never gets one.
    pub fn primary_bot_origin(&self) -> Option<(String, String)> {
        let setup = self.link.setup.as_ref()?;
        let origin = self.link.extra.get("primaryBotOrigin")?;
        (!setup.aside && origin["setup"].as_str() == Some(&setup.position.id))
            .then(|| Some((origin["id"].as_str()?.to_owned(), setup.position.id.clone()))).flatten()
    }

    /// This computer seeded Chief for an existing setup on update and holds the local intent to
    /// ensure it (retried until its receipt): the setup-wide decision is the signed shared entry.
    pub fn primary_bot_adoption(&self) -> Option<(String, String)> {
        let setup = self.link.setup.as_ref()?;
        let adoption = self.link.extra.get("primaryBotAdoption")?;
        if adoption["setup"].as_str() != Some(&setup.position.id) || adoption["settled"].as_bool() == Some(true) {
            return None;
        }
        Some((adoption["id"].as_str()?.to_owned(), setup.position.id.clone()))
    }

    pub fn peer_roster(&self) -> Option<Roster> {
        peer_roster(&self.link, self.identity.as_ref())
    }

    pub fn start(self, relay: Option<relay::RelayHandle>) -> Result<SetupRuntime, Error> {
        let (actor, activity_task) = self.owner(relay)?;
        let handle = actor.handle.clone();
        let task = tokio::spawn(actor.run());
        Ok(SetupRuntime { handle, task, activity_task })
    }

    pub(super) fn owner(self, relay: Option<relay::RelayHandle>) -> Result<(Owner, JoinHandle<()>), Error> {
        let network = relay.and_then(|relay| {
            let events = relay.subscribe()?;
            Some(SetupLink {
                sender: relay.sender,
                events,
            })
        });
        let Self {
            files,
            mut link,
            identity,
            kind,
            name,
            lease,
            welcomed,
        } = self;
        if let Err(error) = super::subagents::prepare_scope(&files, &link) { eprintln!("keeping local subagents: {error}"); }
        let subagents_dirty = super::subagents::mirror(&files, &link).inspect_err(|error| eprintln!("keeping your subagents: {error}")).is_err();
        if let Err(error) = super::queue_use::mirror(&files, &link) {
            eprintln!("keeping the setup's Work Queue preference: {error}");
        }
        let (tx, rx) = mpsc::channel(32);
        let mut view = make_view(
            &files,
            &link,
            identity.as_ref(),
            &lease,
            kind,
            &name,
            welcomed,
        )?;
        if subagents_dirty && let Some((_, revision)) = view.subagents_revision.as_mut() { *revision = 0; }
        let (views, view_rx) = watch::channel(view);
        let (ssh_routes, ssh) = watch::channel(None);
        let (rosters, roster_rx) =
            watch::channel(peer_roster(&link, identity.as_ref()).map(Arc::new));
        for field in ["sharedPending", "sharedInterrupted", "sharedReceipts"] {
            link.extra.shift_remove(field);
        }
        let (activity, activity_rx) = mpsc::channel(16);
        let activity_task = tokio::spawn(activity::track(files.clone(), activity_rx));
        let handle = SetupHandle {
            inbox: tx,
            views: view_rx,
            rosters: roster_rx,
            main_lapsed_elsewhere: Default::default(),
            lease_holder: Default::default(),
            ssh_routes,
            activity: activity.clone(),
            files: files.clone(),
            legacy: None,
            peers: None,
            heard: Default::default(),
            restarts: Default::default(),
        };
        let pending_whats_new = whats_new::read_pending(&files);
        let actor = Owner {
            handle,
            files,
            link,
            identity,
            kind,
            name,
            lease,
            welcomed,
            network,
            rx,
            views,
            rosters,
            exports: vec![],
            parts: Parts::default(),
            installer_work_parts: Default::default(),
            manifests: VecDeque::new(),
            pending_tips: VecDeque::new(),
            pending_handover: None,
            unlink_challenge: None,
            pending_devices: HashMap::new(),
            pending_queue_labels: HashMap::new(),
            pending_stars: HashMap::new(),
            next_stars_offer: Instant::now(),
            next_whats_new_offer: pending_whats_new.as_ref().map(|_| Instant::now()),
            pending_whats_new,
            forwarding: computer_requests::Forwarding::default(),
            subagents_dirty,
            ssh,
            forwarded_handover: None,
            next: Some(Instant::now()),
            next_edits: Some(Instant::now()),
            next_digest: Instant::now(),
            member_documents: HashMap::new(),
            activity: activity.clone(),
        };
        actor.write_card()?;
        Ok((actor, activity_task))
    }
}

impl Drop for SetupRuntime {
    fn drop(&mut self) {
        self.task.abort();
        self.activity_task.abort();
    }
}

pub(crate) fn validate_disk(files: &Files) -> Result<(), Error> {
    if let Some(layout) = files.read::<Value>("folder-version.json")?
        && (layout
            .get("version")
            .and_then(Value::as_u64)
            .is_none_or(|version| version > 23)
            || layout.get("upgradingTo").is_some())
    {
        return Err(Error::Version("setup folder layout"));
    }
    let link = files.read::<Link>(LINK)?;
    if link.as_ref().is_some_and(|link| link.format_version > 1) {
        return Err(Error::Version("link state"));
    }
    if link
        .as_ref()
        .and_then(|link| link.setup.as_ref())
        .is_some_and(|setup| !setup.aside && (!setup.managed || !setup.checkpointed))
    {
        return Err(Error::Version("unconverted setup"));
    }
    Ok(())
}

pub(super) fn established_identity(
    files: &Files,
    link: &Link,
    kind: ComputerKind,
    native: bool,
) -> Result<Option<Identity>, Error> {
    let Some(setup) = &link.setup else {
        return Ok(None);
    };
    validate_position(&setup.position)?;
    if kind == ComputerKind::Mac && !native {
        return Ok(None);
    }
    let identity = Identity::read(link)?;
    if !setup.aside {
        validate_shared(&link.shared)?;
        let members = link.member_list()?;
        let current = members.boxes.iter().any(|peer| {
            peer.key == identity.public && peer.sign.as_deref() == Some(&identity.sign)
        });
        let retired =
            !current && setup.role == Role::Member && removal::retired_member(&members, &identity);
        if (!current && !retired)
            || (setup.role == Role::Primary) != (setup.position.primary == identity.public)
        {
            return Err(Error::Invalid("local setup membership"));
        }
        if let Some(envelope) = link.leadership.get(&setup.position.epoch) {
            let doc = documents::verify(envelope.clone())?;
            let cert = checkpoint::certificate(&doc)?;
            if cert.setup != setup.position || encode(&doc.origin) != setup.sign {
                return Err(Error::Invalid("stored leadership"));
            }
            let (shared, _) = checkpoint::resolve(files, &doc, &cert)?;
            if retired
                && !removal::retired_member(
                    &crate::model::membership(&shared, &cert.setup, &setup.sign)?,
                    &identity,
                )
            {
                return Err(Error::Invalid("stored leadership has no local removal"));
            }
        } else if retired
            || setup.role == Role::Primary
            || !setup
                .extra
                .get("leadershipHash")
                .and_then(Value::as_str)
                .is_some_and(|h| safe_token(h, 11, 11))
        {
            return Err(Error::Invalid("missing stored leadership"));
        }
    }
    Ok(Some(identity))
}

pub(super) fn open(
    home: &Path,
    files: &Files,
    name: &str,
    kind: ComputerKind,
    relay: Option<String>,
    overlay: Option<mac_host::Overlay>,
) -> Result<(Link, Option<Identity>), Error> {
    let _lock = files.lock_link()?;
    validate_disk(files)?;
    let saved = files.read::<Link>(LINK)?;
    let fresh = saved.is_none() && !read_welcome(files)?
        && files.names("bots")?.iter().all(|name| !name.starts_with("bot_"))
        && files.names("agents/sessions")?.is_empty();
    let saved_had_relay = saved.as_ref().is_some_and(|link| link.relay.is_some());
    let mut link = saved.unwrap_or_default();
    let native = overlay.is_some();
    if let Some(overlay) = overlay {
        overlay.apply(&mut link);
    }
    if link.relay.is_none() {
        link.relay = relay
            .filter(|value| {
                reqwest::Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "ws" | "wss"))
            })
            .map(|mut value| {
                if value.ends_with('/') {
                    value.pop();
                }
                value
            });
    }
    let migrated_relay = if let Some(relay) = link.relay.as_deref() {
        let migrated = crate::migrate_relay(relay);
        if migrated != relay {
            link.relay = Some(migrated.to_owned());
            true
        } else {
            false
        }
    } else {
        false
    };
    // Keep the moved address in the saved link, including when this open returns before its next save.
    if migrated_relay && saved_had_relay && kind == ComputerKind::Machine {
        write_link(files, &link, kind)?;
    }
    if link.setup.is_some() {
        let identity = established_identity(files, &link, kind, native)?;
        if let Some(identity) = &identity {
            let mut changed = remember_link_key(&mut link, identity, kind);
            if seed_primary_adoption(files, &mut link, identity, home)? {
                changed = true;
            }
            if changed {
                write_link(files, &link, kind)?;
            }
        }
        return Ok((link, identity));
    }

    if (kind == ComputerKind::Mac && !native)
        || [
            "localUnlink",
            "localWipe",
            "removalSource",
            "macRotation",
            "mac",
        ]
        .iter()
        .any(|key| link.extra.get(*key).is_some_and(|v| !v.is_null()))
        || link
            .extra
            .get("macs")
            .and_then(Value::as_array)
            .is_some_and(|macs| !macs.is_empty())
        || installer_pending(&link)
        || home
            .parent()
            .is_some_and(|parent| parent.join(".kuvo-code-adding").symlink_metadata().is_ok())
    {
        return Ok((link, None));
    }
    if link.key.is_none() {
        link.key = Some(encode(&random::<32>()?));
    }
    if link.sign.is_none() {
        link.sign = Some(encode(&random::<32>()?));
    }
    if link.secret.is_none() {
        link.secret = Some(encode(&random::<32>()?));
    }
    link.name.get_or_insert_with(|| name.into());
    let own = Identity::read(&link)?;
    bootstrap(files, &mut link, &own, kind)?;
    if fresh {
        let id = new_primary_bot_id()?;
        let setup_id = link.setup()?.position.id.clone();
        link.extra.insert("primaryBotOrigin".into(), json!({
            "setup": setup_id, "id": id.clone(),
        }));
        link.put(
            &own,
            SharedKind::SetupPrimaryBot,
            json!({ "setup": setup_id, "id": id }),
            None,
            None,
        )?;
    } else {
        seed_primary_adoption(files, &mut link, &own, home)?;
    }
    write_link(files, &link, kind)?;
    Ok((link, Some(own)))
}

fn new_primary_bot_id() -> Result<String, Error> {
    Ok(format!("bot_primary{}", random::<10>()?.iter().map(|byte| format!("{byte:02x}")).collect::<String>()))
}

/// An existing setup that finished its first run gets Chief once, as the main computer and never
/// on a guest, a set-aside setup or a sandbox. The signed shared entry records the decision once
/// for the whole setup (the chosen id, or settled when an earlier deletion or receipt says none),
/// and the local intent on this computer ensures it; a later main or restart skips it.
fn seed_primary_adoption(files: &Files, link: &mut Link, own: &Identity, home: &Path) -> Result<bool, Error> {
    let Some(setup) = link
        .setup
        .as_ref()
        .filter(|setup| !setup.aside && setup.role == Role::Primary && setup.position.primary == own.public)
    else {
        return Ok(false);
    };
    if crate::leaving::rented(home) || installer_pending(link) {
        return Ok(false);
    }
    let setup_id = setup.position.id.clone();
    if link.value(SharedKind::SetupPrimaryBot).is_some() {
        return Ok(false);
    }
    if let Some(origin) = link
        .extra
        .get("primaryBotOrigin")
        .filter(|origin| origin["setup"].as_str() == Some(&setup_id))
        .and_then(|origin| origin["id"].as_str())
        .filter(|id| kuvo_peers::directory::is_primary_bot(id))
    {
        link.put(
            own,
            SharedKind::SetupPrimaryBot,
            json!({ "setup": setup_id, "id": origin }),
            None,
            None,
        )?;
        return Ok(true);
    }
    if !read_welcome(files)? {
        return Ok(false);
    }
    let existing = files
        .names("bots")?
        .into_iter()
        .find(|name| kuvo_peers::directory::is_primary_bot(name));
    let receipt = files.names("run/primary-bots")?.into_iter().find_map(|name| {
        name.strip_suffix(".json")
            .filter(|id| kuvo_peers::directory::is_primary_bot(id))
            .map(str::to_owned)
    });
    let deleted = files
        .read::<Value>("bots/deleted.json")?
        .and_then(|kept| {
            kept["deleted"]
                .as_array()
                .and_then(|rows| rows.iter().filter_map(Value::as_str).find(|id| kuvo_peers::directory::is_primary_bot(id)))
                .map(str::to_owned)
        });
    let (entry, id) = if let Some(id) = existing {
        (json!({ "setup": setup_id, "id": id }), Some(id))
    } else if receipt.is_some() || deleted.is_some() {
        (json!({ "setup": setup_id, "settled": true }), None)
    } else {
        let id = new_primary_bot_id()?;
        (json!({ "setup": setup_id, "id": id }), Some(id))
    };
    link.put(own, SharedKind::SetupPrimaryBot, entry, None, None)?;
    if let Some(id) = id {
        link.extra.insert("primaryBotAdoption".into(), json!({ "setup": setup_id, "id": id }));
    } else {
        link.extra.shift_remove("primaryBotAdoption");
    }
    Ok(true)
}

pub(crate) fn bootstrap(
    files: &Files,
    link: &mut Link,
    own: &Identity,
    kind: ComputerKind,
) -> Result<(), Error> {
    let position = Position {
        id: format!("set_{}", encode(&random::<16>()?)),
        epoch: 1,
        primary: own.public.clone(),
    };
    let roster = json!({
        "boxes": [own.self_peer(kind, link.name.as_deref().unwrap_or_default())], "left": [], "moved": [],
        "devices": { "phones": link.extra.get("phones").cloned().unwrap_or_else(|| json!([])), "removed": [] },
        "removalRevisions": {},
    });
    link.shared.clear();
    link.shared_outcomes.clear();
    link.leadership.clear();
    link.shared_setup = Some(position.id.clone());
    link.shared.insert(
        SharedKind::MembershipAndAccess,
        crate::model::Entry {
            sequence: 1,
            value: roster,
            offline_edits: None,
        },
    );
    let cert = checkpoint::build(files, own, position.clone(), None, 1, link)?;
    link.leadership.insert(1, cert.envelope);
    link.setup = Some(new_setup(position, own.sign.clone(), Role::Primary));
    link.format_version = 1;
    link.extra.entry("phones").or_insert_with(|| json!([]));
    remember_link_key(link, own, kind);
    Ok(())
}

pub(crate) fn remember_link_key(link: &mut Link, own: &Identity, kind: ComputerKind) -> bool {
    if link
        .extra
        .get("macRotation")
        .is_some_and(|value| !value.is_null())
        || kind == ComputerKind::Machine
            && (link
                .extra
                .get("mac")
                .and_then(Value::as_str)
                .is_some_and(|mac| !mac.is_empty())
                || link
                    .extra
                    .get("macs")
                    .and_then(Value::as_array)
                    .is_some_and(|macs| !macs.is_empty()))
    {
        return false;
    }
    let former = link.extra.get("keyNow").and_then(Value::as_str);
    if former == Some(&own.public) {
        return false;
    }
    if let Some(former) = former.filter(|key| !key.is_empty()) {
        let mut before = link
            .extra
            .get("keysBefore")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        before.retain(|key| key != &own.public && key != former);
        before.push(json!(former));
        before.drain(..before.len().saturating_sub(8));
        link.extra.insert("keysBefore".into(), json!(before));
    }
    link.extra.insert("keyNow".into(), json!(own.public));
    true
}

fn disk_link(link: &Link, kind: ComputerKind) -> std::borrow::Cow<'_, Link> {
    if kind != ComputerKind::Mac {
        return std::borrow::Cow::Borrowed(link);
    }
    let mut kept = link.clone();
    kept.key = None;
    kept.secret = None;
    kept.sign = None;
    kept.name = None;
    kept.relay = None;
    std::borrow::Cow::Owned(kept)
}

/// Save an actor change without replacing fields that another locked writer changed.
pub(crate) fn update_link(files: &Files, before: &Link, next: &mut Link, kind: ComputerKind) -> Result<(), Error> {
    let path = files.path(LINK);
    let _lock = files.lock_link()?;
    let before = disk_link(before, kind);
    let after = disk_link(next, kind);
    let mut saved = kuvo_store::link::merge(&path, before.as_ref(), after.as_ref(), kind == ComputerKind::Mac, |current| {
        if kind == ComputerKind::Mac {
            for key in ["key", "sign", "secret", "name", "relay"] { current.shift_remove(key); }
        }
        for key in ["sharedPending", "sharedInterrupted", "sharedReceipts"] { current.shift_remove(key); }
        // Opening a machine may have supplied its relay before its first save.
        if kind == ComputerKind::Machine && !current.contains_key("relay") {
            if let Some(relay) = &after.relay { current.insert("relay".into(), json!(relay)); }
        }
    }).map_err(|source| Error::File { action: "save", path, source })?;
    if kind == ComputerKind::Mac {
        saved.key.clone_from(&next.key);
        saved.sign.clone_from(&next.sign);
        saved.secret.clone_from(&next.secret);
        saved.name.clone_from(&next.name);
        saved.relay.clone_from(&next.relay);
    }
    saved.devices_disabled = next.devices_disabled;
    *next = saved;
    Ok(())
}

pub(crate) fn write_link(files: &Files, link: &Link, kind: ComputerKind) -> Result<(), Error> {
    let path = files.path(LINK);
    kuvo_store::link::write(&path, disk_link(link, kind).as_ref())
        .map_err(|source| Error::File { action: "save", path, source })
}

pub(crate) fn new_setup(position: Position, sign: String, role: Role) -> Setup {
    Setup {
        position,
        sign,
        role,
        aside: false,
        managed: true,
        checkpointed: true,
        extra: Default::default(),
    }
}

pub(super) fn peer_roster(link: &Link, identity: Option<&Identity>) -> Option<Roster> {
    let own = identity?;
    let setup = link.setup().ok()?;
    let roster = link.member_list().ok()?;
    let listed = roster.boxes.iter().any(|peer| peer.key == own.public);
    let named = link.value(SharedKind::SetupNames);
    let mut name = link.name.clone().unwrap_or_default();
    let mut members = Vec::new();
    for peer in roster.boxes.into_iter().filter(|_| listed) {
        let title = named
            .and_then(|names| names.get(&peer.key))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(&peer.name)
            .to_owned();
        if peer.key == own.public {
            name = title;
        } else if let Some(key) = decode_exact(&peer.key) {
            members.push(Member {
                id: peer.extra.get("id").and_then(Value::as_str)
                    .filter(|id| !id.is_empty()).map(|id| id.chars().take(200).collect()),
                key,
                address: decode_exact(&peer.address),
                name: title,
                kind: if peer.kind == ComputerKind::Mac {
                    PeerKind::Mac
                } else {
                    PeerKind::Machine
                },
            });
        }
    }
    Some(Roster {
        here: decode_exact(&own.public),
        name,
        main: decode_exact(&setup.position.primary),
        members,
    })
}

pub(super) fn relay_config(
    link: &Link,
    identity: &Identity,
    url: &str,
    kind: ComputerKind,
) -> Result<relay::Config, Error> {
    let roster = link.member_list()?;
    let listed = roster.boxes.iter().any(|peer| peer.key == identity.public);
    let grants = if link.devices_disabled {
        HashMap::new()
    } else {
        link.grants(&roster, &identity.public)
    };
    Ok(relay::Config {
        url: url.into(),
        secret: identity.secret,
        key: identity.key,
        peers: roster.hosts(&identity.public).filter(|_| listed).collect(),
        legacy_enrollers: vec![],
        grants: grants
            .into_iter()
            .map(|(key, grant)| (key, grant.id))
            .collect(),
        hello: BoxHello {
            v: 1,
            kind: match kind {
                ComputerKind::Mac => kuvo_peers::session::ComputerKind::Mac,
                ComputerKind::Machine => kuvo_peers::session::ComputerKind::Machine,
            },
            name: link.name.clone().unwrap_or_default(),
            app: env!("CARGO_PKG_VERSION").into(),
            engine: None,
        },
    })
}

pub(super) fn read_welcome(files: &Files) -> Result<bool, Error> {
    versioned_marker(files, WELCOME)
}

pub(super) fn versioned_marker(files: &Files, path: &str) -> Result<bool, Error> {
    let entry = files.read::<Value>(path)?;
    if entry
        .as_ref()
        .and_then(|entry| entry.get("formatVersion"))
        .is_some_and(|v| !matches!(v.as_f64(), Some(0.0 | 1.0)))
    {
        return Err(Error::Version("setup marker"));
    }
    Ok(entry.is_some())
}

/// Whether this computer may change its setup now: it's the main computer, signed as itself and
/// not set aside, and nothing it waits on (an installer, a rotation, a merge, a wipe, its relay
/// lease) holds it back.
pub(super) fn writable(link: &Link, own: &Identity, lease: &lease::Client) -> Result<(), Error> {
    let setup = link.setup()?;
    let roster = link.member_list()?;
    if link.disabled(&roster, &own.public)
        || setup.role != Role::Primary
        || setup.position.primary != own.public
        || setup.sign != own.sign
    {
        return Err(Error::Conflict);
    }
    let relay_roster_dirty =
        roster.boxes.len() == 1 && !roster.left.is_empty() && !lease.roster_current(link);
    if installer_pending(link)
        || ["macRotation", "setupMerge", "localWipe"]
            .iter()
            .any(|field| link.extra.get(*field).is_some_and(|v| !v.is_null()))
        || ((roster.boxes.len() > 1 || relay_roster_dirty) && !lease.holds(link))
    {
        return Err(Error::Fenced);
    }
    Ok(())
}

pub(super) fn installer_pending(link: &Link) -> bool {
    link.extra.get("installerClaim").is_some_and(|claim| {
        let adopted = claim.get("adopted").and_then(Value::as_bool) == Some(true);
        let active = claim
            .get("until")
            .and_then(Value::as_u64)
            .is_some_and(|until| until > lease::wall());
        let already_member = link.setup().is_ok_and(|setup| {
            setup.role == Role::Member
                && claim.get("setup").and_then(Value::as_str) == Some(&setup.position.id)
        });
        active && !adopted && !already_member
    })
}

pub(super) fn paired_access(link: &Link, own: Option<&Identity>) -> Result<PairedAccess, Error> {
    Ok(match (link.setup().ok(), own) {
        (Some(_), Some(own)) => {
            let roster = link.member_list()?;
            let disabled = link.devices_disabled || link.disabled(&roster, &own.public);
            PairedAccess {
                key: Some(own.key),
                public: Some(own.public.clone()),
                disabled,
                permits_pairing: !disabled && link.relay.is_some(),
                aside_main: None,
                devices: Arc::new(device_access::device_roster(link, &roster, &own.public)),
                grants: if link.devices_disabled {
                    HashMap::new()
                } else {
                    link.grants(&roster, &own.public)
                },
            }
        }
        _ => PairedAccess {
            key: None,
            public: None,
            disabled: true,
            permits_pairing: false,
            aside_main: link
                .setup
                .as_ref()
                .filter(|setup| setup.aside && setup.role == Role::Member && !link.devices_disabled)
                .map(|setup| {
                    let saved = link
                        .extra
                        .get("macNames")
                        .and_then(|names| names.get(setup.position.primary.as_str()))
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty());
                    preferences::truncate(saved.unwrap_or("your main computer"), 100)
                }),
            devices: Arc::default(),
            grants: HashMap::new(),
        },
    })
}
