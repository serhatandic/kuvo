//! Capabilities exposed by this resident. The route conformance fixture checks their completeness.

// Keep routes, recovery, agent tools and both announcements on one switch.
type GroupChatFactory = for<'a> fn(
    &'a std::path::Path,
    &'a kuvo_peers::setup_lists::ResidentPeers,
    &'a kuvo_work::work::Work,
    &'a kuvo_work::queue::Runtime,
    kuvo_engine::Engine,
) -> kuvo_work::group_chats::Pending<'a, std::sync::Arc<dyn kuvo_work::group_chats::GroupChatService>>;
pub(super) const GROUP_CHATS: Option<GroupChatFactory> = Some(kuvo_work::group_chats::resident::open);

pub(super) fn advertised(
    enrollment: impl IntoIterator<Item = &'static str>,
    is_mac: bool,
    permits_pairing: bool,
    agent_accounts: bool,
    rental: bool,
    group_chats: Option<GroupChatFactory>,
) -> Vec<&'static str> {
    // Advertise only the capabilities actually implemented.
    let mut features = vec![
        "info",
        "line",
        "engine.restart",
        "box.atWork",
        "box.tray",
        "box.permissions",
        "box.permissions.list",
        "sessions.mentions",
        "names.titles",
        "help",
        "help.feedback",
        kuvo_setup::ANALYTICS_FEATURE,
        kuvo_setup::INSTRUCTIONS_FEATURE,
        super::found::FEATURE,
    ];
    // A rented guest may use account routes on another computer, but must not
    // advertise itself as a candidate to hold the account bearer.
    if !rental {
        features.push(super::account_plans::FEATURE);
        features.push("rental.export");
        features.push("rental.export.file");
        features.push(super::account_plans::export_peer::FEATURE);
    } else {
        features.push("rental.guest");
    }
    features.push("browser");
    features.push("browser.view");
    features.push("browser.panel-tabs");
    features.push("browser.preview-tabs");
    features.push("browser.tab-overview");
    features.push("browser.zoom");
    if !is_mac {
        features.push("engine.start");
    }
    features.extend_from_slice(kuvo_peers::routes::FEATURES);
    features.extend_from_slice(kuvo_engine::FEATURES);
    features.push(kuvo_peers::memory_read::FEATURE);
    features.push(kuvo_peers::owner_read::FEATURE);
    features.push(kuvo_peers::at_computer::FEATURE);
    features.push(kuvo_peers::project_link::FEATURE);
    features.push(kuvo_work::work::placements::TRIP_COMMITS);
    features.push(kuvo_work::work::placements::STARTABLE);
    features.extend_from_slice(&["browser.data", "browser.data.never"]);
    features.extend_from_slice(kuvo_services::files::FEATURES);
    features.extend_from_slice(kuvo_services::git::FEATURES);
    features.extend_from_slice(kuvo_services::artifacts::FEATURES);
    features.extend_from_slice(kuvo_services::library::FEATURES);
    features.extend_from_slice(kuvo_services::programs::FEATURES);
    features.extend_from_slice(kuvo_services::integrations::FEATURES);
    features.extend_from_slice(kuvo_services::skills::FEATURES);
    features.extend_from_slice(kuvo_services::settings::FEATURES);
    features.extend_from_slice(kuvo_services::marketplace::FEATURES);
    features.extend_from_slice(kuvo_work::wakes::FEATURES);
    if group_chats.is_some() {
        features.push(kuvo_protocol::group_chats::FEATURE);
        features.push(kuvo_protocol::group_chats::CALL_OFF_FEATURE);
        features.push(kuvo_protocol::group_chats::CREATED_FEATURE);
        features.push(kuvo_protocol::group_chats::FILES_FEATURE);
        features.push(kuvo_protocol::group_chats::NEWEST_FEATURE);
        features.push(kuvo_protocol::group_chats::FROM_FEATURE);
        features.push(kuvo_protocol::group_chats::MANAGE_FEATURE);
        features.push(kuvo_protocol::group_chats::WISHES_FEATURE);
    }
    features.extend_from_slice(kuvo_work::asks::FEATURES);
    features.extend_from_slice(kuvo_work::accounts::FEATURES);
    // Exercise the two independent move capabilities with a real receiving resident.
    if cfg!(debug_assertions)
        && std::env::var_os("KUVO_TEST_NO_SIGN_IN_WAITS").is_some()
    {
        features.retain(|feature| *feature != "sign-in.waits");
    }
    features.push("shell.stop");
    features.push("usage.settings");
    if permits_pairing {
        features.push("devices.pair");
    }
    if agent_accounts {
        features.extend([
            "agents.accounts",
            "moves.agents",
            // A conversation's side chats move with it (kuvo_peers/moves).
            "moves.side-chats",
        ]);
    }
    // Capabilities are advertised when their resident routes/fields are implemented, not by
    // copying the TypeScript list. The conformance exception map records missing contracts.
    // account state and sign-in (accounts/account_facts.rs, sign_in.rs).
    features.extend([
        "account-action-sheet-title",
        "sign-in.accounts.kinds",
        "sign-in.accounts.plan",
        "sign-in.accounts.state",
        "sign-in.action",
        "sign-in.browser-return",
        "sign-in.codes",
        "sign-in.methods",
    ]);
    // engine model catalog (kuvo_engine/models.rs and model_refresh.rs).
    features.extend([
        "accounts.ended",
        "accounts.refresh",
        "models.offered",
        "models.offered.accounts",
        "models.offered.choice",
        "models.offered.defaults",
        "models.offered.folder",
        "models.offered.free",
        "models.offered.providers",
        "models.offered.sides",
        "models.readiness",
    ]);
    // native coding agents (serve/agents/sessions.rs, turns.rs, asks.rs, rows.rs).
    if agent_accounts {
        features.extend([
            "agents",
            "agents.installs",
            "agents.updates",
            "agents.updates.check",
            "agents.updates.early",
            "agents.updates.notices",
            "models.look",
            "agents.undo.status",
            "agents.edit-resend",
            "sessions.summary-limits",
            kuvo_agents::suggestions::FEATURE,
            "branch",
        ]);
    }
    // approval state and effective rules (kuvo_work/approval/service.rs).
    features.extend([
        "approval",
        "approval.default",
        "approval.fullAccess",
        "approval.otherComputers",
    ]);
    // Bots list and mutations (kuvo_work/bots; wakes/routes.rs).
    features.extend_from_slice(kuvo_work::bots::FEATURES);
    features.extend([
        "bots",
        "bots.deletes",
        "bots.edit",
        "bots.effort",
        "bots.events",
        "bots.job",
        "bots.job-fields",
        "bots.material",
        "bots.now",
        "bots.paint",
        "bots.peer-activity",
        "bots.wake-ups",
    ]);
    // keeper, helper and fleet update (kuvo_keeper; kuvo-box/updates.rs and box_app.rs).
    features.extend([
        "box.app",
        "box.app.host",
        "box.helper",
        "box.ownHome",
        "box.update",
        "box.update.no-cut",
        "update.fleet",
    ]);
    // setup, pairing and roster (kuvo_setup/routes.rs and actor/view.rs; kuvo_peers).
    features.extend(enrollment);
    features.extend([
        "clients.kind",
        "computers.add",
        "computers.facts",
        "computers.reach",
        "computers.reach-words",
        "computers.removal",
        "computers.removal-operations",
        "computers.words",
        "data.mutation-identity",
        "devices.remove.forward",
        "line.kept-conversation",
        "personalities",
        "personalities.events",
        "setup",
        "setup.checkpoints",
        "setup.handover",
        "setup.mainOnly",
        "setup.shared-saves",
        "setup.welcomed",
    ]);
    // files and configuration (kuvo_services/files/mod.rs, config.rs, settings/mod.rs).
    features.extend([
        "config",
        "file.text.path",
        "folders.files",
        "folders.new",
        "folders.paths",
        "folders.suggested",
        "settings.flows",
    ]);
    // engine/session routes and conversation projections (kuvo_engine session_list, start_session, send, queue, asks, waiting, conversation; agents native turns).
    features.extend([
        "messages.compaction-words",
        "messages.send",
        "messages.tool-failures",
        "messages.tool-titles",
        "queue",
        "queue.edit",
        "queue.items",
        "queue.once",
        "queue.steer",
        "queue.stop.arriving",
        "queue.stop.turn",
        "queue.waits",
        "sessions.actions",
        "sessions.archived-groups",
        "sessions.asks",
        "sessions.asks.box",
        "sessions.asks.proposals",
        "sessions.chat",
        "sessions.list",
        "sessions.list.pages",
        "sessions.list.start",
        "sessions.needsYou",
        "sessions.read",
        "sessions.read.project",
        kuvo_protocol::session_unread::FEATURE,
        "sessions.start",
        "sessions.start.empty",
        "waiting",
        "waiting.cards",
    ]);
    // usage and limits (kuvo_services/usage limits_routes, limits_view, resets_routes, insight_routes).
    features.extend([
        "limits",
        "limits.bar",
        "limits.card",
        "limits.resets",
        "limits.rings",
        "limits.titles",
        "usage.history",
        "usage.insights",
        "usage.insights.summary",
        "usage.notices",
        "usage.pause-caps",
    ]);
    // native tools, work and messages (kuvo_work/work, serve/agents/background.rs).
    features.extend([
        "agent-tools",
        "agent-tools.own",
        kuvo_peers::calls::BOTS_FEATURE,
        kuvo_peers::calls::AGENT_LOOK,
        kuvo_peers::calls::DELETE_NAMED,
        kuvo_peers::calls::JOB_ASKS,
        kuvo_peers::calls::REQUESTED_BOTS,
        kuvo_peers::calls::COMPUTERS_FEATURE,
        kuvo_peers::calls::SETTINGS_FEATURE,
        "letters-read",
        kuvo_peers::calls::HOW_IT_ENDED,
        "messages.session-news",
        "messages.wake-cards",
        "work",
        "work.background.items",
        "work.background.output",
        "work.subagents",
        "work.elsewhere",
        kuvo_peers::calls::ASK_TURN,
        "work.elsewhere.start",
        "work.elsewhere.switch",
        "work.finished.pages",
        "work.projects",
        "work.start.skills",
        "work.unanswering",
    ]);
    // work queue views and mutations (kuvo_work/queue/routes.rs, view.rs, items).
    features.extend([
        "work-queue",
        "work-queue.anywhere",
        "work-queue.counts",
        "work-queue.edit",
        "work-queue.items",
        "work-queue.preferences",
        "work-queue.notes.edit",
        "work-queue.badge",
        "work-queue.start-empty",
    ]);
    // move protocol (kuvo_peers/moves/listing.rs and transfer).
    features.extend(["moves", "moves.check", "moves.two-computers", kuvo_peers::moves::PROJECTS]);
    if !cfg!(debug_assertions) || std::env::var_os("KUVO_TEST_NO_TOOL_MOVES").is_none() {
        features.push(kuvo_peers::moves::TOOL_MOVES);
    }
    // vault routes and service (kuvo_services/vault).
    features.extend(["vault", "vault.same", "vault.system-key", "vault.copies", kuvo_setup::VAULT_LIST_FEATURE, "vault.browser-fill", "vault.browser-asks", "vault.browser-password-prompts", "vault.ssh-keys"]);
    features.extend(["vault.activity-merged", "vault.pause-setup", "vault.grants-default", "vault.holder-changes", "vault.holder-conditional"]);
    features.push("vault.rebuild");
    features.push("vault.export");
    features.push("vault.import");
    features.push("vault.ssh-key-check");
    // Agents use API keys, files and notes in commands (vault_run); Add takes `who` (#5655).
    features.push("vault.run");
    features.push("vault.request-key");
    features.push("vault.request-save");
    features.push("vault.ssh-agent");
    // live terminal sockets (kuvo_services/terminals.rs).
    features.extend(["pty.socket"]);
    // known machine info and update (serve/engine_info and updates.rs).
    if !is_mac {
        features.extend(["pieces", "update"]);
    }
    // Mac sign-in transfer (sign_ins.rs).
    if is_mac {
        features.extend(["box.rehome", "box.rehome.signIns"]);
    }
    features.sort_unstable();
    features.dedup();
    features
}

#[cfg(test)]
mod tests {
    async fn served(mac: bool) -> Vec<&'static str> {
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Studio".into(), mac, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let mut routes = kuvo_server::Registry::new();
        setup.handle().register_enrollment(&mut routes);
        super::advertised(routes.route_features(), mac, true, true, false, super::GROUP_CHATS)
    }

    #[tokio::test]
    async fn the_release_menu_accepts_the_features_served_on_both_kinds_of_computer() {
        use kuvo_protocol::update_menu::{Mark, Read, Receipt};
        for mac in [false,true] {
            let features = served(mac).await;
            let proof:Receipt=serde_json::from_value(serde_json::json!({
                "features": features,
                "runningRelease": "0.8.0-beta.65",
                "serverGeneration": "new-start"
            })).unwrap();
            let row=Read::Answer(proof).status("Studio","0.8.0-beta.65","0.8.0-beta.65",0.);
            assert_eq!(row.mark, Mark::Current, "{:?}",kuvo_protocol::gate::compatibility(&features));
        }
    }

    /// What a computer announces to the others is this list and a few dozen peer-only names
    /// (`kuvo_peers`' view): a peer given more than it reads marks the list cut and shows none of
    /// it (#5590). Half the limit leaves room for those and for growth.
    #[tokio::test]
    async fn what_a_computer_announces_fits_what_its_peers_read() {
        for is_mac in [true, false] {
            let served = served(is_mac).await;
            assert!(
                served.len() * 2 <= kuvo_peers::directory::ANNOUNCED_FEATURES,
                "{} features served; peers read {}",
                served.len(),
                kuvo_peers::directory::ANNOUNCED_FEATURES
            );
        }
    }
    // A box doesn't start with one that its own answer of what it can do doesn't know.
    #[tokio::test]
    async fn everything_a_box_says_it_can_is_a_known_feature() {
        let known: std::collections::HashSet<_> = include_str!("../../../kuvo_protocol/FEATURES").lines().collect();
        for is_mac in [true, false] {
            let unknown: Vec<_> = served(is_mac).await.into_iter().filter(|name| !known.contains(name)).collect();
            assert!(unknown.is_empty(), "{unknown:?}");
        }
    }
}
