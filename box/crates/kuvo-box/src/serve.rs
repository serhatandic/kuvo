pub(crate) mod agents;
mod analytics;
mod account_plans;
pub(crate) mod rental;
mod rental_export;
mod rental_places;
mod rental_shown;
mod found;
mod features;
mod session_prs;
mod sign_ins;
mod this_computer;
mod feedback;
mod help;
mod leftovers;
mod library_artifacts;
mod marketplace;
mod models_told;
mod news;
mod usage;
mod usage_history_peers;
mod usage_peers;

use kuvo_os::timer_fires::{self, Timer};
use std::{fs, path::Path, sync::Arc, time::UNIX_EPOCH};

use kuvo_engine::{Engine, Revision, State};
use kuvo_peers::{
    devices::Devices,
    lists::{Local, LocalList},
    relay::Relay,
    session::ComputerKind,
    setup_lists::{ResidentPeers, system_clock},
};
use kuvo_protocol::{
    gate::compatibility,
    json::{Null, Nullable},
    routes::{get_kuvo_info as info, types::GetKuvoInfoStatus200MacEngineState as EngineState},
};
use kuvo_server::{
    Access, LineTiming, LocalOrigin, Registry, Resident, RouteReply, Transport,
};
use serde_json::json;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Outlives the runtime. The watcher's own file thread must also be done
/// before releasing the resident lock, including on a failed startup.
#[derive(Default)]
pub struct ResidentHome(Option<kuvo_store::locks::OwnedLock>);

impl Drop for ResidentHome {
    fn drop(&mut self) {
        kuvo_work::work::watch::told::shutdown();
    }
}

pub async fn run(
    home: &Path,
    owner: &mut ResidentHome,
    admission: Option<kuvo_keeper::Admission>,
    mut vault_launch: kuvo_services::vault::Launch,
    helper_ended: Option<tokio::sync::oneshot::Receiver<bool>>,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    let has_helper = helper_ended.is_some();
    #[cfg(target_os = "macos")]
    let renewal = helper_ended
        .is_some()
        .then(|| kuvo_keeper::mac_helper::Renewal::observe(home))
        .flatten();
    let began = std::time::Instant::now();
    let stamp = |name: &str| {
        if cfg!(debug_assertions) && std::env::var_os("KUVO_TEST_STARTUP_TIMINGS").is_some() {
            eprintln!("START {:>6.0} ms {name}", began.elapsed().as_secs_f64() * 1000.0);
        }
    };
    // (An installer is starting this computer fresh: what's still here of the Kuvo before doesn't run again.)
    #[cfg(target_os = "macos")]
    if kuvo_move::mac::fresh::starting_fresh(&kuvo_store::home::Home::new(home.to_owned())?) {
        return Err(kuvo_move::mac::fresh::GOING_ON.into());
    }
    let Some(mut resident) =
        Resident::bind_with_password(home, vault_launch.take_password()).await?
    else {
        return Ok(());
    };
    owner.0 = resident.keep_lock();
    let generation = resident.record().generation;
    let reserved_tools = if admission.is_some() {
        kuvo_agents::tool_relay::ToolRelay::reserve(&home.join("run/agents/relay.json")).await?
    } else {
        None
    };
    kuvo_keeper::note_startup(home, generation, "Settling what an earlier box left");
    // The resident it replaced may have been killed mid-stop: what that one left is settled now,
    // before anything here reads it.
    let home_for_recovery = home.to_owned();
    if let Err(error) =
        tokio::task::spawn_blocking(move || kuvo_keeper::recover_abandoned(&home_for_recovery))
            .await?
    {
        eprintln!("Settling what an earlier box left: {error}");
    }
    // Held for as long as this runs, so its settings are opened once.
    let settings = kuvo_store::settings_store::Settings::of(home);
    // The registry holds only weak references. Keep one owner from the first
    // migration read until the scheduler takes it, including during a trial.
    let wake_places = kuvo_work::wakes::Places::of(home);
    // A missing marker can mean rollback. Keep imports reversible for
    // the whole start, including a copy that outlasts the keeper's decision.
    let trying = admission.is_some();
    let wakes_taken = if trying {
        let settings = settings.clone();
        tokio::task::spawn_blocking(move || settings.stage()).await??;
        kuvo_work::wakes::Taken::stage(home).await?
    } else {
        let settings = settings.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || settings.start()).await? {
            eprintln!("Kuvo could not open the computer's settings: {error}");
        }
        kuvo_work::wakes::Taken::at_start(home).await?
    };
    let kind = if kuvo_os::mac_box::mac_home_checked(home)? {
        ComputerKind::Mac
    } else {
        ComputerKind::Machine
    };
    let name = hostname::get()?.to_string_lossy().into_owned();
    let relay = std::env::var("KUVO_TEST_RELAY").ok().or_else(|| {
        let account = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
        (home == Path::new(&account).join(".kuvo-code"))
            .then(|| kuvo_setup::DEFAULT_RELAY.into())
    });
    let mut opening = kuvo_setup::SetupRuntime::opening(home, name.clone(), kind == ComputerKind::Mac, relay);
    let helper = kuvo_keeper::wait_for_helper(home, helper_ended, || {
        #[cfg(target_os = "macos")]
        {
            renewal.as_ref().is_some_and(|renewal| renewal.replacing())
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    });
    tokio::pin!(shutdown, helper);
    // The only handoff from preparing local data to running Kuvo. Nothing
    // below, including holder adoption and tools, starts before confirmation.
    // Remember the trial for the legacy inbox import. A beta could have
    // changed a waiting message since an earlier attempt. Messages::of only
    // captures the stamp and starts its idle thread. Its first job opens the
    // database and retires files, so that job must wait for admission too.
    let messages = kuvo_store::messages::Messages::of(home);
    if let Some(admission) = admission {
        opening.check().await?;
        kuvo_store::messages::read_in(home, |_| Ok(()))?;
        kuvo_keeper::note_startup(home, generation, "Waiting for the keeper");
        tokio::select! {
            biased;
            () = &mut shutdown => return Ok(()),
            () = &mut helper => return Ok(()),
            result = admission.wait(&mut resident, VERSION) => result?,
        }
    }
    let root = home.to_owned();
    std::thread::Builder::new().name("earlier-removal".into()).spawn(move || {
        crate::finish_earlier_removal(kuvo_setup::leaving::finish_left(&root))
    })?;
    tokio::spawn(kuvo_store::settings_store::follow_others(home.to_owned()));
    tokio::spawn(kuvo_store::kuvo_updates::follow(home.to_owned()));
    let analytics = analytics::start(home);
    stop_when_replaced();
    let mut steps = vec![("home", std::time::Instant::now())];
    stamp("Tidying saved projects");
    kuvo_keeper::note_startup(home, generation, "Tidying saved projects");
    tidy_projects(home).await;
    give_projects_ids(home).await;
    // What Claude Code saved for each bot on its own, brought into the bot's memory once: before
    // any bot runs here (nothing else writes its memory meanwhile), and before any moves (one
    // moving right after an update takes it along).
    {
        let home = home.to_owned();
        if let Err(error) =
            tokio::task::spawn_blocking(move || kuvo_agents::bot_memory::bring_over_all(&home)).await
        {
            eprintln!("Kuvo could not bring the bots' earlier memories over: {error}");
        }
    }
    tokio::spawn(kuvo_store::replaced::follow(home.to_owned()));
    tokio::spawn({
        let home = home.to_owned();
        async move { kuvo_store::messages::done::keep_ending(&home).await }
    });
    let port = resident.record().port;
    let engine = Engine::new(home.to_owned(), std::env::vars_os().collect())?
    .with_worktree_git(Arc::new(kuvo_services::git::WorktreeGit));
    steps.push(("engine", std::time::Instant::now()));
    // Migrate computer settings independently of whether OpenCode ever starts.
    if let Err(error) = kuvo_store::settings::initialize(home, kind == ComputerKind::Mac) {
        eprintln!("Kuvo could not read the computer's settings: {error}");
    }
    #[cfg(target_os = "macos")]
    let helper_watch =
        if kind == ComputerKind::Mac && has_helper && !vault_launch.helper_renews() {
            kuvo_keeper::mac_helper::watch_handover(kuvo_store::home::Home::new(home.to_owned())?)
        } else {
            None
        };
    stamp("Opening the setup and link");
    kuvo_keeper::note_startup(home, generation, "Opening the setup and link");
    let prepared = opening.prepare().await?;
    #[cfg(target_os = "macos")]
    let authenticated_helper = prepared.has_mac_identity();
    let bootstrap = Devices::load(home, name, kind).await?;
    let accepted_roster = prepared.peer_roster();
    let managed = accepted_roster.is_some() || prepared.is_set_aside();
    let roster = accepted_roster.unwrap_or(bootstrap.roster);
    let custody = prepared.custody();
    let relay_config = prepared.relay_config()?;
    // An unjoined standalone identity must not consume the rental's one-time claim.
    // A previously registered guest may later become main without changing identity.
    let rental_identity = relay_config.as_ref().filter(|_| {
        (roster.main.is_some() && roster.main != roster.here) || home.join("run/rental-broker.json").is_file()
    }).map(|config| config.key);
    let relay = match relay_config {
        Some(config) => Some(Relay::start_resident(config, Some(messages.clone()))),
        None => bootstrap.relay
            .filter(|config| kuvo_setup::relay_allowed(&config.url))
            .map(|config| Relay::start_unmanaged(config, messages.clone())),
    };
    let relay_numbers = relay.as_ref().map(Relay::handle);
    if !trying {
        prepared.record_build(VERSION)?;
    }
    kuvo_setup::set_up_on::note(home);
    let (tools, browser_tools, tool_engine) =
        agents::tools::relay(home, engine.clone(), kind == ComputerKind::Mac, reserved_tools).await?;
    kuvo_agents::login_path::refresh(home).await;
    let feed = kuvo_agents::feed::Feed::default();
    // (What waited for a project put here keeps waiting until the placements run.)
    engine.hold_until_placed(kuvo_work::work::placements::held_sessions(home));
    for session in kuvo_work::bots::without_model(home) {
        engine.restore_model_wait(&session).await?;
    }
    let opencode = agents::opencode_server(home, std::env::vars_os().collect(), Some(&tools));
    if let Some(server) = &opencode { tool_engine.attach(server); }
    // Read the existing OpenCode server only if there is one; otherwise import the file.
    if !home.join(kuvo_store::subagents::FILE).is_file() {
        let listed = match &opencode {
            Some(server) => match server.use_running().await {
                Some(used) => used.call(http::Method::GET, "api/agent", None, None).await.ok(),
                None => None,
            },
            None => None,
        };
        if let Err(error) = kuvo_store::subagents::initialize(home, kind == ComputerKind::Mac, listed) {
            eprintln!("Kuvo could not import subagents: {error}");
        }
    }
    let setup = prepared.start_resident(relay.as_ref().map(Relay::handle))?;
    let rental_runtime = if account_plans::is_rental(home) {
        let key = rental_identity.ok_or_else(|| std::io::Error::other("Rental setup identity is not available"))?;
        Some(rental::authorize(home, key, &setup.handle()).await.ok_or_else(|| std::io::Error::other("Rental entitlement could not be verified"))?)
    } else { None };
    steps.push(("link", std::time::Instant::now()));
    let devices = if managed {
        bootstrap.devices.with_managed(Arc::new(setup.handle()))
    } else {
        bootstrap.devices
    };
    stamp("Taking up coding agents and their held turns");
    kuvo_keeper::note_startup(home, generation, "Taking up coding agents and their held turns");
    let factories = agents::factories(home, &tools, &feed, opencode.clone()).await;
    let resident_agents = if factories.is_empty() {
        None
    } else {
        let agent_home = kuvo_store::home::Home::new(home.to_owned())?;
        let runtime = kuvo_agents::runtime::Runtime::for_home(&agent_home);
        match kuvo_agents::resident::ResidentAgents::start(runtime.clone(), factories).await {
            Ok((agents, failures)) => {
                let agents = agents.with_feed(feed.clone()).with_subagents(
                    kuvo_agents::custom_subagents::Source::new(
                        home.to_owned(),
                        if kind == ComputerKind::Mac {
                            kuvo_agents::permissions::ConfigLocation::Desktop
                        } else {
                            kuvo_agents::permissions::ConfigLocation::Machine
                        },
                    ),
                );
                agents.follow_sign_ins();
                for failure in failures {
                    eprintln!(
                        "Kuvo could not take up agent holder {}: {}",
                        failure.holder, failure.error
                    );
                }
                Some((runtime, agents))
            }
            Err(error) => {
                eprintln!("Kuvo could not start its coding agents: {error}");
                kuvo_telemetry::record(kuvo_telemetry::catalog::SystemOperationFailed {
                    operation: Some(kuvo_telemetry::catalog::Operation::AgentStart),
                    code: Some(kuvo_telemetry::classify::code(&error)),
                });
                None
            }
        }
    };
    if let Some((runtime, _)) = &resident_agents {
        agents::tools::take_up(&tools, runtime).await;
    }
    steps.push(("agents", std::time::Instant::now()));
    // Enrollment is available on every computer. Use its registered routes for
    // both kuvo/info and the feature list peers need when they start.
    let mut routes = Registry::new();
    let at_computer = kuvo_peers::at_computer::AtComputer::open(home.join("run"), std::sync::Arc::new(kuvo_peers::setup_lists::system_clock));
    at_computer.register(&mut routes);
    let app_settings = kuvo_services::settings::AppSettings::new(at_computer.places());
    app_settings.register(&mut routes);
    let app_lines = routes.app_lines();
    setup.handle().register_enrollment(&mut routes);
    let group_chats = features::GROUP_CHATS;
    // Exercise the real Group chats service in the disposable inventory fixture
    // while it is still hidden in ordinary builds.
    #[cfg(debug_assertions)]
    let route_inventory = std::env::var("KUVO_TEST_ROUTE_INVENTORY").as_deref() == Ok("1")
        && kuvo_keeper::prepare_command::is_scratch(&kuvo_store::home::Home::new(home.to_owned())?)?;
    #[cfg(debug_assertions)]
    let group_chats = group_chats.or(route_inventory.then_some(kuvo_work::group_chats::resident::open));
    let served = features::advertised(
        routes.route_features(),
        kind == ComputerKind::Mac,
        devices.permits_local_pairing(),
        resident_agents.is_some(),
        account_plans::is_rental(home),
        group_chats,
    );
    let info = info(home, &roster.name, kind, &served, generation.to_string())?;
    let vault_machine = (kind != ComputerKind::Mac).then(|| roster.name.clone());
    let bot_name = roster.name.clone();
    let identity = kuvo_os::platform::Account::current()?;
    let account = identity.home_folder(
        kuvo_os::platform::Platform::current(),
        &std::env::vars_os().collect(),
    )?;
    let update_home = kuvo_store::home::Home::new(home.to_owned())?;
    let resident_pack = crate::updates::resident_pack(&update_home, &account);
    let bridge = crate::updates::installed_bridge(&update_home, &account);
    stamp("Opening the peer connection");
    kuvo_keeper::note_startup(home, generation, "Opening the peer connection");
    let mut peers = ResidentPeers::start_with_bridge(
        home,
        roster,
        relay,
        Some(devices.clone()),
        Arc::new(system_clock),
        bridge,
        &served,
        resident_agents.is_some(),
        true,
    )
    .await?;
    stamp("peers started");
    let authority = setup.handle();
    let ownership_events = authority.clone();
    let owners = kuvo_peers::ownership::Handle::new(
        peers.reader(),
        peers.relay_handle(),
        devices.clone(),
        move || authority.ownership_state(),
    )
    .with_custody(custody, account_plans::is_rental(home), {
        let home = home.to_owned();
        move |scope, peer| account_plans::known_rental(&home, scope, peer)
    })
    .with_ended_rentals({
        let home = home.to_owned();
        move |scope, peer| account_plans::ended_rental(&home, scope, peer)
    })
    .with_setup_changes(move || {
        let mut setup = ownership_events.clone();
        Box::pin(async_stream::stream! {
            while setup.changed().await { yield (); }
        })
    });
    // (A conversation that moves leaves its Work Queue items where they are: on the main, #5340.)
    peers.attach_moves(engine.clone(), owners.clone()).await?;
    // Work for leads on your other computers: taken once this box's work is there (below).
    let elsewhere = kuvo_work::work::elsewhere::Elsewhere::new();
    let work_calls = match peers.attach_work_later(Arc::new(elsewhere.clone())) {
        Ok((calls, ready)) => Some((calls.with_rentals(owners.clone()), ready)),
        Err(error) if error.kind() == std::io::ErrorKind::NotConnected => None,
        Err(error) => return Err(error.into()),
    };
    let peers = Arc::new(peers);
    peers.follow_setup_roster(setup.handle().rosters()).await;
    let vault = kuvo_services::vault::Resident::new(
        home,
        kind == ComputerKind::Mac,
        vault_launch,
        account.clone(),
        &identity.home,
        vault_machine,
    );
    vault.attach_computers(peers.reader());
    if let Some(relay) = peers.relay_handle() {
        vault.start_fleet(setup.handle(), peers.reader(), relay, owners.clone());
    }
    let (peer_waiting, waiting_source) = tokio::sync::watch::channel(Arc::new(
        peers.reader().view().peer_waiting(peers.reader().now()),
    ));
    let peer_waiting_source = tokio::spawn(publish_peer_waiting(peers.reader(), peer_waiting));
    let browser_asks = kuvo_services::browser::manager::BrowserAsks::for_home(home);
    let work_settings =
        kuvo_work::work::WorkSettings::new(home, &account, kind == ComputerKind::Mac);
    let work_asks = kuvo_work::work::session_asks::WorkAsks::new(home, work_settings.clone());
    let group_chat_asks = kuvo_work::group_chats::OpenAsks::default();
    let engine = engine
        .with_session_ownership(Arc::new(super::session_ownership::OwnerPort(
            owners.clone(),
        )))
        .with_read_marks({
            let marks = peers.read_marks();
            move |computer, session, project| {
                let marks = marks.clone();
                async move { marks.mark(computer, session, project).await }
            }
        })
        .with_standby_menu({
            let directory = peers.reader();
            move |from, id| directory.view().standby_menu(from, id, directory.now())
        })
        .with_other_models({
            let directory = peers.reader();
            move || directory.view().other_models()
        })
        .with_model_stars(Arc::new(super::model_stars::SetupStars(setup.handle())))
        .with_mention_names({
            let home = home.to_owned();
            let directory = peers.reader();
            move || kuvo_work::session_mentions::names(&home, &directory)
        })
        .with_bot_starter({
            let directory = peers.reader();
            move |starter| directory.view().bot_starter(starter)
        })
        .with_peer_waiting(waiting_source);
    // The answer's wake-up must use the ownership fence as other box messages do.
    // Attach before the external ask holder to avoid a resident/engine cycle.
    vault.attach_engine(engine.clone());
    let mac_asks = kuvo_services::mac_permissions::register(&mut routes, home, kind == ComputerKind::Mac, {
        let directory = peers.reader();
        move || directory.view().roster.local().name
    });
    let proposals = kuvo_services::proposals::Proposals::new(home);
    let sessions = resident_agents.as_ref().map_or_else(
        || kuvo_agents::session_store::SessionStore::new(home.join("agents/sessions")),
        |(runtime, _)| runtime.sessions().clone(),
    );
    let engine = engine.with_external_asks(super::vault_asks::VaultAsks::new(
        sessions.ask_book(), vault.clone(), work_asks.clone(), browser_asks.clone(), proposals.clone(), mac_asks.clone(),
    ));
    // (OpenCode's models and sign-ins read on its one server, the agent's.)
    let engine = match opencode.clone() {
        Some(server) => engine.with_opencode_server(Arc::new(agents::OpenCodePort(server))),
        None => engine,
    };
    let agent_shutdown = resident_agents.as_ref().map(|(_, agents)| agents.clone());
    let menu_limits = kuvo_services::limits_menu::MenuLimits::default();
    let usage_settings =
        kuvo_services::usage::settings::Service::new(home.to_owned(), setup.handle());
    let limits = kuvo_services::usage::limits::Service::new(
        home.to_owned(),
        usage_settings.clone(),
        menu_limits.clone(),
        peers.reader().view().roster.local().name,
        peers
            .reader()
            .view()
            .roster
            .here
            .as_ref()
            .map(|key| kuvo_wire::keys::encode(key))
            .unwrap_or_default(),
    );
    let engine_turns = opencode.iter().flat_map(|server| [Some(server), server.held()]).flatten()
        .map(|server| usage::follow_engine_turns(limits.clone(), home.to_owned(), server)).collect::<Vec<_>>();
    stamp("Checking coding-agent accounts");
    kuvo_keeper::note_startup(home, generation, "Checking coding-agent accounts");
    let standalone_plans = kuvo_services::usage::standalone::Readers::for_home(home, &account);
    if let Some(readers) = &standalone_plans {
        readers.confirm(&limits).await;
    }
    let agent_settings_feed = resident_agents
        .as_ref()
        .map(|(_, accounts)| accounts.feed().clone());
    let mut agent_handover = None;
    let mut agent_turns = None;
    let mut agent_reads = None;
    let mut carrying = None;
    let plan_book = agents::suggestions::PlanBook::new(limits.clone(), home.join("bots"));
    let mut suggestions = None;
    crate::box_app::register(
        &mut routes,
        update_home.clone(),
        kind == ComputerKind::Mac,
        peers.clone(),
    )
    .await?;
    #[cfg(target_os = "macos")]
    if let Some(app) = kuvo_keeper::app::app_of(&update_home)? {
        let home = home.to_owned();
        tokio::spawn(crate::app_deleted::follow(app, move || kuvo_setup::leaving::stop_without_app(&home)));
    }
    vault.attach_person_waits(sessions.person_waits().clone());
    browser_asks.attach_person_waits(sessions.person_waits().clone());
    if let Some(tools) = &browser_tools {
        tools.attach_person_waits(sessions.person_waits().clone());
    }
    let saved_sessions = sessions.clone();
    let unsettled = kuvo_work::work::unsettled(home);
    sessions.expect_settled(unsettled.clone());
    // (Before one is made here: what's from before is told by it.)
    if let Err(error) = kuvo_work::approval::Approvals::new(home, kind == ComputerKind::Mac).since() {
        eprintln!("Kuvo could not keep the approvals start time: {error}");
    }
    tokio::spawn({
        let sessions = sessions.clone();
        async move {
            sessions.clone().settle_arrays().await;
            sessions.take_in_undo_notes().await;
        }
    });
    // OpenCode's conversations from before it was a coding agent here, read from its database.
    let opencode_history = kuvo_agents::acp::opencode_history::OpenCodeHistory::new(
        home,
        kuvo_agents::opencode::agent_program(home, std::env::vars_os().collect())
            .ok()
            .map(|(executable, env)| kuvo_agents::acp::OpenCodeProgram { executable, env }),
        sessions.clone(),
    ).with_server(opencode.clone());
    let engine = engine.with_attachment_source(
        Arc::new(agents::sessions::AttachmentInventory {
            store: sessions.clone(),
            opencode: opencode_history.clone(),
            home: home.to_owned(),
        }),
        std::env::var_os("KUVO_MAC_ATTACHMENTS")
            .filter(|root| !root.is_empty())
            .map(std::path::PathBuf::from),
    );
    // (Swept once the box answers: it reads every conversation, seconds with thousands of them.)
    let attachments_engine = engine.clone();
    let files_engine = engine.clone();
    let search_words_engine = engine.clone();
    let messages_waiting: kuvo_peers::routes::WaitingRead = {
        let engine = engine.clone();
        std::sync::Arc::new(move || {
            let engine = engine.clone();
            Box::pin(async move { engine.waiting_messages().await })
        })
    };
    let agent_background = sessions.background().clone();
    let shell_commands = agent_background.clone();
    let engine = if let Some((runtime, accounts)) = resident_agents {
        // What its coding agents keep going, for the work routes and those that read it.
        let _published = sessions
            .background()
            .publish(home.join("run").join(kuvo_store::background::FOLDER));
        let _snapshots_kept_small = sessions.keep_snapshots_small();
        let _lines_out_of_files = sessions.take_lines_out_of_files();
        agents::register(accounts.clone(), &mut routes);
        let location = if kind == ComputerKind::Mac {
            kuvo_agents::permissions::ConfigLocation::Desktop
        } else {
            kuvo_agents::permissions::ConfigLocation::Machine
        };
        let handover = kuvo_agents::session_runs::Handover::take(&agents::handover_file(home))
            .unwrap_or_else(|error| {
                eprintln!("Kuvo could not read the coding agents' handover: {error}");
                None
            });
        usage::confirm(&limits, &accounts).await;
        tokio::spawn(usage::Turns::follow(
            limits.clone(),
            accounts.clone(),
            standalone_plans.clone(),
        ));
        let (runs, start) = kuvo_agents::session_runs::SessionRuns::prepare_with_limits(
            accounts.clone(),
            sessions.clone(),
            home.to_owned(),
            location,
            kuvo_agents::session_runs::Update {
                adopted: accounts.adopted_turns().to_vec(),
                handover,
            },
            usage::Turns::start(limits.clone(), accounts.clone()),
            bot_name.clone(),
            Some(Arc::new(engine.hold_old_lines())),
        );
        let requests = runs.notice_requests()
            .with_more(super::vault_asks::live_requests(&vault, &work_asks, &proposals, &group_chat_asks, mac_asks.waiting()))
            .with_unreadable(vault.requests_unreadable());
        peers.follow_notice_asks(requests.clone()).await?;
        runs.use_person(at_computer.presence());
        agent_handover = Some((runs.clone(), runtime.clone()));
        if analytics.is_some() {
            analytics::watch_stalls(runs.changes());
        }
        carrying = Some(kuvo_agents::session_store::carry::Carrying::new(
            sessions.clone(),
            accounts.clone(),
            runs.clone(),
        ));
        agents::asks::register(runs.clone(), sessions.clone(), &mut routes);
        let suggested = kuvo_agents::suggestions::Suggestions::start(
            accounts.clone(),
            sessions.clone(),
            runs.clone(),
            home.to_owned(),
            kind == ComputerKind::Mac,
            Arc::new(plan_book.clone()),
        );
        suggested.name_sessions();
        agents::suggestions::register(suggested.clone(), sessions.clone(), &mut routes);
        suggestions = Some(suggested);
        agents::asks::follow(runs.clone(), sessions.clone(), accounts.feed().clone());
        let inventory = agents::sessions::Inventory {
            store: sessions.clone(),
            running: Some(runs.clone()),
            home: home.to_owned(),
            agents: Some(accounts.clone()),
            opencode: Some(opencode_history.clone()),
            events: Default::default(),
        };
        let rows = kuvo_agents::account_rows::AccountRows::new(home.to_owned(), accounts.clone());
        rows.use_plan_names({
            let limits = limits.clone();
            move || {
                let names = limits.account_names();
                Box::new(move |provider: &str, mark: &str| names.of(provider, Some(mark))) as kuvo_agents::account_rows::PlanNames
            }
        });
        rows.use_elsewhere(Arc::new(agents::OpenCodeModels(engine.clone())));
        // Usage and account/model pickers follow the same names. Meter-only
        // updates do not cause a catalog reload.
        tokio::spawn({
            let limits = limits.clone();
            let feed = accounts.feed().clone();
            async move {
                let mut changed = limits.subscribe();
                let names = || {
                    limits.answer(kuvo_services::usage::limits::now())["data"]["accounts"]
                        .as_array().into_iter().flatten()
                        .filter_map(|a| Some((a["provider"].as_str()?.to_owned(), a["title"].clone())))
                        .collect::<std::collections::BTreeMap<_, _>>()
                };
                let mut before = names();
                while changed.changed().await.is_ok() {
                    let after = names();
                    for provider in before.keys().chain(after.keys()).collect::<std::collections::BTreeSet<_>>() {
                        if before.get(provider) != after.get(provider) {
                            feed.emit("integration.updated", serde_json::json!({"integrationID": provider}));
                            if let Some(provider) = kuvo_agents::accounts::Provider::parse(provider) {
                                feed.emit("model.updated", serde_json::json!({"program": provider.kind.name()}));
                            }
                        }
                    }
                    before = after;
                }
            }
        });
        found::register(Some(rows.clone()), engine.clone(), &mut routes);
        agents::rows::register(home.to_owned(), rows.clone(), Some(runs.clone()), sessions.clone(), engine.clone(), peers.reader(), &mut routes);
        agent_reads = Some(inventory.clone());
        agent_turns = Some((runs, accounts.feed().clone()));
        if let Some(readers) = &standalone_plans {
            readers.use_agents(accounts.clone());
        }
        let engine = engine
            .with_agent_model_source(Arc::new(agents::Models {
                runtime,
                agents: accounts,
                limits: Some(limits.clone()),
                standalone: standalone_plans.clone(),
                rows: Some(rows),
            }))
            .with_agent_sessions(Arc::new(inventory));
        start(requests);
        engine
    } else {
        found::register(None, engine.clone(), &mut routes);
        engine.with_agent_sessions(Arc::new(agents::sessions::Inventory {
            store: sessions.clone(),
            running: None,
            home: home.to_owned(),
            agents: None,
            opencode: Some(opencode_history.clone()),
            events: Default::default(),
        }))
    };
    // Restore the same hold before accepting any prompt or draining saved work.
    for (header, _) in engine.work_engine().agent_sessions_where(|header, _| {
        header.get("metadata").is_some_and(|meta| meta["kuvo"]["waitsForModel"] == true)
            && header.get("model").is_none_or(|model| !model["providerID"].is_string())
    }).await {
        if let Some(session) = header["id"].as_str() {
            engine.restore_model_wait(session).await?;
        }
    }
    // The native background-stop route uses the same attached agent-session source as bot work.
    agents::sessions::register(
        sessions,
        Some(opencode_history),
        engine.clone(),
        &mut routes,
    );
    if kind == ComputerKind::Machine {
        let setup = setup.handle();
        routes.observe_activity(move |caller| {
            let transport = caller.transport();
            let setup = setup.clone();
            async move {
                // (What the box asks itself is nobody's activity.)
                if !matches!(
                    transport,
                    Transport::Http {
                        origin: LocalOrigin::App,
                        ..
                    } | Transport::Http { internal: true, .. }
                ) {
                    setup.phone_activity().await;
                }
            }
        });
    }
    let pages = peers.reader();
    let sessions = engine.register_with_merged_pages(&mut routes, move |project, shown, step, listed| {
        kuvo_peers::routes::merged_project_page(&pages, project, shown, step, listed)
    });
    if let Some(inventory) = agent_reads {
        agents::sessions::register_reads(inventory, sessions.clone(), engine.clone(), &mut routes);
    }
    let session_prs = tokio::spawn(session_prs::follow(sessions.clone(), peers.reader().view().roster.local().name));
    if let Some((runs, feed)) = agent_turns {
        agents::turns::register(runs, feed, engine.clone(), sessions.clone(), &mut routes);
    }
    agents::background::register(
        home,
        agent_background.clone(),
        agents::background::Listed {
            sessions: sessions.clone(),
            peers: peers.reader(),
            bots: home.join("bots"),
        },
        &mut routes,
    );
    let owner_requests = if let Ok(requests) = owners.incoming() {
        peers.advertise_engine_submissions().await?;
        Some(tokio::spawn(super::session_ownership::serve(
            owners.clone(),
            requests,
            engine.clone(),
            sessions.clone(),
        )))
    } else {
        None
    };
    let accepted = setup.handle();
    let memory =
        kuvo_peers::memory_read::Handle::new(peers.reader(), peers.relay_handle(), move || {
            accepted.ownership_state().id
        }).with_rentals(owners.clone());
    stamp("Opening the Work Queue");
    kuvo_keeper::note_startup(home, generation, "Opening the Work Queue");
    let work_queue = kuvo_work::queue::register(
        &mut routes,
        home,
        sessions.clone(),
        engine.clone(),
        setup.handle(),
        kuvo_work::queue::Network {
            peers: peers.reader(),
            relay: peers.relay_handle(),
            memory: memory.clone(),
            owners: owners.clone(),
        },
    )
    .await?;
    // (Sign-ins under way, as Chief's getting-started checklist shows them.)
    let signing_in = kuvo_work::accounts::SigningIn::default();
    let accounts_told = kuvo_work::accounts::SignIn::new(&home.join("run"), &work_queue)
        .with_signing_in(signing_in.clone())
        .with_engine(engine.clone())
        .with_limits(limits.clone())
        .with_first_jobs(kuvo_services::first_jobs::FirstJobs::new(&account, home, sessions.clone()))
        .with_name({
            let peers = peers.reader();
            move || kuvo_peers::calls::plain(&peers.view().roster.name, 100)
        });

    engine.attach_session_writes(work_queue.session_write_forward());
    let queue_reads = work_queue.reads();
    let search_engine = engine.clone();
    let read_owner = kuvo_peers::owner_read::Service::new(
        peers.reader(),
        owners.clone(),
        memory.clone(),
        engine.clone(),
    );
    read_owner.register(&mut routes);
    stamp("Opening the Library and Outputs");
    kuvo_keeper::note_startup(home, generation, "Opening the Library and Outputs");
    let library_artifacts = Arc::new(
        library_artifacts::ResidentLibraryArtifacts::start(
            home,
            peers.reader().view().roster.local().name,
            peers.reader(),
            peers.relay_handle(),
            memory.clone(),
            work_queue.library_forward(),
            engine.clone(),
            &mut routes,
        )
        .await,
    );
    work_queue.serve_library(library_artifacts.library());
    let search = super::setup_search::SetupSearch::new(home, peers.reader(), memory.clone());
    engine.register_setup_search(search.clone(), &mut routes);
    let search_answers = search.clone();
    stamp("Library registered");
    let setup_routes = setup.handle().with_peers(peers.reader());
    // COMPAT(2027-03-11): Outside a setup, a released beta.1 Mac that enrolled this machine can be let go here.
    // Goes once no supported upgrade, repair or rollback can reach this older installation.
    let setup_routes = if managed {
        setup_routes
    } else {
        setup_routes.with_legacy(devices.clone())
    };
    let analytics_follow = analytics.as_ref().map(|analytics| {
        analytics::register(analytics.clone(), setup_routes.clone(), &mut routes);
        analytics::inventory(analytics, &setup_routes, home, agent_shutdown.clone());
        analytics::follow_computers(analytics.clone(), peers.reader());
        analytics::follow_relay(
            analytics.clone(),
            peers.relay_handle(),
            peers.reader().view().relay_connected,
        );
        analytics::follow(analytics.clone(), setup_routes.clone())
    });
    setup_routes.register_management(&mut routes, Some(work_queue.record_edits()));
    setup.handle().register_add_page(&mut routes);
    let worktrees = kuvo_services::git::Worktrees::new(engine.clone(), home.to_owned());
    kuvo_services::browser::register(&mut routes, home);
    let browser_install = kuvo_services::browser::install::InstallTask::start(home.to_owned())?;
    browser_install.register(&mut routes);
    let browser_task = browser_install.browser_task(engine.clone(), browser_asks)?;
    let browser = browser_task.browser();
    browser.attach_vault(&vault);
    let archives = kuvo_services::settings::register(
        &mut routes,
        home.to_owned(),
        account.clone(),
        setup.handle(),
        usage_settings.clone(),
        kind == ComputerKind::Mac,
        vault.clone(),
        peers.reader(),
        memory.clone(),
        engine.clone(),
        sessions.clone(),
        agent_settings_feed.clone(),
        suggestions,
        work_queue.archive_forward(),
        worktrees.clone(),
        library_artifacts.artifacts.clone(),
        browser.unprotected(),
    );
    let auto_archive = tokio::spawn({
        let engine = engine.clone();
        let sessions = sessions.clone();
        let usage = usage_settings.clone();
        let mut setup = setup.handle();
        let mut pulls = sessions.pull_updates();
        let mut listed = sessions.clone();
        let peer_activity = peers.reader();
        let peer_work: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync> = std::sync::Arc::new(move |session| {
            peer_activity.view().peer_may_have_helper_work(session, peer_activity.now())
        });
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_files(vec![usage.file().to_owned()]);
        async move {
            let mut timer = tokio::time::interval(std::time::Duration::from_secs(300));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut previous = (None, false);
            let mut ready = false;
            loop {
                let due = tokio::select! {
                    _ = timer.tick() => true,
                    changed = listed.changed(), if !ready => {
                        if !changed { break; }
                        sessions.catalog().is_listed()
                    },
                    changed = pulls.changed() => {
                        if changed.is_err() { break; }
                        previous.1
                    },
                    changed = setup.changed() => {
                        if !changed { break; }
                        false
                    },
                    _ = files.changed() => false,
                };
                ready = sessions.catalog().is_listed();
                let chosen = usage.auto_archive();
                if due || chosen != previous {
                    engine.auto_archive_sessions(&sessions, chosen.0, chosen.1, peer_work.clone()).await;
                }
                previous = chosen;
            }
        }
    });
    let setup_choices = tokio::spawn(kuvo_services::setup_choices::follow(
        kuvo_services::config::ConfigPaths::for_home(home, kind == ComputerKind::Mac),
        Arc::new(kuvo_work::own_choices::OwnChoices {
            work: kuvo_work::work::WorkSettings::new(home, &account, kind == ComputerKind::Mac),
            approvals: kuvo_work::approval::Approvals::new(home, kind == ComputerKind::Mac),
        }),
        setup.handle(),
    ));
    let places = kuvo_services::files::Places {
        home: account.clone(),
        box_home: home.to_owned(),
        platform: kuvo_os::platform::Platform::current(),
        worktrees: Some(worktrees.clone()),
    };
    kuvo_services::files::register(&mut routes, places.clone(), sessions.clone());
    kuvo_work::session_mentions::register(
        &mut routes, home.to_owned(), places, sessions.clone(), peers.reader(),
    );
    let project_removal = kuvo_services::git::register(
        &mut routes,
        home.to_owned(),
        engine.clone(),
        account.clone(),
        peers.reader(),
        memory.clone(),
        worktrees,
    );
    let library_reader = library_artifacts.clone();
    let marketplace_reader = Arc::new(std::sync::OnceLock::<Arc<kuvo_services::marketplace::routes::MarketplaceService>>::new());
    let sign_ins = marketplace_reader.clone();
    let account_dispatcher = Arc::new(std::sync::OnceLock::<kuvo_server::Dispatcher>::new());
    let account_changes = (archives.clone(), account_dispatcher.clone());
    let read_marks = tokio::spawn(peers.read_marks().follow(memory.clone()));
    let read_sessions = sessions.clone();
    let memory_reads = memory.serve(move |from, read| {
        let read_sessions = read_sessions.clone();
        let (settings, dispatcher) = account_changes.clone();
        let sign_ins = sign_ins.clone();
        let project_removal = project_removal.clone();
        let owner = read_owner.clone();
        let queues = queue_reads.clone();
        let engine = search_engine.clone();
        let search = search_answers.clone();
        let library_reader = library_reader.clone();
        async move {
            match read.area.as_deref() {
                Some("ownership") if queues.serves_ownership(&read) => queues.answer(read).await,
                Some("ownership") => owner.answer(read).await,
                Some("search") => search.answer(engine, from, read).await,
                Some("sessions") if read.kind == kuvo_peers::memory_read::Kind::ReadTurns =>
                    kuvo_peers::setup_lists::read_marks::receive(engine, read_sessions, read).await,
                Some("library") => library_reader.answer_library_read(read).await,
                Some("projects") => project_removal.answer(read).await,
                Some("outputs") => library_reader.answer_outputs_read(from, read).await,
                Some("marketplace") if read.kind == kuvo_peers::memory_read::Kind::MarketplaceSignIn => {
                    let (status, value) = match sign_ins.get() {
                        Some(service) => service.marketplace_memory_sign_in(kuvo_services::marketplace::routes::PeerAct {
                            method: "POST".into(), item: read.item, body: serde_json::Value::Object(read.body.unwrap_or_default()),
                        }).await,
                        None => (503, serde_json::json!({"message":"Marketplace is starting. Try again."})),
                    };
                    kuvo_peers::memory_read::Answer { status, value }
                },
                Some(area) if read.kind == kuvo_peers::memory_read::Kind::SettingsChange => {
                    let body = serde_json::Value::Object(read.body.unwrap_or_default());
                    let (status, value) = match dispatcher.get() {
                        Some(dispatcher) if area == "updates" => settings.update_change(dispatcher.clone(), &read.item).await,
                        Some(dispatcher) => settings.account_change(dispatcher.clone(), &read.item, body).await,
                        None => (503, serde_json::json!({"message":"This computer is starting. Try again."})),
                    };
                    kuvo_peers::memory_read::Answer { status, value }
                },
                _ => queues.answer(read).await,
            }
        }
    });
    if memory_reads.is_some() {
        peers.advertise_conversation_search().await?;
    }
    let terminals = kuvo_services::terminals::register(&mut routes, home, engine.folders().clone());
    kuvo_services::programs::register(&mut routes, account.clone());
    let browser_downloads = {
        let mut notes = browser.events();
        let library = library_artifacts.clone();
        tokio::spawn(async move {
            loop {
                match notes.recv().await {
                    Ok(note) if note["method"] == "Kuvo.downloaded" => {
                        if let (Some(session), Some(path)) = (
                            note["params"]["session"].as_str(),
                            note["params"]["path"].as_str(),
                        ) {
                            library.note_download(session, path).await;
                        }
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        })
    };
    browser.register_view(&mut routes);
    let browser_sites =
        kuvo_services::browser::manager::Sites::new(home.to_owned(), browser.clone());
    browser_sites.register(&mut routes);
    if let Some(tools) = browser_tools.as_ref() {
        tools.set_browser(browser.clone());
    }
    let integration_keys = kuvo_services::integrations::register(
        &mut routes,
        home,
        kind == ComputerKind::Mac,
        setup.handle(),
        browser_sites,
        Some(engine.clone()),
    );
    let skills = kuvo_services::skills::ResidentSkills::start(&mut routes, home, &account, Some(engine.clone()));
    stamp("Restoring Marketplace integrations and skills");
    kuvo_keeper::note_startup(home, generation, "Restoring Marketplace integrations and skills");
    let skill_notices = kuvo_work::notices::Notices::new(home);
    let skill_notices_told = skill_notices.clone();
    let looked_told = skill_notices.clone();
    let vault_told = skill_notices.clone();
    let resident_marketplace = kuvo_services::marketplace::ResidentMarketplace::start(
        &mut routes,
        home,
        &account,
        kind == ComputerKind::Mac,
        peers.reader().view().roster.local().name,
        Some(setup.handle()),
        vault.clone(),
        skills.store.clone(),
        skills.library.clone(),
        Arc::new(marketplace::PeerBridge::new(
            peers.reader(),
            work_queue.marketplace_forward(),
            memory.clone(),
            vault.clone(),
        )),
        Arc::new(move |notice: kuvo_services::marketplace::SkillUpdatesNotice| {
            let mut data = serde_json::Map::new();
            data.insert("open".into(), serde_json::json!("marketplace-skills"));
            skill_notices_told.tell(kuvo_work::notices::Notice {
                title: notice.title,
                body: Some(notice.body),
                category: "skill-updates".into(),
                data,
                ..Default::default()
            })
        }),
        Arc::new(move |notice: kuvo_services::marketplace::LookedNotice| {
            let mut data = serde_json::Map::new();
            data.insert("open".into(), serde_json::json!(notice.open));
            looked_told.tell(kuvo_work::notices::Notice {
                title: notice.title,
                body: Some(notice.body),
                category: "skill-found".into(),
                data,
                ..Default::default()
            });
        }),
    )
    .await;
    stamp("marketplace started");
    let _ = marketplace_reader.set(resident_marketplace.service.clone());
    vault.attach_notices(Arc::new(move |title: &str, body: String| {
        vault_told.tell(kuvo_work::notices::Notice { title: title.into(), body: Some(body), category: "vault-list".into(), ..Default::default() });
    }));
    resident_marketplace.service.give_tool_relay(tools.clone());
    resident_marketplace.service.give_proposals(&proposals);
    if let Some(native) = browser_tools.as_ref() {
        native.set_marketplace(&resident_marketplace.service);
    }
    proposals.attach_engine(engine.clone());
    let wakes = kuvo_work::wakes::Wakes::with_places(wake_places, engine.clone(), wakes_taken);
    wakes.register(&mut routes);
    wakes.use_person(at_computer.presence());
    // (A machine names itself on its asks; a Mac's own aren't named.)
    let asks_machine = (kind != ComputerKind::Mac).then(|| bot_name.clone());
    kuvo_work::asks::Asks::new(home, asks_machine, engine.clone())
        .with_browser(browser.asks())
        .with_vault(vault.clone())
        .register(&mut routes);
    agents::shells::register(shell_commands, &mut routes);
    let bots = kuvo_work::bots::Bots::new(
        kuvo_work::bots::Setting {
            home: home.to_owned(),
            account: account.clone(),
            name: bot_name,
            is_mac: kind == ComputerKind::Mac,
        },
        wakes.clone(),
        peers.reader(),
        sessions.clone(),
        engine.clone(),
        Arc::new(super::bot_setup::BotSetup(setup.handle())),
    );
    bots.set_vault(vault.clone());
    bots.set_proposals(proposals.clone());
    bots.set_signing_in(signing_in);
    let accounts_told = accounts_told.for_conversations(bots.clone(), agent_shutdown.clone());
    accounts_told.register(&mut routes);
    bots.register(&mut routes, Some(resident_marketplace.service.clone()));
    // (Add Agent in the Marketplace makes its bots here.)
    resident_marketplace
        .service
        .give_agent_bots(Arc::new(bots.clone()));
    work_queue.serve_marketplace(resident_marketplace.service.clone());
    // Edits held for bots on your other computers, sent; and theirs for bots here, taken.
    let bots_held = peers
        .relay_handle()
        .map(|relay| bots.follow_held(owners.clone(), relay));
    // Bots' old keys of their own taken away, with no client there.
    let _own_keys = kuvo_work::bots::own_keys::keep_bots_own_keys_gone(
        home.to_owned(),
        kind == ComputerKind::Mac,
        home.join("bots"),
        integration_keys.clone(),
    );
    let approvals = kuvo_work::approval::ApprovalService::new(
        kuvo_work::approval::Approvals::new(home, kind == ComputerKind::Mac),
        engine.clone(),
        home.join("bots"),
        sessions.clone(),
    );
    approvals.register(&mut routes);
    agents::project_starts::register(home, &account, &mut routes);
    let approvals_kept = approvals.keep();
    let kept_awake = work_settings.keep_awake(sessions.clone());
    let engine_reader = usage::engine_reader(home, &account);
    let mut resets = kuvo_services::usage::resets::Resets::new(
        home,
        limits.clone(),
        Arc::new(usage::ResetPort {
            agents: agent_shutdown.clone(),
            limits: limits.clone(),
            engine: engine_reader
                .clone()
                .map(|reader| (reader, home.to_owned())),
        }),
    );
    if let Some(relay) = peers.relay_handle() {
        resets = resets.with_peers(Arc::new(usage_peers::ResetTransport {
            directory: peers.reader(),
            relay,
        }));
    }
    resets.follow_sign_ins();
    kuvo_services::usage::resets::register(&mut routes, resets.clone());
    let work = kuvo_work::work::Work::new(
        work_settings,
        home,
        sessions.clone(),
        peers.reader(),
        Arc::new(super::bot_setup::BotSetup(setup.handle())),
        bots.clone(),
    )
    .with_notices(skill_notices)
    .with_background(agent_background.clone())
    .with_limits(limits.clone())
    .with_work_asks(work_asks.clone())
    .with_mac_asks(mac_asks.clone())
    .with_group_chat_asks(group_chat_asks)
    .with_proposals(proposals.clone(), resident_marketplace.service.clone())
    .with_suggestions(usage_settings.clone())
    .with_resets(resets.clone());
    work.attach_start_link(work_queue.start_link());
    work.propose_bots();
    work.propose_moves();
    let agent_settings = archives.for_agents(app_settings);
    agent_settings.register(&proposals);
    if let Some((runs, _)) = &agent_handover {
        let own = kuvo_work::work::OwnUndo::new(home, saved_sessions.clone(), proposals.clone(), wakes.clone());
        runs.use_own_changes(Arc::new(own.clone()));
        // (Its turns wait for it, and nothing else does.)
        tokio::spawn(async move { own.recover(unsettled).await });
    }
    work.attach_agent_settings(agent_settings.clone());
    work.follow_settings_cards();
    bots.set_notices(work.notices.clone());
    // (A bot's Vault ask is told as the agents' asks are, and leaves the bell as they do.)
    let _vault_news = work.follow_vault_asks(vault.session_waiting());
    let _work_news = work.follow_work_asks();
    let _mac_news = work.follow_mac_asks();
    let _offer_news = work.follow_offers();
    let _group_chat_news = work.follow_group_chat_asks();
    let _work_answers = work.answer_work_asks();
    let _asks_end = super::vault_asks::end_with_conversations(engine.clone(), vault.clone(), work_asks.clone(), proposals.clone(), mac_asks);
    if let Some(native) = browser_tools.as_ref() {
        native.set_bots(Arc::new(work.clone()));
        native.set_approval(Arc::new(work.clone()));
    }
    // (What it tells, read again for the clients that follow it.)
    let told_peers = peers.clone();
    work.notices.attach_told(Arc::new(move || {
        let peers = told_peers.clone();
        // (Every computer's box tells its news: there's no separate bridge to wait for.)
        tokio::spawn(async move {
            peers.refresh_notices().await
        });
    }));
    // A model held back at its account answers again once that account changes, and update
    // notices are served from their durable pending list. Subscribe before refreshing that list.
    if let Some(feed) = &agent_settings_feed {
        let (mut heard, work) = (feed.subscribe(), work.clone());
        let peers = peers.clone();
        tokio::spawn(async move {
            peers.refresh_notices().await;
            loop {
                match heard.recv().await {
                    Ok(event) => {
                        if event.kind == "kuvo.updates.notices.updated" {
                            peers.refresh_notices().await;
                        }
                        let event = kuvo_engine::EngineEvent {
                            kind: event.kind,
                            data: event.data,
                            location: serde_json::Value::Null,
                        };
                        work.unanswering.follow(&event, None).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        peers.refresh_notices().await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }
    let mut marked = None;
    if let Some(open) = group_chats {
        let service = open(home, &peers, &work, &work_queue, engine.clone()).await;
        marked = service.as_ref().ok().cloned();
        let lines = kuvo_work::group_chats::routes::Everywhere { engine: engine.clone(), peers: peers.reader() };
        kuvo_work::group_chats::routes::register_resident(&mut routes, service, peers.reader().view().roster.local().id, Some(Arc::new(lines)));
    }
    kuvo_work::read_all::register(&mut routes, engine.clone(), sessions.clone(), bots.clone(), marked);
    stamp("group chats registered");
    bots.finish_joined_primaries().await;
    stamp("joined primaries finished");
    // Creation runs before the resident publishes its routes, so Delete cannot race its receipt.
    // (Chief never holds up the start: one that can't be made now, say with an unreadable
    // deletion list that mustn't bring a deleted one back, is tried again below.)
    let make_primary = {
        let bots = bots.clone();
        move |wanted: kuvo_setup::PrimaryBot| {
            let bots = bots.clone();
            async move {
                // Once a complete guide exists, seal its receipt before allowing moves or deletion.
                match bots.ensure_primary(&wanted.id, &wanted.setup, wanted.ready).await {
                    Ok(()) => Some(wanted),
                    Err(error) => {
                        eprintln!("Kuvo could not make Chief this time: {error}");
                        None
                    }
                }
            }
        }
    };
    let (mut made, mut failed) = (None, false);
    if let Some(wanted) = setup.handle().primary_bot() {
        made = make_primary(wanted).await;
        failed = made.is_none();
    }
    // An existing setup's one Chief, once the setup decides it (`kuvo_setup` primary_bot): made
    // here by the computer that decided it, as soon as it does. One that couldn't be made is tried
    // again after a while, and at each start until its receipt.
    let primary_bot_made = {
        let mut setup = setup.handle();
        tokio::spawn(async move {
            loop {
                if failed {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                } else if !setup.changed().await {
                    break;
                }
                failed = false;
                if let Some(wanted) = setup.primary_bot().filter(|wanted| made.as_ref() != Some(wanted)) {
                    made = make_primary(wanted).await;
                    failed = made.is_none();
                }
            }
        })
    };
    let bots_arriving = bots.follow_arrivals();
    let bots_settled = bots.settle_at_start();
    let primary_checklist = bots.follow_primary_checklist();
    let models_followed = bots.follow_models();
    let whys_followed = bots.follow_whys();
    // Bots are told again what their personality is when you change one, here or elsewhere.
    let bots_retold = {
        let (bots, mut changes) = (bots.clone(), setup.handle().personality_changes());
        tokio::spawn(async move {
            while changes.changed().await {
                bots.freshen_all().await;
            }
        })
    };
    usage::notices(&limits, work.notices.clone());
    work.register(&mut routes);
    let work_watch = work.watch();
    {
        let work = work.clone();
        tokio::spawn(async move { work.recover_background_commands().await; });
    }
    // (Told to your other computers only now that it takes their calls.)
    let work_rows = match work_calls {
        Some((calls, ready)) => {
            let rows = elsewhere.serve(work.clone(), calls);
            ready.announce().await?;
            Some(rows)
        }
        None => None,
    };
    kuvo_services::usage::settings::register(&mut routes, usage_settings.clone(), Some({
        let engine = engine.clone();
        kuvo_services::usage::settings::CapFacts {
            meters: Arc::new(move |session: String| -> kuvo_services::usage::settings::MetersRead {
                let engine = engine.clone();
                Box::pin(async move { engine.plan_meters(&session).await })
            }),
        }
    }));
    stamp("Checking saved plan sign-ins");
    kuvo_keeper::note_startup(home, generation, "Checking saved plan sign-ins");
    usage::verify_sign_ins(
        &limits,
        agent_shutdown.as_ref(),
        standalone_plans.as_ref(),
        home,
    )
    .await;
    let catch_up = limits.clone();
    let _ = tokio::task::spawn_blocking(move || {
        catch_up.replay_notices(kuvo_services::usage::limits::now());
    })
    .await;
    let (verify_service, verify_agents, verify_readers, verify_home) = (
        limits.clone(),
        agent_shutdown.clone(),
        standalone_plans.clone(),
        home.to_owned(),
    );
    let verify_limits = move || {
        let (service, agents, readers, home) = (
            verify_service.clone(),
            verify_agents.clone(),
            verify_readers.clone(),
            verify_home.clone(),
        );
        async move {
            usage::verify_sign_ins(&service, agents.as_ref(), readers.as_ref(), &home)
                .await;
        }
    };
    kuvo_services::usage::limits::register(&mut routes, limits.clone(), verify_limits.clone());
    stamp("Opening usage history");
    kuvo_keeper::note_startup(home, generation, "Opening usage history");
    let insights = kuvo_services::usage::insights::Service::new(
        home.to_owned(),
        peers.reader().view().roster.local().name,
        peers
            .reader()
            .view()
            .roster
            .here
            .as_ref()
            .map(|key| kuvo_wire::keys::encode(key))
            .unwrap_or_default(),
        &hostname::get()?.to_string_lossy(),
    )
    .with_history(usage_settings, limits.clone())
    .with_directory(peers.reader())
    .with_cursor(standalone_plans.clone());
    plan_book.count_in(insights.clone());
    // The accepted roster is already available. Bind the saved Insights
    // projection before requests can arrive, not after the peer follower starts.
    if let Err(error) = insights.peer_roster_at_start(
        usage_history_peers::scope(&peers.reader().view(), &setup.handle()),
        kuvo_store::now_ms(),
    ) {
        eprintln!("Couldn't keep usage roster: {error}");
    }
    stamp("insights roster");
    let cursor_watch = insights.follow_cursor(routes.client_activity());
    let price_watch = insights.follow_prices(&account);
    let usage_watch = kuvo_os::watch::WatchHub::default();
    let usage_sign_ins = standalone_plans
        .as_ref()
        .map(|reader| reader.follow_sign_ins(usage_watch.clone(), limits.clone()));
    let insights_watch = insights.follow(usage_watch.clone());
    let engine_usage_watch = insights.follow_engine(usage_watch.clone());
    let native_usage_watch = insights.follow_native(usage_watch, limits.clone());
    let insights_kept = insights.keep_bounded();
    let usage_projects = insights.follow_projects(sessions.clone());
    let leftovers = leftovers::follow(kuvo_store::home::Home::new(home.to_owned())?, saved_sessions);
    kuvo_services::usage::insights::register(&mut routes, insights.clone());
    let refresh_limits = limits.clone();
    let refresh_agents = agent_shutdown.clone();
    let refresh_home = home.to_owned();
    kuvo_services::usage::limits::register_refresh(
        &mut routes,
        limits.clone(),
        move |selected, explicit| {
            let (limits, agents, reader, standalone, home) = (
                refresh_limits.clone(),
                refresh_agents.clone(),
                engine_reader.clone(),
                standalone_plans.clone(),
                refresh_home.clone(),
            );
            async move {
                let (agents_failed, standalone_failed, engine_failed) = tokio::join!(
                    async {
                        if let Some(agents) = agents {
                            usage::confirm(&limits, &agents).await;
                            usage::refresh(limits.clone(), agents, selected.clone(), explicit).await
                        } else {
                            false
                        }
                    },
                    async {
                        if let Some(standalone) = standalone {
                            standalone
                                .refresh(limits.clone(), selected.as_deref(), explicit)
                                .await
                        } else {
                            false
                        }
                    },
                    async {
                        if let Some(reader) = reader {
                            usage::refresh_engine(
                                limits.clone(),
                                reader,
                                home,
                                selected.clone(),
                                explicit,
                            )
                            .await
                        } else {
                            false
                        }
                    },
                );
                agents_failed || engine_failed || standalone_failed
            }
        },
        verify_limits,
    );
    let limits_peers = peers.relay_handle().map(|relay| {
        tokio::spawn(usage_peers::follow_limits(
            limits.clone(),
            peers.reader(),
            relay,
            setup.handle(),
            resets.clone(),
        ))
    });
    let at_computer = tokio::spawn(at_computer.follow(peers.reader(), peers.relay_handle(), app_lines));
    let history_peers = peers.relay_handle().map(|relay| {
        tokio::spawn(usage_history_peers::follow(
            insights.clone(),
            limits.clone(),
            peers.reader(),
            relay,
            setup.handle(),
        ))
    });
    stamp("insights watchers");
    let _ = limits.answer(kuvo_services::usage::limits::now());
    let tray = crate::box_at_work::register(
        &mut routes,
        home,
        kind == ComputerKind::Mac,
        engine.clone(),
        sessions.clone(),
        peers.reader(),
        menu_limits,
    );
    crate::updates::register_helper_stop(
        &mut routes,
        kuvo_store::home::Home::new(home.to_owned())?,
        kind == ComputerKind::Mac,
    );
    let update_home = kuvo_store::home::Home::new(home.to_owned())?;
    let backup_sweep = crate::updates::sweep_backups(
        update_home.clone(),
        kuvo_services::config::is_own_home_mac(home, kind == ComputerKind::Mac),
    );
    let updates = crate::updates::start(
        update_home,
        &account,
        peers.clone(),
        setup.handle(),
        engine.clone(),
    ).await;
    let rental_lease = rental_runtime.map(|runtime| rental::start(runtime, wakes.clone(), setup.handle(), engine.clone(), sessions.clone(), agent_handover.as_ref().map(|(runs, _)| runs.clone()), terminals.clone(), peers.clone(), updates.as_ref().map(crate::updates::Worker::rental_wake), insights));
    crate::updates::register_check(
        &mut routes,
        kuvo_store::home::Home::new(home.to_owned())?,
        account.clone(),
        updates.as_ref(),
    );
    vault.register(&mut routes);
    #[cfg(target_os = "macos")]
    if kind == ComputerKind::Mac {
        super::sign_ins::register(&mut routes, kuvo_store::home::Home::new(home.to_owned())?, vault.clone());
    }
    let removal = setup.handle();
    let shown = setup.handle();
    // (Computers shows the plan's limits and the setup's own state too: wipes on their way, who
    // keeps the records. The peers' view isn't told again for those. Each is followed while it
    // lasts.)
    let (computers_told, computers_changes) = tokio::sync::watch::channel(0u64);
    let account_computers_told = computers_told.clone();
    tokio::spawn({
        let mut limits = Some(limits.subscribe());
        let mut setup = Some(setup.handle());
        async move {
            while limits.is_some() || setup.is_some() {
                let changed = tokio::select! {
                    changed = async { limits.as_mut()?.changed().await.ok() }, if limits.is_some() => {
                        if changed.is_none() { limits = None; }
                        changed.is_some()
                    }
                    changed = async { setup.as_mut()?.changed().await.then_some(()) }, if setup.is_some() => {
                        if changed.is_none() { setup = None; }
                        changed.is_some()
                    }
                };
                if changed {
                    computers_told.send_modify(|told| *told = told.wrapping_add(1));
                }
            }
        }
    });
    let follows = kuvo_peers::session_follow::Follows::new(
        peers.reader(),
        peers.relay_handle(),
        peers.reach_again(),
    ).with_rentals(owners.clone());
    let account_plans = account_plans::Account::new(home, peers.reader(), peers.relay_handle(), {
        let setup = setup.handle();
        move || setup.queue_setup().map(|scope| scope.id)
    }, {
        let setup = setup.handle();
        move || setup.queue_setup().map(|scope| scope.epoch)
    }, {
        let setup = setup.handle();
        move || setup.lease_holder()
    })?;
    account_plans::register(&mut routes, &account_plans);
    feedback::register(home, peers.reader(), &account_plans, &work, &mut routes)?;
    account_plans.follow_rental_enrollment(setup_routes.clone());
    let rental_read: Option<kuvo_peers::routes::RentalRead> = if account_plans.enabled() {
        let mut changes = account_plans.subscribe();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                account_computers_told.send_modify(|told| *told = told.wrapping_add(1));
            }
        });
        account_plans.follow_plans(peers.clone());
        let bots = bots.clone();
        let read: kuvo_peers::routes::RentalRead = std::sync::Arc::new(move || {
            let mut rentals = account_plans.rentals()?;
            for rental in &mut rentals {
                rental_shown::name_bots(rental, |key, most| bots.living_on(key, most));
            }
            Some(rentals)
        });
        Some(read)
    } else { None };
    kuvo_peers::routes::register(
        &mut routes,
        peers.reader(),
        devices.clone(),
        follows,
        move || removal.computers_listing(),
        move || shown.computers_shown(),
        Some(kuvo_peers::routes::ComputerLimits::new({
            let limits = limits.clone();
            move || limits.computer_services()
        }, computers_changes)),
        rental_read,
        Some(messages_waiting),
    );
    peers.register_bell(&mut routes);
    peers.register_moves(&mut routes, engine.clone());
    help::register(home, peers.reader(), &mut routes)?;
    let move_sessions = engine.agent_move();
    let info_updates = peers.reader();
    let looks_for_updates = updates.is_some();
    let info_home = kuvo_store::home::Home::new(home.to_path_buf())?;
    routes.register::<info::Spec, _, _>(Access::Any, move |_| {
        let engine = engine.clone();
        let mut info = info.clone();
        let home = info_home.clone();
        let pack = resident_pack.clone();
        let updates = info_updates.clone();
        async move {
            let state = engine.state().await;
            let doing = kuvo_keeper::updater::doing(&home);
            // (As its setup calls it now: it may have been renamed since it started.)
            let called = updates.view().roster.name.clone();
            if !called.is_empty() {
                match &mut info {
                    info::Status200::Mac(mac) => mac.name = called,
                    info::Status200::Machine(machine) => machine.name = called,
                }
            }
            if looks_for_updates {
                let (check, checked, problem) = crate::updates::last_look(&home, doing);
                match &mut info {
                    info::Status200::Mac(mac) => {
                        (mac.release_check, mac.release_checked, mac.release_check_problem) = (check, checked, problem);
                    }
                    info::Status200::Machine(machine) => {
                        (machine.release_check, machine.release_checked, machine.release_check_problem) = (check, checked, problem);
                    }
                }
            }
            // Keeper keeps the previous pack until startup is confirmed. Read
            // that decision anew, together with this generation's capabilities.
            if let Some(pack) = pack
                && let Ok((_, Some(working))) = kuvo_keeper::fleet::installed(&home)
                && kuvo_keeper::fleet::selected(&home).ok().flatten().as_ref() == Some(&pack)
            {
                use kuvo_protocol::routes::types::PostKuvoUpdateRetryStatus202 as Row;
                macro_rules! fields {
                    ($row:ident) => {
                        (&mut $row.running_release, &mut $row.starting_release, &mut $row.release_target,
                         &mut $row.release_step, &mut $row.release_fill, &mut $row.release_problem, &mut $row.rolled_back_to)
                    };
                }
                let (running, starting, target, step, fill, problem, restored) = match &mut info {
                    info::Status200::Mac(mac) => fields!(mac),
                    info::Status200::Machine(machine) => fields!(machine),
                };
                if working != pack {
                    *starting = Some(pack.version().to_owned());
                } else {
                    *running = Some(pack.version().to_owned());
                    // The same local progress as the here row. Never copy a peer announcement.
                    let view = updates.view();
                    let row = view.local_update_row();
                    if let Some(says) = row.and_then(|row| crate::updates::release_step(row, doing)) {
                        *step = Some(says.into());
                        (*target, *fill) = match row {
                            Some(Row::Object(row)) => (Some(row.target.clone()), row.fill.clone()),
                            Some(Row::Behind(row)) => (Some(row.target.clone()), None),
                            Some(Row::Updating(row)) => (Some(row.target.clone()), None),
                            _ => (None, None),
                        };
                    }
                    match row {
                        Some(Row::Cannot(row)) => {
                            *target = Some(row.target.clone());
                            *problem = Some(row.reason.clone());
                            if row.target_sha256.as_ref().is_some_and(|digest|
                                kuvo_keeper::update_status::trial_failure(&home, &row.target, digest).is_some())
                            {
                                restored.clone_from(running);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(RouteReply::json::<200>(engine_info(info, state, home.root())))
        }
    });
    let mut timing = LineTiming::default();
    if account_plans::is_rental(home) { timing.retention = std::time::Duration::from_secs(60); }
    stamp("routes registered");
    let dispatcher = routes.build(timing);
    #[cfg(debug_assertions)]
    if route_inventory {
        kuvo_store::files::write_atomic(
            &home.join("run/route-inventory.json"),
            &serde_json::to_vec(&dispatcher.route_inventory())?,
        )?;
    }
    agent_settings.attach(&dispatcher);
    work.attach_routes(&dispatcher);
    if let Some(browser_tools) = browser_tools {
        browser_tools.attach(&dispatcher);
    }
    // Its routes, bots and Marketplace are known: Kuvo's own tools answer from now on.
    tools.started();
    stamp("Connecting the routes to the peers");
    kuvo_keeper::note_startup(home, generation, "Connecting the routes to the peers");
    // What other computers follow of this one's conversations, answered while they keep it.
    let _conversation_follows = peers.relay_handle().and_then(|relay| {
        kuvo_peers::session_follow::serve(
            peers.reader(),
            relay,
            dispatcher.downgrade(),
            owners.clone(),
        )
    });
    // Projects put on this computer from your others, and this one's given to them.
    let _project_link = peers.relay_handle().and_then(|relay| {
        let source = Arc::new(kuvo_work::work::placements::Given(work.placements.clone()));
        let (link, answering) = kuvo_peers::project_link::Link::start(peers.reader(), relay, source)?;
        let looking = work.placements.attach(link.with_rentals(owners.clone()));
        files_engine.attach_file_source(Arc::new(work.placements.clone()));
        // (A key added, or one shared with every bot: those waiting for one try again.)
        let (mut keys, placements) = (vault.changes(), work.placements.clone());
        let keys = tokio::spawn(async move {
            while keys.changed().await.is_ok() {
                placements.keys_changed();
            }
        });
        // (Each session in a placement hears of its changes: its page's `project` is read again.)
        let feed = feed.clone();
        let told = tokio::spawn(work.placements.clone().tell_sessions(move |session, directory| {
            feed.emit_from("project.updated", serde_json::json!({"sessionID": session}), directory);
        }));
        Some((answering, looking, keys, told))
    });
    // A peer may still have our previous announcement. Once a move check
    // succeeds it can ask about disk space immediately, even during startup.
    // Have the project listener in place before accepting that check.
    if let (Some(carrying), Some(sessions)) = (carrying, move_sessions) {
        peers
            .bind_agent_moves(kuvo_peers::moves::AgentMoves {
                sessions,
                carrying,
                bots: kuvo_work::bots::move_port::port(home),
            })
            .await?;
    }
    // This releases the first announcement. A peer can send its first project
    // request as soon as it arrives, so subscribe to those requests first.
    peers.dispatch_with(dispatcher.clone()).await;
    work_queue.serve_archives(archives.clone(), dispatcher.clone());
    let archive_source = tokio::spawn({
        let peers = peers.clone();
        let dispatcher = dispatcher.clone();
        let mut sessions = sessions.clone();
        let mut setup = setup.handle();
        let mut moves = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        moves.set_targets(Vec::new(), vec![(home.join("run/moves"), false)]);
        async move {
            let mut previous = None;
            let mut published_to = Vec::new();
            let mut peer_changes = peers.reader();
            let mut zone = None;
            let mut first = true;
            let mut held = None;
            loop {
                let mut forced = first;
                if !first {
                    tokio::select! {
                        changed = sessions.changed() => if !changed { break },
                        changed = peer_changes.changed() => if changed.is_err() { break },
                        changed = setup.changed() => if !changed { break },
                        _ = moves.changed() => forced = true,
                    }
                }
                first = false;
                let view = peer_changes.view();
                let members = view
                    .roster
                    .members
                    .iter()
                    .map(|member| member.key)
                    .collect::<Vec<_>>();
                if members.is_empty() {
                    published_to.clear();
                    continue;
                }
                // What this computer tells others is archived must not arrive before its own
                // list has those conversations: a forwarded unarchive is checked against
                // ownership here, which reads that list.
                let catalog = sessions.catalog();
                if !local_list_published(catalog.revision(), view.local.list.as_ref()) {
                    continue;
                }
                let revised = sessions.archive_revision();
                let next_zone = setup.time_zone();
                let next_held = view.local.ownership.held.clone();
                if !forced
                    && revised == previous
                    && members == published_to
                    && zone == next_zone
                    && held.as_ref() == Some(&next_held)
                {
                    continue;
                }
                if let Some(copy) = archives.snapshot(dispatcher.clone()).await {
                    // Reading the page can advance the list meanwhile: send only once the
                    // list published to peers still covers it.
                    let catalog = sessions.catalog();
                    if !local_list_published(catalog.revision(), peer_changes.view().local.list.as_ref()) {
                        continue;
                    }
                    previous = revised;
                    published_to = members;
                    zone = next_zone;
                    held = Some(next_held);
                    peers.archives(copy).await;
                }
            }
        }
    });
    stamp("Starting the vault socket");
    kuvo_keeper::note_startup(home, generation, "Starting the vault socket");
    let vault_holder =
        match kuvo_services::vault::Holder::start(home, vault, dispatcher.clone()).await {
            Ok(holder) => Some(holder),
            Err(error) => {
                eprintln!("The vault's local socket couldn't listen: {error}");
                None
            }
        };
    // (From now on this Kuvo is in use: starting fresh in its place isn't offered any more.)
    #[cfg(target_os = "macos")]
    let came_up = match kuvo_store::home::Home::new(home.to_owned()).and_then(|home| kuvo_move::mac::fresh::came_up(&home)) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("kuvo-box: noting that a moved Kuvo came up: {error}");
            false
        }
    };
    println!("{}", json!({"url": format!("http://127.0.0.1:{port}")}));
    // (What it leaves behind for good goes only once that's noted.)
    #[cfg(target_os = "macos")]
    if authenticated_helper && came_up {
        let home = home.to_owned();
        tokio::task::spawn_blocking(move || {
            let settlement = || -> Result<(), Box<dyn std::error::Error>> {
                let account = kuvo_os::platform::Account::current()?.home;
                let home = kuvo_store::home::Home::new(home)?;
                kuvo_move::mac::settle_started(&home, &account)?;
                match kuvo_move::mac::retire_old_helper(&home, &account)? {
                    kuvo_move::mac::Old::None => {}
                    kuvo_move::mac::Old::Gone => println!("kuvo-box: the Kuvo Helper an earlier beta left was taken away."),
                    kuvo_move::mac::Old::Stays(why) => eprintln!("kuvo-box: the Kuvo Helper an earlier beta left stays: {why}."),
                }
                Ok(())
            };
            if let Err(error) = settlement() {
                eprintln!("kuvo-box: settling the Mac app move: {error}");
            }
        });
    }
    #[cfg(target_os = "macos")]
    {
        let home = home.to_owned();
        tokio::task::spawn_blocking(move || {
            let rest = || -> Result<(), Box<dyn std::error::Error>> {
                let account = kuvo_os::platform::Account::current()?;
                let profile = account.home_folder(kuvo_os::platform::Platform::Mac, &std::env::vars_os().collect())?;
                let home = kuvo_store::home::Home::new(home)?;
                kuvo_move::mac::put_back_the_rest(&home, &profile.canonicalize()?, &account.home.canonicalize()?)?;
                Ok(())
            };
            if let Err(error) = rest() {
                eprintln!("kuvo-box: putting back what a move changed: {error}");
            }
        });
    }
    let queue_waiting_source = work_queue.follow_waiting(peers.clone());
    let list_kept = sessions.clone();
    let _ = account_dispatcher.set(dispatcher.clone());
    let (signed_in, sign_ins) = tokio::sync::watch::channel(SignIns::default());
    let sign_in_source = tokio::spawn(follow_agent_sign_ins(
        bots.engine().clone(), agent_shutdown.clone(), accounts_told, dispatcher.clone(), signed_in,
    ));
    let (models_told, models) = tokio::sync::watch::channel(None);
    let models_source = tokio::spawn(models_told::follow(
        home.to_owned(), bots.engine().clone(), sessions.clone(), agent_shutdown.clone(), models_told,
    ));
    let (asked, asks) = tokio::sync::watch::channel(read_asked(home).await);
    let asked_source = tokio::spawn(follow_asked(home.to_owned(), asked));
    let session_source = tokio::spawn(publish_local_sessions(
        home.join("run"),
        peers.clone(),
        sessions,
        bots.clone(),
        wakes.changes(),
        sign_ins,
        models,
        asks,
        agent_background,
    ));
    let firing = wakes.start(bots);
    let finishing = setup.handle();
    if let Some(analytics) = &analytics {
        steps.push(("server", std::time::Instant::now()));
        let process_began = *crate::PROCESS_STARTED.get().unwrap_or(&began);
        analytics::started(analytics, &steps, began, process_began);
        if kuvo_telemetry::send::phase() == kuvo_telemetry::catalog::CrashPhase::Startup {
            kuvo_telemetry::send::set_phase(kuvo_telemetry::catalog::CrashPhase::Idle);
        }
    }
    stamp("Serving local health requests");
    kuvo_keeper::note_startup(home, generation, "Serving local health requests");
    kuvo_keeper::note_serving(home, generation);
    let queue_stop = tokio_util::sync::CancellationToken::new();
    let queue_load = work_queue.load(queue_stop.clone());
    let attachments_swept = tokio::spawn(async move {
        if let Err(error) = attachments_engine.reconcile_attachments().await {
            eprintln!("Kuvo could not reconcile conversation attachments: {error}");
        }
    });
    let search_copies = tokio::spawn(search.follow(search_words_engine.clone(), peers, account_plans::is_rental(home)));
    let search_words = tokio::spawn({
        let engine = search_words_engine;
        async move { engine.keep_search_words().await }
    });
    let result = resident
        .serve(dispatcher, Arc::new(devices), async {
            tokio::select! {
                () = &mut shutdown => {},
                () = finishing.wait_for_local_wipe() => {},
                () = &mut helper => {},
            }
        })
        .await;
    if let Some(tray) = tray { tray.abort(); }
    queue_stop.cancel();
    // (What it didn't sweep yet is swept at the next start.)
    attachments_swept.abort();
    search_words.abort();
    search_copies.abort();
    // (The list is kept every few seconds as it changes: kept as it is now, for the next start.)
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), list_kept.flush()).await;
    if let Some(analytics) = &analytics {
        analytics::finish(analytics, home).await;
    }
    analytics_follow.inspect(tokio::task::JoinHandle::abort);
    let next_resident_coming = kuvo_keeper::next_resident_coming(home);
    if let Some((runs, runtime)) = agent_handover {
        // Making way for the next resident, its coding agents go on for it to take up; stopping
        // for good (turned off, paused, or with no keeper to start another), they stop with it.
        if next_resident_coming {
            agents::hand_over(home, &runs, &runtime).await;
        } else if let Err(error) = runtime.holders().stop_all().await {
            eprintln!("Kuvo could not stop the coding agents: {error}");
        }
    }
    // (OpenCode's server goes on for the next resident, as the agents' holders do; stopping for
    // good, it stops with it, and nothing of it is left for one.)
    if let Some(server) = &opencode
        && !next_resident_coming
    {
        server.end().await;
    }
    kuvo_keeper::spent_next_resident(home);
    tools.shutdown().await;
    browser_task.stop().await;
    browser_downloads.abort();
    let _ = browser_downloads.await;
    browser_install.stop().await;
    if let Some(agents) = agent_shutdown {
        match tokio::time::timeout(
            std::time::Duration::from_secs(2),
            agents.prepare_replacement(),
        )
        .await
        {
            // (Stopping for good, the agents were just ended: there's nothing to keep of them.)
            Ok(failures) if next_resident_coming => {
                for (provider, error) in failures {
                    eprintln!("Kuvo could not checkpoint {provider}: {error}");
                }
            }
            Ok(_) => {}
            Err(_) => {
                eprintln!("Kuvo timed out checkpointing the coding agents.");
                // (OpenCode's server goes on for the next resident all the same once its turns'
                // notes are left, which comes before anything that can be slow; not left, it's
                // stopped, never leaving its turns running unseen.)
                if let Some(server) = &opencode {
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server.make_way()).await;
                }
            }
        }
    }
    if let Some(task) = rental_lease { task.abort(); }
    firing.stop().await;
    bots_settled.abort();
    primary_bot_made.abort();
    primary_checklist.abort();
    models_followed.abort();
    whys_followed.abort();
    bots_arriving.abort();
    bots_retold.abort();
    bots_held.inspect(tokio::task::JoinHandle::abort);
    approvals_kept.abort();
    insights_watch.abort();
    insights_kept.abort();
    usage_projects.abort();
    leftovers.abort();
    native_usage_watch.abort();
    if let Some(watch) = usage_sign_ins {
        watch.abort();
    }
    engine_usage_watch.abort();
    for task in engine_turns {
        task.abort();
    }
    if let Some(task) = cursor_watch {
        task.abort();
    }
    if let Some(task) = price_watch {
        task.abort();
    }
    at_computer.abort();
    if let Some(task) = limits_peers {
        task.abort();
    }
    if let Some(task) = history_peers {
        task.abort();
    }
    work_watch.abort();
    work_rows.inspect(tokio::task::JoinHandle::abort);
    if let Some(kept_awake) = kept_awake {
        kept_awake.abort();
    }
    backup_sweep.abort();
    if let Some(updates) = updates {
        updates.stop().await;
    }
    #[cfg(target_os = "macos")]
    if let Some(watch) = helper_watch {
        watch.abort();
        let _ = watch.await;
    }
    peer_waiting_source.abort();
    let _ = peer_waiting_source.await;
    session_prs.abort();
    session_source.abort();
    sign_in_source.abort();
    models_source.abort();
    asked_source.abort();
    queue_waiting_source.abort();
    let _ = queue_waiting_source.await;
    auto_archive.abort();
    let _ = auto_archive.await;
    setup_choices.abort();
    let _ = setup_choices.await;
    archive_source.abort();
    let _ = archive_source.await;
    if let Some(owner_requests) = owner_requests {
        owner_requests.abort();
        let _ = owner_requests.await;
    }
    read_marks.abort();
    let _ = read_marks.await;
    if let Some(memory_reads) = memory_reads {
        memory_reads.abort();
        let _ = memory_reads.await;
    }
    if let Some(holder) = vault_holder {
        holder.shutdown().await;
    }
    if let Ok(library_artifacts) = Arc::try_unwrap(library_artifacts) {
        library_artifacts.stop().await;
    }
    skills.stop();
    resident_marketplace.stop().await;
    let _ = session_source.await;
    // The opener may still be reading or publishing a migration it already
    // began. Keep the home lock until it finishes, but never delay the held
    // agents' handover while waiting for the queue.
    drop(work_queue);
    let _ = queue_load.await;
    drop(setup);
    // (Last, as no mail is taken after it.)
    if let Some(relay) = relay_numbers {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), relay.keep_numbers()).await;
    }
    result?;
    Ok(())
}

/// A resident another has replaced (one still running after its lock was lost) stops at once,
/// without the writes of an ordinary stop. Its store writes are already refused; this ends the
/// rest of it too.
fn stop_when_replaced() {
    let Some(epoch) = kuvo_store::fence::claimed_path() else {
        return;
    };
    tokio::spawn(async move {
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_files(vec![epoch]);
        let mut beat = std::time::Instant::now();
        loop {
            if kuvo_store::fence::superseded() {
                eprintln!("kuvo-box: a newer box took over this computer; this one stops.");
                analytics::replaced().await;
                std::process::exit(0);
            }
            // The run's uptime, kept now and then while sharing is on (never while it's off).
            if beat.elapsed() >= std::time::Duration::from_secs(300)
                && let Some(analytics) = kuvo_telemetry::send::current().filter(|analytics| analytics.status().sending)
            {
                beat = std::time::Instant::now();
                let uptime_s = crate::PROCESS_STARTED.get().map_or(0, |start| start.elapsed().as_secs());
                let analytics = analytics.clone();
                if let Err(error) = tokio::task::spawn_blocking(move || analytics.heartbeat(uptime_s)).await {
                    eprintln!("analytics: heartbeat task: {error}");
                }
            }
            // (The watch is the prompt way; the poll covers a file system that can't be watched.)
            tokio::select! {
                () = files.changed() => {},
                () = tokio::time::sleep(std::time::Duration::from_secs(5)) => {},
            }
        }
    });
}

/// Once on a computer, before anything lists projects: the projects sessions' starts once added
/// for folders that are gone are taken off (their sessions stay, as chats).
async fn tidy_projects(home: &Path) {
    let home = home.to_owned();
    match tokio::task::spawn_blocking(move || kuvo_services::git::tidy_once(&home)).await {
        Ok(Ok(Some(tidied))) if !tidied.removed.is_empty() || !tidied.kept.is_empty() => {
            eprintln!(
                "kuvo-box: projects added by sessions' starts: took off {} whose folders are gone ({}), kept {} ({})",
                tidied.removed.len(),
                tidied.removed.join(", "),
                tidied.kept.len(),
                tidied.kept.join(", ")
            );
        }
        Ok(Ok(_)) => {}
        Ok(Err(error)) => eprintln!("kuvo-box: tidying the project list: {error}"),
        Err(error) => eprintln!("kuvo-box: tidying the project list: {error}"),
    }
}

/// Before anything lists projects: each has an ID of its own.
async fn give_projects_ids(home: &Path) {
    let home = home.to_owned();
    match tokio::task::spawn_blocking(move || kuvo_services::git::give_ids(&home)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("kuvo-box: giving projects their IDs: {error}"),
        Err(error) => eprintln!("kuvo-box: giving projects their IDs: {error}"),
    }
}

async fn publish_peer_waiting(
    mut peers: kuvo_peers::setup_lists::Reader,
    waiting: tokio::sync::watch::Sender<Arc<Vec<kuvo_engine::PeerWaiting>>>,
) {
    loop {
        let now = peers.now();
        let view = peers.view();
        let current = view.peer_waiting(now);
        let expiry = view.next_peer_waiting_change(now);
        waiting.send_if_modified(|last| {
            if **last == current {
                return false;
            }
            *last = Arc::new(current);
            true
        });
        tokio::select! {
            changed = peers.changed() => if changed.is_err() { break; },
            _ = async {
                match expiry {
                    Some(at) => timer_fires::sleep(Timer::PeerWaiting, std::time::Duration::from_millis(at.saturating_sub(now).max(1) as u64)).await,
                    None => std::future::pending().await,
                }
            } => {},
            _ = waiting.closed() => break,
        }
    }
}

/// This computer's bots' activity, as the setup's lists carry it, and when the first may change
/// state with nothing else changing (ms).
fn bot_activity(
    bots: &kuvo_work::bots::Bots,
) -> (
    Option<std::collections::BTreeMap<String, kuvo_peers::lists::BotActivity>>,
    Option<i64>,
) {
    let (told, turns) = bots.peer_activity();
    let told = serde_json::to_value(told)
        .and_then(serde_json::from_value)
        .ok();
    (told, turns)
}

/// A readiness fact for the welcome bot, from the actual account status, not a
/// model list that may not have been queried yet. OpenCode's sign-ins are its providers'.
async fn has_signed_in_agent(
    engine: &Engine,
    accounts: Option<&kuvo_agents::resident::ResidentAgents>,
) -> Option<bool> {
    let mut known = false;
    if let Some(accounts) = accounts {
        let roster = accounts.roster();
        let statuses = futures_util::future::join_all(roster.all().iter()
            .filter(|entry| entry.account.kind.in_accounts())
            .map(|entry| entry.status(false))).await;
        known = !statuses.is_empty() && statuses.iter().all(|result| result.as_ref().is_ok_and(|status| !status.unchecked));
        if statuses.into_iter().any(|status| status.is_ok_and(|status| {
            status.installed && status.signed_in && !status.unchecked && !status.ended
        })) {
            return Some(true);
        }
    }
    match engine.checked_provider_sign_in().await {
        Some(true) => Some(true),
        Some(false) if known => Some(false),
        _ => None,
    }
}

/// What the setup is told of this computer's sign-ins: whether a coding agent has one, and its
/// Accounts' rows. None until read.
#[derive(Clone, Default, PartialEq)]
struct SignIns {
    any: Option<bool>,
    accounts: Option<Arc<kuvo_peers::lists::accounts::Accounts>>,
}

/// Account probes run on their own task, never holding up the session and bot lists.
async fn follow_agent_sign_ins(
    engine: Engine,
    accounts: Option<kuvo_agents::resident::ResidentAgents>,
    told: kuvo_work::accounts::SignIn,
    dispatcher: kuvo_server::Dispatcher,
    signed_in: tokio::sync::watch::Sender<SignIns>,
) {
    let feed = accounts.as_ref().map(|accounts| accounts.feed().subscribe());
    let renewals = async {
        if let Some(accounts) = &accounts {
            let mut changed = accounts.feed().account_changes();
            while changed.changed().await.is_ok() {
                engine.sign_ins_read();
            }
        }
        std::future::pending::<()>().await
    };
    let files = engine.sign_in_files(told.github_file().into_iter().collect()).await;
    let (due, mut again) = tokio::sync::watch::channel(());
    let read = async {
        loop {
            let any = has_signed_in_agent(&engine, accounts.as_ref()).await;
            engine.sign_ins_read();
            let read = told.told(dispatcher.clone()).await.map(Arc::new);
            signed_in.send_if_modified(|prior| {
                // (Agents that couldn't be read just now: as they were.)
                let observed = SignIns { any, accounts: read.or_else(|| prior.accounts.clone()) };
                if *prior == observed { false } else { *prior = observed; true }
            });
            if again.changed().await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = signed_in.closed() => {}
        () = renewals => {}
        () = sign_ins::tell_changes(files, feed, told.github_changes(), due) => {}
        () = read => {}
    }
}

/// What agents asked here this week, as your other computers are told it.
async fn read_asked(home: &Path) -> Option<Arc<kuvo_peers::lists::asked::Week>> {
    let home = home.to_owned();
    let read = tokio::task::spawn_blocking(move || kuvo_store::asked::counted(&home, jiff::Zoned::now().date())).await.ok()?;
    Some(Arc::new(match read {
        Ok(asked) => kuvo_peers::lists::asked::Week { asked, unread: false },
        Err(error) => {
            eprintln!("Kuvo could not read what agents asked: {error}");
            kuvo_peers::lists::asked::Week { unread: true, ..Default::default() }
        }
    }))
}

/// How long after an ask is counted your other computers are told: those of one moment go together.
const ASKED_SETTLES: std::time::Duration = std::time::Duration::from_secs(5);

async fn follow_asked(home: std::path::PathBuf, asked: tokio::sync::watch::Sender<Option<Arc<kuvo_peers::lists::asked::Week>>>) {
    let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
    files.set_files(vec![home.join(kuvo_store::asked::FILE)]);
    loop {
        tokio::select! {
            () = asked.closed() => return,
            _ = files.changed() => {}
        }
        timer_fires::sleep(Timer::AskedTold, ASKED_SETTLES).await;
        let read = read_asked(&home).await;
        asked.send_if_modified(|prior| if *prior == read { false } else { *prior = read; true });
    }
}

/// Whether the session list handed to peers is the one the engine has now. Published archive
/// menus wait for it, because a forwarded action checks ownership against that list.
fn local_list_published(
    revision: Option<Revision<'_>>,
    list: Option<&LocalList>,
) -> bool {
    let (Some(revision), Some(list)) = (revision, list) else {
        return false;
    };
    list.epoch == revision.epoch && list.seq == revision.seq
}

/// How long after the setup's view changes this computer's bots are read again: what arrives
/// together is read once.
const BOTS_TOLD_SETTLES: std::time::Duration = std::time::Duration::from_millis(250);

/// This computer's sessions and bots, handed to the setup's lists as they change. A bot's state
/// counts its sessions here and on your other computers, as the setup has them: it's read again
/// whenever what it's read from changes, or a computer goes quiet, or its next wake-up nears, and
/// handed over when it changed, so every computer's bot list follows it live whether or not its
/// conversation is open anywhere.
async fn publish_local_sessions(
    run: std::path::PathBuf,
    peers: Arc<ResidentPeers>,
    mut sessions: kuvo_engine::LocalSessions,
    bots: kuvo_work::bots::Bots,
    mut wakes: tokio::sync::watch::Receiver<u64>,
    mut sign_ins: tokio::sync::watch::Receiver<SignIns>,
    mut models: tokio::sync::watch::Receiver<models_told::Told>,
    mut asks: tokio::sync::watch::Receiver<Option<Arc<kuvo_peers::lists::asked::Week>>>,
    background: kuvo_agents::background::Background,
) {
    let mut commands = background.changes();
    let mut refresh_commands = true;
    let mut expires = None;
    let mut views = peers.reader();
    let mut bot_changes = bots.changes();
    // Whether this computer's own list may have changed; what its bots were last read from; when
    // they're read again after the view changed; when their states may change by themselves.
    let mut list_changed = true;
    let mut read_from: Option<kuvo_peers::activity::ActivityRead> = None;
    let mut settle: Option<tokio::time::Instant> = None;
    let mut due: Option<tokio::time::Instant> = None;
    let mut wakes_open = true;
    // (The list as last handed over: followed again, only its changed rows are read, #5263.)
    let mut followed: Option<kuvo_peers::lists::LocalList> = None;
    loop {
        let mut handed = false;
        if list_changed || refresh_commands {
            refresh_commands = false;
            commands.borrow_and_update();
            let catalog = sessions.catalog();
            let at = kuvo_store::now_ms_u64();
            let waits = background.command_waits(at);
            expires = waits.values().min().map(|until|
                tokio::time::Instant::now() + std::time::Duration::from_millis(until.saturating_sub(at)));
            let waiting = waits.into_keys().filter(|id| {
                catalog.row(id).is_some_and(|row| {
                    row.turn() != Some(true) && !row.failed() && row.fact("line").is_some()
                        && row.work().is_none_or(|work| !matches!(work["outcome"].as_str(), Some("failed" | "interrupted")))
                })
            }).collect();
            let changed = list_changed || followed.as_ref().is_some_and(|list| list.command_waits != waiting);
            list_changed = false;
            if changed && let Some(mut list) = kuvo_peers::lists::LocalList::follow(followed.as_ref(), &catalog) {
                list.command_waits = waiting;
                followed = Some(list.clone());
                let (run, listed) = (run.clone(), bots.clone());
                let known = sign_ins.borrow_and_update().clone();
                let offered = models.borrow_and_update().clone();
                let asked = asks.borrow_and_update().clone();
                if let Ok(local) = tokio::task::spawn_blocking(move || {
                    let mut local = Local::load_with_list(&run, Some(list));
                    local.bots = bot_activity(&listed).0;
                    local.agent_signed_in = known.any;
                    local.accounts = known.accounts;
                    local.models = offered;
                    local.asked = asked;
                    local
                })
                .await
                {
                    peers.local(local).await;
                    handed = true;
                }
            }
        }
        let at = tokio::time::Instant::now();
        let settled = settle.is_some_and(|settle| settle <= at);
        let turned = due.is_some_and(|due| due <= at);
        if settled {
            settle = None;
        }
        if turned {
            due = None;
        }
        // (What a bot's sessions ask and do is read from the lists as the setup has them, this
        // computer's own just handed over among them: read again now, so a bot is never told a
        // change behind. Its own hand-over is in the view it reads next: then its bots are as
        // handed, and it rests.)
        let view = views.view();
        let differs = read_from.as_ref().is_none_or(|before| !before.same(&view));
        if view.local.list.is_some() && (handed || turned || (settled && differs)) {
            settle = None;
            let listed = bots.clone();
            let (now, turns) = tokio::task::spawn_blocking(move || bot_activity(&listed))
                .await
                .unwrap_or_default();
            let quiet = view
                .next_activity_change(views.now())
                .map(|quiet| quiet.saturating_sub(views.now()));
            let turns =
                turns.map(|turns| turns.saturating_sub(kuvo_store::now_ms()));
            due = [quiet, turns].into_iter().flatten().min().map(|after| {
                tokio::time::Instant::now() + std::time::Duration::from_millis(after.max(1) as u64)
            });
            read_from = Some(view.activity_read());
            // Compare local metadata too: names (and the look/job) are omitted from peer lists.
            if now != view.local.bots {
                let mut local = (*view.local).clone();
                local.bots = now;
                peers.local(local).await;
            }
        }
        drop(view);
        tokio::select! {
            changed = sessions.changed() => if changed { list_changed = true } else { break },
            changed = commands.changed() => if changed.is_ok() { refresh_commands = true } else { break },
            () = async { match expires {
                Some(at) => timer_fires::sleep_until(Timer::BotsTold, at).await,
                None => std::future::pending().await,
            } } => refresh_commands = true,
            changed = bot_changes.changed() => if changed.is_ok() { list_changed = true } else { break },
            changed = wakes.changed(), if wakes_open => {
                if changed.is_ok() { list_changed = true } else { wakes_open = false }
            }
            changed = sign_ins.changed() => if changed.is_ok() { list_changed = true } else { break },
            changed = models.changed() => if changed.is_ok() { list_changed = true } else { break },
            changed = asks.changed() => if changed.is_ok() { list_changed = true } else { break },
            changed = views.changed(), if settle.is_none() => {
                if changed.is_err() { break }
                settle = Some(tokio::time::Instant::now() + BOTS_TOLD_SETTLES);
            }
            () = async { match settle {
                Some(at) => timer_fires::sleep_until(Timer::BotsTold, at).await,
                None => std::future::pending().await,
            } } => {}
            () = async { match due {
                Some(at) => timer_fires::sleep_until(Timer::BotsTold, at).await,
                None => std::future::pending().await,
            } } => {}
        }
    }
}

fn info(
    home: &Path,
    name: &str,
    kind: ComputerKind,
    features: &[&str],
    generation: String,
) -> Result<info::Status200, Box<dyn std::error::Error>> {
    let chats = home.join("chats");
    fs::create_dir_all(&chats)?;
    let is_mac = kind == ComputerKind::Mac;
    let mut answer = json!({
        "kind": if is_mac { "mac" } else { "machine" },
        "serverGeneration": generation,
        "serverBuild": VERSION,
        "name": name,
        "features": features,
        "compatibility": compatibility(features),
        "agents": false,
        "started": null,
        "engineState": "idle",
        "chats": chats.to_string_lossy(),
        // (Its own app's first run names it, and says how its Kuvo starts, #5629.)
        "thisComputer": this_computer::words(is_mac, kuvo_os::platform::ON_WINDOWS),
        // (What a client draws before this box can answer: a message on its way, and an answer to
        // an ask that never reached it, said before why.)
        "sendingOffer": kuvo_engine::sending_offer(),
        "answerFailed": "The answer didn’t go",
    });
    if is_mac {
        answer["app"] = json!("");
        answer["engine"] = json!("");
        answer["integrations"] = json!({});
    } else {
        let resident = json!({"running": VERSION, "current": VERSION, "behind": false});
        answer["bridge"] = json!(VERSION);
        answer["engine"] = json!(null);
        answer["running"] = json!(false);
        answer["stopped"] = json!(false);
        answer["pieces"] = json!({
            "link": resident,
            "agents": {"running": null, "current": VERSION, "behind": false, "renewal": null, "waits": null},
            "engine": {"running": null, "current": opencode_current_version(home), "behind": false},
        });
    }
    Ok(serde_json::from_value(answer)?)
}

fn opencode_current_version(home: &std::path::Path) -> Option<String> {
    let definition = kuvo_agents::program_updates::opencode_definition(home)?;
    kuvo_agents::program_updates::kept_installed_version(&definition.executable, &home.join("run/agents/program-cache"))
}

fn engine_info(mut info: info::Status200, state: State, home: &std::path::Path) -> info::Status200 {
    let (state, version, started) = match state {
        State::Idle => (EngineState::Idle, None, None),
        State::Starting => (EngineState::Starting, None, None),
        State::Running { version, started } => (EngineState::Running, version, started),
        State::Stopped => (EngineState::Stopped, None, None),
    };
    let started = started
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|time| serde_json::Number::from_f64(time.as_secs_f64()))
        .map_or(Nullable::Null(Null), Nullable::Value);
    match &mut info {
        info::Status200::Mac(mac) => {
            mac.engine_state = Some(state);
            mac.engine = version.unwrap_or_default();
            mac.started = started;
        }
        info::Status200::Machine(machine) => {
            machine.engine_state = Some(state);
            machine.running = state == EngineState::Running;
            machine.stopped = state == EngineState::Stopped;
            machine.started = started;
            machine.engine = version.map_or(Nullable::Null(Null), Nullable::Value);
            if let Some(pieces) = &mut machine.pieces {
                pieces.engine.running = machine.engine.clone();
                pieces.engine.current = opencode_current_version(home).map_or(Nullable::Null(Null), Nullable::Value);
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_menus_wait_until_the_published_session_list_is_current() {
        let list = |epoch: &str, seq: u64| LocalList {
            epoch: epoch.into(),
            seq,
            ..LocalList::default()
        };
        let revision = |epoch: &'static str, seq: u64| Revision { epoch, seq, floor: 0 };
        assert!(!local_list_published(None, None));
        assert!(!local_list_published(Some(revision("one", 4)), None));
        assert!(!local_list_published(None, Some(&list("one", 4))));
        assert!(!local_list_published(Some(revision("one", 4)), Some(&list("one", 3))));
        assert!(!local_list_published(Some(revision("one", 4)), Some(&list("old", 4))));
        assert!(local_list_published(Some(revision("one", 4)), Some(&list("one", 4))));
    }
}
