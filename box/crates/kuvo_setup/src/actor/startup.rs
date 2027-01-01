//! Opening the setup from what's saved, and starting its owner.
use super::*;

impl SetupRuntime {
    pub async fn prepare(
        home: &Path,
        name: String,
        mac: bool,
        relay: Option<String>,
    ) -> Result<PreparedSetup, Error> {
        Self::opening(home, name, mac, relay).prepare().await
    }

    pub fn opening(home: &Path, name: String, mac: bool, relay: Option<String>) -> Opening {
        let files = Files::new(home.to_owned());
        let kind = if mac { ComputerKind::Mac } else { ComputerKind::Machine };
        Opening { files, kind, name, relay, overlay: None }
    }

    pub fn handle(&self) -> SetupHandle {
        self.handle.clone()
    }
}

pub struct Opening {
    files: Files,
    kind: ComputerKind,
    name: String,
    relay: Option<String>,
    overlay: Option<mac_host::Overlay>,
}

impl Opening {
    /// Check the saved setup without opening an owner, repairing files or
    /// contacting another computer. A moved Mac may still need conversion.
    pub async fn check(&mut self) -> Result<(), Error> {
        validate_disk(&self.files)?;
        read_welcome(&self.files)?;
        if let Some(mut link) = self.files.link::<Link>()? {
            if self.kind == ComputerKind::Mac && link.setup.is_some() {
                let key = link.extra.get("keyNow").and_then(Value::as_str);
                self.overlay = mac_host::inspect(&self.files, &self.name, self.relay.clone(), key).await?;
                if let Some(overlay) = &self.overlay {
                    if predecessor::inspect(&link, overlay)?.is_some() {
                        return Ok(());
                    }
                    overlay.apply(&mut link);
                }
            }
            established_identity(&self.files, &link, self.kind, self.overlay.is_some())?;
        }
        Ok(())
    }

    pub async fn prepare(self) -> Result<PreparedSetup, Error> {
        let Self { files, kind, name, relay, mut overlay } = self;
        if kind == ComputerKind::Mac {
            validate_disk(&files)?;
            if overlay.is_some() {
                mac_host::migrate_saved_relay(&files)?;
            } else {
                // A new Mac may need to create its keys. Wait for admission.
                overlay = mac_host::read(&files, &name, relay.clone()).await?;
            }
        }
        let test_clock = relay
            .as_deref()
            .and_then(|value| reqwest::Url::parse(value).ok())
            .is_some_and(|url| matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")));
        if let Some(overlay) = &overlay {
            predecessor::convert(&files, overlay, test_clock).await?;
        }
        let (link, identity) = tokio::task::spawn_blocking({
            let (home, files, name) = (files.root().to_owned(), files.clone(), name.clone());
            move || {
                let (link, identity) = open(&home, &files, &name, kind, relay, overlay)?;
                // Only the resident starts here, before uploads or downloads can run.
                // A live actor reloads through open() and must never run this pass.
                if identity.is_some() {
                    recover_skill_files(&files, &link);
                }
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
        let custody = identity.as_ref().and_then(|own| {
            crate::custody::client(link.setup().ok()?.position.id.clone(), link.relay.as_deref()?, own, &kuvo_keeper::update_status::client_name(files.root()))
        });
        Ok(PreparedSetup {
            custody,
            files,
            link,
            identity,
            kind,
            name,
            lease,
            welcomed,
        })
    }
}

/// Recheck both saved lists under their writer locks. During enrollment,
/// omitted packages can still belong to the computer's previous setup.
fn recover_skill_files(files: &Files, opened: &Link) {
    use crate::marketplace_data::blobs;
    if !blobs::directory(files.root()).is_dir() { return; }
    let Ok(_link) = files.lock_link() else { return };
    let Ok(Some(saved)) = files.link::<Link>() else { return };
    let Ok(setup) = saved.setup() else { return };
    let kind = SharedKind::MarketplaceInstallations;
    if saved.shared_setup.as_ref() != Some(&setup.position.id)
        || !opened.setup().is_ok_and(|s| s.position == setup.position)
        || saved.value(kind) != opened.value(kind)
        || saved.marketplace_head() > saved.marketplace_reported()
        || installer_pending(&saved)
        || ["joinWork", "setupMerge", "releasedSetup", "localWipe", "localUnlink", "removalSource"]
            .iter().any(|key| saved.extra.contains_key(*key))
    {
        return;
    }
    let lock = files.path("box/marketplace/installations.lock");
    let Ok(_standalone) = kuvo_store::locks::OwnedLock::acquire(&lock, Duration::ZERO) else { return };
    let Ok(standalone) = files.read::<Value>("box/marketplace/standalone-v1.json") else { return };
    blobs::reclaim_unused(files.root(), saved.value(kind), standalone.as_ref());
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
        Some(self.custody.clone()?)
    }

    pub fn relay_config(&self) -> Result<Option<relay::Config>, Error> {
        self.identity
            .as_ref()
            .zip(self.link.relay.as_ref())
            .filter(|(_, url)| self.link.setup().is_ok() && crate::relay_allowed(url))
            .map(|(own, url)| relay_config(&self.link, own, url, self.kind))
            .transpose()
    }

    pub fn peer_roster(&self) -> Option<Roster> {
        peer_roster(&self.link, self.identity.as_ref())
    }

    pub fn start(self, relay: Option<relay::RelayHandle>) -> Result<SetupRuntime, Error> {
        self.spawn(relay, false)
    }

    /// The resident attaches its peer directory after opening the setup.
    /// Standalone setup tools have no directory and use legacy publications.
    pub fn start_resident(self, relay: Option<relay::RelayHandle>) -> Result<SetupRuntime, Error> {
        self.spawn(relay, true)
    }

    fn spawn(self, relay: Option<relay::RelayHandle>, directory_expected: bool) -> Result<SetupRuntime, Error> {
        let (mut actor, activity_task) = self.owner(relay)?;
        actor.directory_expected = directory_expected;
        let handle = actor.handle.clone();
        let task = tokio::spawn(actor.run());
        Ok(SetupRuntime { handle, task, activity_task })
    }

    pub(super) fn owner(self, relay: Option<relay::RelayHandle>) -> Result<(Owner, JoinHandle<()>), Error> {
        let network = relay.and_then(|relay| {
            let events = relay.subscribe()?;
            Some(SetupLink {
                sender: relay.sender.clone(),
                relay,
                events,
            })
        });
        let Self {
            custody,
            files,
            mut link,
            identity,
            kind,
            name,
            mut lease,
            welcomed,
        } = self;
        lease.relay = network.as_ref().map(|network| network.relay.clone());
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
            activity: activity.clone(),
            files: files.clone(),
            legacy: None,
            peers: None,
            heard: Default::default(),
            files_first: Default::default(),
            restarts: Default::default(),
        };
        let actor = Owner {
            custody,
            joining: Default::default(),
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
            waiting_edits: HashMap::new(),
            next_stars_offer: Instant::now(),
            forwarding: computer_requests::Forwarding::default(),
            changes: changes::Changes::default(),
            usage: analytics::Heard::default(),
            subagents_dirty,
            forwarded_handover: None,
            next: Some(Instant::now()),
            next_edits: Some(Instant::now()),
            edit_retry: Default::default(),
            next_reports: Some(Instant::now()),
            edits_told: Default::default(),
            next_digest: Instant::now(),
            directory_expected: false,
            awaiting_directory: HashMap::new(),
            member_documents: HashMap::new(),
            inventories: HashMap::new(),
            activity: activity.clone(),
            primary_report_base: None,
            primary_bot_dirty: false,
            next_unlink: Instant::now(),
            unlink_tries: 0,
            unlink_back: None,
            unlink_heard: false,
            untold: Default::default(),
            changed_alone: Default::default(),
            unlink_answers: None,
            looked_at_removals: None,
            looked_for_removal: None,
            handed_back: None,
            tips_told: HashMap::new(),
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
    let link = files.link::<Link>()?;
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
    let opened = open_locked(home, files, name, kind, relay, overlay)?;
    // Import only what the owner could open, still under the same lock.
    // This includes a previously empty home acquiring its first setup.
    kuvo_store::link::prepare(home).map_err(|source| Error::File {
        action: "prepare", path: files.path(kuvo_store::link::FILE), source,
    })?;
    Ok(opened)
}

fn open_locked(
    home: &Path,
    files: &Files,
    name: &str,
    kind: ComputerKind,
    relay: Option<String>,
    overlay: Option<mac_host::Overlay>,
) -> Result<(Link, Option<Identity>), Error> {
    validate_disk(files)?;
    let saved = files.link::<Link>()?;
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
        if let Some(identity) = &identity
            && remember_link_key(&mut link, identity, kind)
        {
            write_link(files, &link, kind)?;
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
            .is_some_and(crate::saved_over_ssh::account_held)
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
    }
    write_link(files, &link, kind)?;
    Ok((link, Some(own)))
}

pub(super) fn new_primary_bot_id() -> Result<String, Error> {
    Ok(format!("bot_primary{}", random::<10>()?.iter().map(|byte| format!("{byte:02x}")).collect::<String>()))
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
    // (Apps from before this computer had a setup came in by it.)
    let mut phones = link.extra.get("phones").cloned().unwrap_or_else(|| json!([]));
    for phone in phones.as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
        phone.insert("by".into(), json!(own.public));
    }
    let roster = json!({
        "boxes": [own.self_peer(kind, link.name.as_deref().unwrap_or_default())], "left": [], "moved": [],
        "devices": { "phones": phones, "removed": [] },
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
    }).or_else(|source| {
        // Publishing the Helper's selection can fail after the commit.
        // The saved public key already selects the new Keychain item.
        // Follow that exact replacement in memory too, under the lock.
        // The join re-seals the link before claiming the code.
        if installer::desktop::returning(&after)
            && before.extra.get("keyNow") != after.extra.get("keyNow")
            && let Ok(Some(saved)) = files.link::<Link>()
            && saved.extra.get("keyNow") == after.extra.get("keyNow")
            && saved.setup().ok().map(|s| &s.position) == after.setup().ok().map(|s| &s.position)
        {
            return Ok(saved);
        }
        Err(Error::File { action: "save", path, source })
    })?;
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
    for peer in roster.boxes.into_iter().filter(|peer| listed && !super::removal::untold::computer(link, &peer.key)) {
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
    if !crate::relay_allowed(url) { return Err(Error::SetupUnavailable); }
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
        peers: if listed { super::removal::untold::hosts(link, &roster, &identity.public) } else { Vec::new() },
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
        || setup.extra.contains_key(replication::ERASED)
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
