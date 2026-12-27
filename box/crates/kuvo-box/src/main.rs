#[macro_use]
extern crate kuvo_log;

#[cfg(any(target_os = "linux", windows))]
mod install_fresh;
mod install_checks;
#[cfg(target_os = "linux")]
mod install_app;
#[cfg(target_os = "linux")]
mod linux_system;
#[cfg(target_os = "linux")]
mod uninstall_linux;
#[cfg(target_os = "macos")]
mod install_media;
#[cfg(target_os = "macos")]
mod mac_wipe;
mod removing;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod install_released;
mod bot_setup;
mod command;
#[cfg(target_os = "linux")]
mod memory;
mod model_stars;
mod released_settings;
mod serve;
#[cfg(target_os = "macos")]
mod app_deleted;
mod box_app;
mod box_at_work;
mod session_ownership;
mod setup_search;
#[cfg(target_os = "macos")]
mod sign_ins;
mod updates;
#[cfg(windows)]
mod uninstall_windows;
mod vault_asks;

use std::{env, io, path::PathBuf, process::ExitCode};

use kuvo_os::platform::{Account, Platform};
use kuvo_server::ssh;
#[cfg(unix)]
use command::BeforeRust;
use command::{AtHome, Command, Refusal, Rehome};
use kuvo_store::home::Home;

pub(crate) static PROCESS_STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: memory::Allocator = memory::Allocator;

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    memory::keep_little();
    kuvo_keeper::build_stamp::retain();
    let _ = PROCESS_STARTED.set(std::time::Instant::now());
    kuvo_os::process::raise_open_files();
    // SAFETY: nothing has started a thread or opened a database yet.
    if let Err(error) = unsafe { kuvo_store::sqlite::stop_counting_memory() } {
        eprintln!("kuvo-box: SQLite goes on counting its memory: {error}");
    }
    match run() {
        Ok(status) => status,
        Err(error) => {
            eprintln!("kuvo-box: {error}");
            ExitCode::FAILURE
        }
    }
}

type Outcome = Result<ExitCode, Box<dyn std::error::Error>>;

fn run() -> Outcome {
    let mut args: Vec<_> = env::args_os().skip(1).collect();
    let wakes_home = kuvo_agents::opencode::from_agents::started_as_wake();
    if wakes_home.is_some() {
        args.insert(0, "wake".into());
    }
    let command = match Command::parse(&args) {
        Ok(command) => command,
        Err(Refusal::Usage(usage)) => {
            eprintln!("{usage}");
            return Ok(ExitCode::from(2));
        }
        Err(Refusal::Plain(message)) => return Err(message.into()),
    };
    let stays = matches!(command, Command::AtHome(AtHome::Serve { .. } | AtHome::Keep(_)));
    if stays {
        kuvo_os::process::run_at_ordinary_priority();
    }
    let _release = if command.leases_release() {
        env::var_os("KUVO_HOME")
            .filter(|home| std::path::Path::new(home).is_absolute())
            .map(|home| kuvo_keeper::lease_running_release(std::path::Path::new(&home)))
            .transpose()?
            .flatten()
    } else {
        None
    };
    let status = answered(command, wakes_home)?;
    // (What the ones that stay print is only for their log.)
    if !stays && kuvo_log::answer_lost() {
        return Err("What this command answers couldn't be written.".into());
    }
    Ok(status)
}

fn answered(command: Command<'_>, wakes_home: Option<PathBuf>) -> Outcome {
    match command {
        Command::AtHome(command) => at_home(command),
        #[cfg(all(windows, feature = "agent-runtime-fixture"))]
        Command::FixtureWrite(relative) => fixture_write(relative),
        Command::Hold(args) => {
            kuvo_agents::hold::run(args)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Mcp => {
            let relay = kuvo_agents::tool_forwarder::Relay::from_env()?;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(kuvo_agents::tool_forwarder::forward(
                    relay,
                    tokio::io::BufReader::new(tokio::io::stdin()),
                    tokio::io::stdout(),
                ))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::SshKnownHosts(args) => {
            let path = named_home()?.root().join("ssh/known_hosts");
            match std::fs::File::open(path) {
                Ok(mut file) => {
                    io::copy(&mut file, &mut io::stdout().lock())?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            if let Some((program, args)) = args.split_first() {
                // OpenSSH invokes this command directly, with its own config's
                // tokens expanded. Keep the user's lookup and its failure status.
                let status = std::process::Command::new(program).args(args).status()?;
                return Ok(ExitCode::from(status.code().and_then(|code| u8::try_from(code).ok()).unwrap_or(1)));
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::AgentsOpenCode(args) => Ok(kuvo_agents::opencode::from_agents::run(args)),
        Command::Wake(args) => {
            use kuvo_work::wakes::command;
            let home = match wakes_home {
                Some(home) => home,
                None => command_home()?.root().to_owned(),
            };
            let words: Vec<_> = args.iter().map(|word| word.to_string_lossy().into_owned()).collect();
            let session = env::var("OPENCODE_SESSION_ID").ok();
            let waiting = || eprintln!("Waiting for Kuvo on this computer to answer…");
            let (status, said) = runtime()?.block_on(command::ask(&home, &words, session.as_deref(), command::WAIT, waiting));
            if status == 0 { println!("{said}") } else { eprintln!("{said}") }
            Ok(ExitCode::from(status))
        }
        Command::Bun(args) => {
            let home = named_home()?;
            let environment = env::vars_os().collect();
            let bun = tokio::runtime::Builder::new_current_thread().enable_all().build()?
                .block_on(kuvo_agents::cursor::bun::ensure(home.root(), &environment))?;
            let cache = home.root().join("cache/bun");
            kuvo_store::files::create_private_dirs(&cache)?;
            let status = std::process::Command::new(bun.executable()).args(args)
                .env("BUN_INSTALL", &cache)
                .env("BUN_INSTALL_CACHE_DIR", cache.join("install"))
                .env("BUN_RUNTIME_TRANSPILER_CACHE_PATH", cache.join("transpiler"))
                .status()?;
            Ok(ExitCode::from(status.code().and_then(|code| u8::try_from(code).ok()).unwrap_or(1)))
        }
        Command::Update(args) => Ok(kuvo_keeper::prepare_command::run(args)?),
        #[cfg(target_os = "macos")]
        Command::HelperHandOver => {
            kuvo_keeper::mac_helper::run_handover(&named_home()?)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(target_os = "macos")]
        Command::Helper(args) => Ok(ExitCode::from(kuvo_keeper::mac_helper::command(
            &named_home()?,
            args,
        )?)),
        #[cfg(unix)]
        Command::PreserveBeforeRust(step) => {
            let home = named_home()?;
            match step {
                BeforeRust::Check => kuvo_setup::backup::ready_for_rust(&home)?,
                BeforeRust::Prepare => {
                    // Only a scratch home takes a test's free space.
                    let free = kuvo_keeper::prepare_command::is_scratch(&home)
                        .unwrap_or(false)
                        .then(|| std::env::var("KUVO_TEST_DISK_FREE").ok()?.parse().ok())
                        .flatten();
                    kuvo_setup::backup::Backups::new(home).prepare_before_rust_within(free)?
                }
                BeforeRust::Copy => {
                    kuvo_setup::backup::Backups::new(home).preserve_before_rust()?;
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Labels(args) => kuvo_work::label_restore::run(args),
        Command::Selftest => {
            if kuvo_store::sqlite::counts_memory()? {
                return Err("SQLite counts its memory: something used it before main turned that off".into());
            }
            println!("ok");
            Ok(ExitCode::SUCCESS)
        }
        Command::Rehome { root, action } => rehome(root, action),
        Command::Here { root } => here(root),
        Command::InstallStatus { root, app, media } => install_status(root, app, media),
        Command::Restart { root } => restart(root),
        #[cfg(target_os = "macos")]
        Command::InstallMedia {
            source,
            root,
            bundle,
            asked,
        } => Ok(install_media::run(source, root, bundle, asked)),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Command::InstallReleased {
            source,
            identity,
            hold,
        } => Ok(install_released::run(source, identity, hold)),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Command::InstallReleasedMember { identity } => Ok(install_released::member(identity)),
        #[cfg(target_os = "linux")]
        Command::InstallApp { release, older } => Ok(install_app::run(release, older)),
        #[cfg(target_os = "linux")]
        Command::UninstallLinux(choice) => Ok(uninstall_linux::run(choice)),
        #[cfg(target_os = "macos")]
        Command::RemovalEnded(choice) => Ok(removing::ended(choice)),
        #[cfg(windows)]
        Command::UninstallWindows { asked, name } => Ok(uninstall_windows::run(asked, name)),
        #[cfg(windows)]
        Command::RemoveApp => removing::app_alone(),
        #[cfg(any(target_os = "linux", windows))]
        Command::InstallFresh { verb, source, name } => {
            Ok(install_fresh::run(verb, source, name))
        }
    }
}

/// Puts the selected release's files right, from what's kept here or the release feed.
fn repair(home: &Home) -> io::Result<serde_json::Value> {
    // Only a scratch home takes a test's key and feed.
    let scratch = kuvo_keeper::prepare_command::is_scratch(home).unwrap_or(false);
    let test = |name| std::env::var(name).ok().filter(|_| scratch);
    let key = test("KUVO_TEST_RELEASE_KEY");
    let key = kuvo_keeper::manifest::update_keys(key.as_deref());
    // Each release's own files are under download/v<version>/: on GitHub, or under a
    // test's stand-in for its releases, read first as the keeper does.
    let feed = match (test("KUVO_TEST_RELEASES"), test("KUVO_TEST_RELEASE_FEED")) {
        (Some(releases), _) => format!("{}/download", releases.trim_end_matches('/')),
        (None, Some(feed)) => feed,
        (None, None) => format!("{}/download", kuvo_keeper::updater::RELEASES),
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(kuvo_keeper::staging::repair_with_fetch(home, &key, &feed))
}

/// The home `KUVO_HOME` names, as it is.
fn named_home() -> io::Result<Home> {
    Home::new(PathBuf::from(
        env::var_os("KUVO_HOME").ok_or_else(|| io::Error::other("Expected KUVO_HOME"))?,
    ))
}

#[cfg(all(windows, feature = "agent-runtime-fixture"))]
fn fixture_write(relative: &std::ffi::OsStr) -> Outcome {
    use std::{
        io::Read,
        path::{Component, Path},
    };
    let root =
        PathBuf::from(env::var_os("KUVO_HOME").ok_or("Expected fixture home")?).canonicalize()?;
    let temporary = PathBuf::from(env::var_os("TEMP").ok_or("Expected fixture temporary folder")?)
        .canonicalize()?;
    let relative = Path::new(relative);
    if root == temporary
        || root.parent().is_none()
        || root.parent() != temporary.parent()
        || relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("Expected a file in a scratch fixture home.".into());
    }
    let target = root.join(relative);
    if !target
        .parent()
        .ok_or("Expected a file")?
        .canonicalize()?
        .starts_with(&root)
    {
        return Err("Expected a file in a scratch fixture home.".into());
    }
    let mut bytes = Vec::new();
    io::stdin().read_to_end(&mut bytes)?;
    kuvo_store::files::write_atomic(&target, &bytes)?;
    Ok(ExitCode::SUCCESS)
}

/// The Kuvo home a command works on: on Windows the account's, elsewhere `KUVO_HOME`.
fn command_home() -> Result<Home, Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        let account = Account::current()?;
        let mut environment: kuvo_os::platform::Environment = env::vars_os().collect();
        // The system profile and SID belong to the token, not an environment override.
        environment.retain(|key, _| !key.eq_ignore_ascii_case("USERPROFILE"));
        Ok(Home::resolve(&account, Platform::Windows, &environment)?)
    }
    #[cfg(not(windows))]
    {
        let home = env::var_os("KUVO_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| io::Error::other("KUVO_HOME must name an absolute scratch path"))?;
        Ok(Home::new(home)?)
    }
}

/// On Windows the home is kept private to the account; `create` makes it when it's missing.
fn keep_private(_home: &Home, _create: bool) -> io::Result<()> {
    #[cfg(windows)]
    kuvo_os::windows::private_home(_home.root(), _create)?;
    Ok(())
}

fn at_home(command: AtHome<'_>) -> Outcome {
    let home = command_home()?;
    if matches!(command, AtHome::Keep(kuvo_keeper::Command::Rescue))
        && !kuvo_keeper::rescue::allowed(&home)
    {
        return Ok(ExitCode::SUCCESS);
    }
    // Commands that still change this home directly, outside the resident.
    // The keeper, its probe and administrative stop and repair must still run.
    if matches!(command, AtHome::Settings(_) | AtHome::Seed | AtHome::Join | AtHome::RentalJoin
        | AtHome::Recovery { apply: true })
    {
        kuvo_keeper::Admission::require_open(home.root())?;
    }
    // An enrollment's code is read, and on Windows checked, before the home is made.
    let joining = matches!(command, AtHome::Join);
    let code = joining
        .then(|| read_installer_input(4098))
        .transpose()?
        .unwrap_or_default();
    let code = if joining {
        #[cfg(debug_assertions)]
        let fixture = kuvo_setup::installer::fixture_invitation(&code);
        #[cfg(not(debug_assertions))]
        let fixture = false;
        if fixture { code.into() } else { resolve_code(&home, code)? }
    } else {
        code.into()
    };
    #[cfg(windows)]
    if joining {
        kuvo_setup::installer::validate_join_code(&code.invite)?;
    }
    #[cfg(windows)]
    let create = !matches!(
        command,
        AtHome::WipeMember
            | AtHome::RemoveKuvo
            | AtHome::Uninstall { .. }
            | AtHome::RemoveStartup
    );
    #[cfg(not(windows))]
    let create = !matches!(
        command,
        AtHome::WipeMember | AtHome::RemoveKuvo | AtHome::Uninstall { .. }
    );
    keep_private(&home, create)?;
    match command {
        AtHome::Serve { helper, supervised } => serve(&home, helper, supervised),
        AtHome::WipeMember => wipe_member(&home),
        AtHome::RemoveKuvo => removing::run(&home),
        #[cfg(target_os = "macos")]
        AtHome::AppDeleted => app_deleted::stop(&home),
        AtHome::Uninstall { check } => uninstall(&home, check),
        AtHome::Repair => {
            let result = repair(&home)?;
            println!("{result}");
            Ok(ExitCode::SUCCESS)
        }
        AtHome::WslStartup(distro) => wsl_startup(&home, distro),
        AtHome::Settings(verb) => released_settings::run(&home, verb),
        AtHome::BackupIdentity => {
            println!("{}", kuvo_setup::backup::ssh_identity(home.root())?);
            Ok(ExitCode::SUCCESS)
        }
        AtHome::Route(route) => {
            open_moved(&home, kuvo_store::kuvo_updates::switching(home.root()))?;
            block_on(async {
                tokio::select! {
                    result = ssh::pipe(home.root(), route, tokio::io::stdin(), tokio::io::stdout()) => result?,
                    () = shutdown() => {},
                }
                Ok(())
            })
        }
        AtHome::Keep(keeper) => block_on(async {
            let _timer_report =
                timer_report(&home, matches!(keeper, kuvo_keeper::Command::Run))?;
            kuvo_keeper::execute(&home, env::vars_os().collect(), keeper, shutdown()).await?;
            Ok(())
        }),
        AtHome::ResidentInfo { pid, own_helper } => block_on(async {
            let reply = kuvo_keeper::resident_info_diagnostic(home.root(), pid).await?;
            if own_helper {
                #[cfg(target_os = "macos")]
                kuvo_keeper::mac_helper::under_selected_helper(&home, pid)
                    .map_err(io::Error::other)?;
                #[cfg(not(target_os = "macos"))]
                return Err(io::Error::other("Only a Mac has Kuvo Helper.").into());
            }
            println!("{reply}");
            Ok(())
        }),
        AtHome::Seed => block_on(async {
            use std::io::Read as _;
            let mut input = Vec::new();
            io::stdin().lock().read_to_end(&mut input)?;
            kuvo_keeper::Admission::require_open(home.root())?;
            let answer = kuvo_setup::seed::take(&home, &input).await;
            println!("{}", serde_json::to_string(&answer)?);
            Ok(())
        }),
        AtHome::Recovery { apply: true } => block_on(async {
            let receipt = read_installer_input(514)?;
            kuvo_keeper::Admission::require_open(home.root())?;
            let message = kuvo_setup::installer::apply_cancellation(&home, &receipt).await?;
            println!("{message}");
            Ok(())
        }),
        AtHome::Recovery { apply: false } => block_on(async {
            for receipt in kuvo_setup::installer::cancellation_receipts(&home)? {
                println!("{receipt}");
            }
            Ok(())
        }),
        AtHome::RentalJoin => block_on(serve::rental::bootstrap(&home)),
        AtHome::Join => block_on(async {
            let name = hostname::get()?.to_string_lossy().into_owned();
            kuvo_keeper::Admission::require_open(home.root())?;
            let joined = kuvo_setup::installer::join_resolved(&home, name, &code).await?;
            println!("{}", serde_json::to_string(&joined)?);
            Ok(())
        }),
        #[cfg(windows)]
        AtHome::RemoveStartup => block_on(async {
            kuvo_keeper::windows::StartupTask::for_home(home.root())?
                .disable(&home)
                .await?;
            let _fence = kuvo_keeper::rescue::fence_uninstall(&home)?;
            kuvo_keeper::rescue::uninstall(&home, false)?;
            Ok(())
        }),
    }
}

/// Runs a command's work on the box's runtime.
fn block_on(work: impl std::future::Future<Output = Result<(), Box<dyn std::error::Error>>>) -> Outcome {
    let runtime = runtime()?;
    let result = runtime.block_on(work);
    // An addressed SSH exchange can finish while its stdin is still open. The
    // source is stdio, so Tokio's blocking read only ends when that SSH channel closes.
    runtime.shutdown_background();
    result.map(|()| ExitCode::SUCCESS)
}

/// Two async workers and a blocking pool capped at 64 threads (`kuvo_os::threads::runtime`): work
/// that waits long or waits on the runtime (SSH, backups, installs, vault commands and Keychain
/// waits, the native delete lock) runs on threads of its own, so the capped pool always drains.
pub(crate) fn runtime() -> io::Result<tokio::runtime::Runtime> {
    #[allow(unused_mut)]
    let mut builder = kuvo_os::threads::runtime_builder();
    #[cfg(target_os = "linux")]
    builder.on_thread_park(memory::give_back);
    builder.build()
}

/// A finished move is picked up before the resident or an SSH exchange reads the home.
fn open_moved(home: &Home, switching: bool) -> Result<(), Box<dyn std::error::Error>> {
    // Installed updates start on the current layout. Only a stopped,
    // standalone installation may rewrite the layout (including the link,
    // kit and old outbox). An incomplete move can't pass a release trial.
    if switching && kuvo_store::layout::inspect(home)? != kuvo_store::layout::Layout::Current
    {
        return Err(io::Error::other("A home move must finish before the update can start.").into());
    }
    let platform = Platform::current();
    let account_home = Account::current()?.home_folder(platform, &env::vars_os().collect())?;
    kuvo_move::open(home, platform, Some(&account_home), |_| {})?;
    Ok(())
}

/// A debug build in a scratch home reports its timers when a test asks.
#[cfg(all(unix, debug_assertions))]
fn timer_report(
    home: &Home,
    resident: bool,
) -> Result<Option<kuvo_store::debug_timer_report::Report>, Box<dyn std::error::Error>> {
    Ok(
        if resident
            && env::var_os("KUVO_TEST_TIMER_REPORT").as_deref() == Some(std::ffi::OsStr::new("1"))
            && kuvo_keeper::prepare_command::is_scratch(home)?
        {
            kuvo_store::debug_timer_report::start(home.root())?
        } else {
            None
        },
    )
}

#[cfg(not(all(unix, debug_assertions)))]
fn timer_report(_home: &Home, _resident: bool) -> io::Result<Option<()>> {
    Ok(None)
}

fn serve(home: &Home, helper: bool, supervised: bool) -> Outcome {
    #[cfg(target_os = "macos")]
    if let Some(launch) = kuvo_setup::wipe::pending_app_wipe(home.root())? {
        launch()?;
        return Ok(ExitCode::SUCCESS);
    }
    if kuvo_setup::wipe::headless_member_pending(home.root())? {
        return finish_headless_member(home);
    }
    // A new installation at the path starts after the old one's erase.
    if kuvo_setup::wipe::finish(home.root())? && !home.root().exists() {
        return Ok(ExitCode::SUCCESS);
    }
    // Capture the selection before anything (including a delayed Helper
    // launch) can outlive a failed first trial with Rust still selected.
    let admission = kuvo_keeper::Admission::at_start(home)?;
    open_moved(home, admission.is_some())?;
    let mut owner = serve::ResidentHome::default();
    let runtime = runtime()?;
    let result = runtime.block_on(async {
        let _timer_report = timer_report(home, true)?;
        let (launch, helper_ended) = if helper
            && kuvo_os::mac_box::mac_home(home.root())
        {
            let (input, received) = tokio::sync::oneshot::channel();
            let (ended, helper_ended) = tokio::sync::oneshot::channel();
            // Helper keeps stdin open while it supervises the resident. This read
            // must finish independently of the runtime that drains a local wipe.
            std::thread::Builder::new()
                .name("mac-helper-stdin".into())
                .spawn(move || {
                    let mut stdin = io::stdin().lock();
                    let launch = kuvo_services::vault::Launch::read(&mut stdin);
                    let mut returns = false;
                    if launch.is_ok() && input.send(launch).is_ok() {
                        returns = kuvo_keeper::helper_returns(&mut stdin);
                    }
                    let _ = ended.send(returns);
                })?;
            (
                received.await.map_err(|_| {
                    io::Error::other("The Mac Helper's launch message is unreadable.")
                })??,
                Some(helper_ended),
            )
        } else {
            (kuvo_services::vault::Launch::default(), None)
        };
        let resident = serve::run(
            home.root(),
            &mut owner,
            admission,
            launch,
            helper_ended,
            resident_shutdown(home.root(), supervised),
        );
        #[cfg(target_os = "linux")]
        let resident = async {
            tokio::select! {
                ended = resident => ended,
                never = memory::give_back_regularly() => match never {},
            }
        };
        resident.await
    });
    #[cfg(target_os = "macos")]
    if result.is_ok() && let Some(launch) = kuvo_setup::wipe::pending_app_wipe(home.root())? {
        drop(runtime);
        drop(owner);
        launch()?;
        return Ok(ExitCode::SUCCESS);
    }
    if result.is_ok() && kuvo_setup::wipe::headless_member_pending(home.root())? {
        drop(runtime);
        drop(owner);
        return finish_headless_member(home);
    }
    if result.is_ok() && kuvo_setup::wipe::pending(home.root())? {
        // Let resident tasks and blocking file writers finish before detaching their home.
        drop(runtime);
        drop(owner);
        // Windows: the folder stays open while this process lives; a copy erases it after.
        #[cfg(windows)]
        let finished = kuvo_setup::wipe::hand_over(home.root())?;
        #[cfg(not(windows))]
        let finished = kuvo_setup::wipe::finish(home.root())?;
        return Ok(ExitCode::from(u8::from(!finished)));
    }
    runtime.shutdown_background();
    result.map(|()| ExitCode::SUCCESS)
}

fn wipe_member(home: &Home) -> Outcome {
    #[cfg(windows)]
    kuvo_setup::wipe::wait_for_hand_over();
    #[cfg(target_os = "macos")]
    if mac_wipe::finish(home.root())? {
        return Ok(ExitCode::SUCCESS);
    }
    if kuvo_setup::wipe::headless_member_pending(home.root())? {
        return finish_headless_member(home);
    }
    Ok(if kuvo_setup::wipe::finish(home.root())? {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn uninstall(home: &Home, check: bool) -> Outcome {
    let startup = |_check| {
        let _fence = if _check {
            None
        } else {
            Some(kuvo_keeper::rescue::fence_uninstall(home)?)
        };
        let rescue = kuvo_keeper::rescue::uninstall(home, _check)?;
        #[cfg(target_os = "macos")]
        let merge = |legacy: Option<bool>| match (legacy, rescue) {
            (Some(a), Some(b)) => Some(a || b),
            (value, None) | (None, value) => value,
        };
        #[cfg(target_os = "linux")]
        let _ = rescue;
        Ok(kuvo_setup::uninstall::StartupEntries {
            #[cfg(unix)]
            crontab: kuvo_keeper::crontab::uninstall(home, _check)?,
            #[cfg(not(unix))]
            crontab: None,
            #[cfg(target_os = "macos")]
            launch_agent: merge(kuvo_keeper::mac_helper::uninstall(home, _check)?),
            #[cfg(not(target_os = "macos"))]
            launch_agent: None,
            #[cfg(target_os = "linux")]
            windows_task: kuvo_keeper::wsl_task::uninstall(home, _check)?,
            #[cfg(windows)]
            windows_task: rescue,
            #[cfg(target_os = "macos")]
            windows_task: None,
        })
    };
    #[cfg(unix)]
    let outcome = if check {
        kuvo_setup::uninstall::run(home, true, startup)
    } else {
        kuvo_setup::uninstall::stop_and_run(home, startup)?
    };
    #[cfg(not(unix))]
    let outcome = kuvo_setup::uninstall::run(home, check, startup);
    #[cfg(windows)]
    if !check
        && outcome.status == 0
        && (home.bin().join(kuvo_keeper::windows::STARTER).is_file()
            || !kuvo_keeper::prepare_command::is_scratch(home)?)
    {
        kuvo_keeper::windows::StartupTask::for_home(home.root())?.remove()?;
    }
    println!("{}", outcome.value);
    if let Some(note) = outcome.note {
        eprintln!("{note}");
    }
    Ok(ExitCode::from(outcome.status))
}

fn wsl_startup(home: &Home, distro: &str) -> Outcome {
    // Only for the distribution it runs in, as WSL says.
    #[cfg(target_os = "linux")]
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            match kuvo_keeper::wsl_task::WslTask::for_home(home).await? {
                Some(task)
                    if std::env::var("WSL_DISTRO_NAME").is_ok_and(|name| name == distro) =>
                {
                    task.register(home).await.map(|()| true)
                }
                _ => Ok(false),
            }
        }) {
        Ok(true) => return Ok(ExitCode::SUCCESS),
        Ok(false) => {}
        Err(error) => eprintln!("{error}"),
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (home, distro);
    eprintln!(
        "Kuvo couldn’t set up Windows sign-in startup. Sign in to Windows, check that WSL interop is enabled, then try again."
    );
    Ok(ExitCode::FAILURE)
}

fn finish_headless_member(home: &Home) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let finished = runtime.block_on(kuvo_setup::wipe::finish_headless_member(home.root()))?;
    Ok(ExitCode::from(u8::from(!finished)))
}

/// `set_up`: Kuvo was set up here before. A start that fails leaves it so, its sign-in task with it,
/// which tries again each minute; a new one's is taken away again, and it's marked off.
#[cfg(windows)]
async fn start_windows(home: &Home, set_up: bool) -> io::Result<kuvo_keeper::windows::StartupTask> {
    let task = kuvo_keeper::windows::StartupTask::for_home(home.root())?;
    kuvo_keeper::windows::prepare_first_release(home.root())?;
    for marker in ["off", "paused"] {
        kuvo_store::files::remove_file_synced(&home.run().join(marker))?;
    }
    let registered = task.register()?;
    if let Err(error) = task.start_and_wait(home.root()).await {
        if registered && !set_up && let Err(cleanup) = task.disable(home).await {
            return Err(io::Error::other(format!(
                "{error}. Kuvo couldn't remove the new task: {cleanup}"
            )));
        }
        return Err(error);
    }
    Ok(task)
}

fn resolve_code(home: &Home, code: String) -> Result<kuvo_setup::installer::ResolvedCode, Box<dyn std::error::Error>> {
    let name = hostname::get()?.to_string_lossy().into_owned();
    let runtime = runtime()?;
    let result = runtime.block_on(kuvo_setup::installer::resolve_join_code(home, code, &name));
    runtime.shutdown_background();
    Ok(result?)
}

pub(crate) fn read_installer_input(limit: u64) -> io::Result<String> {
    use std::io::{BufRead as _, Read as _};
    let mut input = String::new();
    io::stdin().lock().take(limit).read_line(&mut input)?;
    Ok(input)
}

fn here(root: Option<&std::ffi::OsString>) -> Outcome {
    let root = root.map_or(std::path::Path::new(""), std::path::Path::new);
    let app = env::var_os("KUVO_HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let engine = env::var_os("KUVO_ENGINE_DATA").map(PathBuf::from);
    let account =
        Account::current()?.home_folder(Platform::current(), &env::vars_os().collect())?;
    match kuvo_setup::locate(&account, root, &app, engine.as_deref()) {
        Ok(found) => {
            println!("{}", serde_json::to_string(&found)?);
            Ok(ExitCode::SUCCESS)
        }
        Err(message) => {
            eprintln!("{message}");
            Ok(ExitCode::from(2))
        }
    }
}

async fn resident_shutdown(home: &std::path::Path, supervised: bool) {
    let uninstall = async {
        #[cfg(unix)]
        kuvo_setup::uninstall::wait_for_stop(home).await;
        #[cfg(not(unix))]
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = shutdown() => {},
        () = kuvo_keeper::wait_for_stop(home), if supervised => {},
        () = uninstall => {},
    }
}

fn rehome(root: &std::ffi::OsString, action: Rehome) -> Outcome {
    use std::ffi::OsStr;

    let invalid = || {
        eprintln!("{}", command::REHOME_USAGE);
        Ok(ExitCode::from(2))
    };
    let account = Account::current()?;
    let folder = account.home_folder(Platform::current(), &env::vars_os().collect())?;
    let target = folder.join(root);
    #[cfg(target_os = "macos")]
    let (app, data) = {
        let named = |name| {
            env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        (named("KUVO_HOME"), named("KUVO_ENGINE_DATA"))
    };
    let (app, release, engine) = match action {
        Rehome::NewCheck => {
            #[cfg(target_os = "macos")]
            {
                let answer = kuvo_move::mac::new_readiness(
                    &Home::new(target)?,
                    app.as_deref(),
                    data.as_deref(),
                    &account.home,
                );
                println!("{}", serde_json::to_string(&answer)?);
            }
            #[cfg(not(target_os = "macos"))]
            println!(
                "{}",
                serde_json::json!({"ready":false,"made":false,"why":"Kuvo on this machine is in its own home already: there's nothing to move."})
            );
            return Ok(ExitCode::SUCCESS);
        }
        Rehome::Status => {
            println!("{}", kuvo_move::rehome_status(&Home::new(target)?));
            return Ok(ExitCode::SUCCESS);
        }
        #[cfg(target_os = "macos")]
        Rehome::SignIns => {
            let result = kuvo_move::mac::sign_ins(&Home::new(target)?, &account.home)?;
            println!("{}", serde_json::to_string(&result)?);
            return Ok(ExitCode::from(result.exit_code()));
        }
        #[cfg(target_os = "macos")]
        Rehome::New {
            release,
            keeps_awake,
        } => {
            let release = release.map(std::path::absolute).transpose()?;
            let outcome = kuvo_move::mac::new_home(
                &Home::new(target)?,
                app.as_deref(),
                data.as_deref(),
                &account.home,
                release.as_deref(),
                keeps_awake == Some(false),
            );
            println!("{}", serde_json::to_string(&outcome)?);
            return Ok(ExitCode::from(outcome.exit_code()));
        }
        #[cfg(target_os = "macos")]
        Rehome::Resume => {
            let outcome = kuvo_move::mac::resume(&Home::new(target)?, &folder, &account.home)?;
            println!("{}", serde_json::to_string(&outcome)?);
            return Ok(ExitCode::from(outcome.exit_code()));
        }
        #[cfg(target_os = "macos")]
        Rehome::Back => {
            let outcome = kuvo_move::mac::back(&Home::new(target)?)?;
            println!("{}", serde_json::to_string(&outcome)?);
            return Ok(ExitCode::from(outcome.exit_code()));
        }
        #[cfg(target_os = "macos")]
        Rehome::Settle => {
            let selected = app.unwrap_or_else(|| folder.join(".kuvo-code"));
            let located = |path: &std::path::Path| path.canonicalize().unwrap_or_else(|_| path.into());
            if located(&selected) != located(&target) {
                return invalid();
            }
            let outcome = kuvo_move::mac::settle(&Home::new(target)?, &folder, &account.home)?;
            println!("{}", serde_json::to_string(&outcome)?);
            return Ok(ExitCode::from(outcome.exit_code()));
        }
        Rehome::Run {
            app,
            release,
            engine,
        } => (app, release, engine),
    };
    let Some(home) = env::var_os("KUVO_HOME")
        .filter(|path| path != OsStr::new(""))
        .map(PathBuf::from)
    else {
        return invalid();
    };
    if !home.is_absolute()
        || home
            .canonicalize()
            .ok()
            .zip(target.canonicalize().ok())
            .is_none_or(|(home, target)| home != target)
    {
        return invalid();
    }
    #[cfg(target_os = "macos")]
    {
        let home = Home::new(target)?;
        let outcome = kuvo_move::mac::Run {
            home: &home,
            account: &folder,
            system_account: &account.home,
            bundle: &app,
            release: &release,
            engine: &engine,
        }
        .execute(|_| {});
        println!("{}", serde_json::to_string(&outcome)?);
        Ok(ExitCode::from(outcome.exit_code()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, release, engine);
        println!(
            "{}",
            serde_json::json!({"result":"refused","message":
            "Kuvo on this machine is in its own home already: there's nothing to move.",
            "status":kuvo_move::rehome_status(&Home::new(target)?)})
        );
        Ok(ExitCode::FAILURE)
    }
}

/// An All Data that was cut short here is finished before a Kuvo is put there again. What of it still
/// can't be deleted keeps no one from installing.
fn finish_earlier_removal(finished: io::Result<()>) {
    if let Err(error) = finished {
        eprintln!("Finishing an earlier removal: {error}");
    }
}

/// The answer where what an installation left here can't be read.
fn refused_install_attempt(home: &Home) -> Option<serde_json::Value> {
    let checked = || -> Result<(), Box<dyn std::error::Error>> {
        let bin = kuvo_keeper::fleet::selected(home)?.map_or_else(
            || home.bin(),
            |release| home.root().join(release.to_string()),
        );
        Ok(kuvo_move::install::check_preflight(home, &bin)?)
    };
    checked().err().map(|error| serde_json::json!({"result":"refused","message":error.to_string()}))
}

/// What the install moves answer while a wipe is under way.
const WIPE_WAIT: &str = "This computer’s wipe hasn’t finished.";

fn wipe_waiting_status(home: &Home, message: &str) -> serde_json::Value {
    serde_json::json!({"verdict":"waits", "verb":null, "message":message,
        "status":kuvo_move::rehome_status(home)})
}

fn install_wipe_offer(
    reply: &mut serde_json::Value,
    receipt: Option<&kuvo_setup::wipe::ReinstallReceipt>,
) {
    if reply["verdict"] == "fresh"
        && let Some(receipt) = receipt
    {
        reply["verb"] = serde_json::Value::Null;
        reply["offer"] = "reinstall-local".into();
        reply["wipeReceipt"] = serde_json::json!(receipt);
    }
}

/// Ends the resident that doesn't answer, for its keeper to start again.
fn restart(root: &std::ffi::OsString) -> Outcome {
    let folder = Account::current()?.home_folder(Platform::current(), &env::vars_os().collect())?;
    let home = Home::new(folder.join(root))?;
    let restarted = tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(kuvo_keeper::silence::restart(&home));
    use kuvo_keeper::silence::Restarted;
    let failed = |message: String| (serde_json::json!({"result":"failed","message":message}), ExitCode::FAILURE);
    let (reply, code) = match restarted {
        Ok(Restarted::Done) => (serde_json::json!({"result":"done"}), ExitCode::SUCCESS),
        Ok(Restarted::Nothing) => (serde_json::json!({"result":"nothing"}), ExitCode::SUCCESS),
        Ok(Restarted::Moving) => (serde_json::json!({"result":"nothing","moving":true}), ExitCode::SUCCESS),
        Ok(Restarted::NoRoom(error)) => {
            eprintln!("Kuvo wasn't restarted: {error}");
            failed("Kuvo can’t write its files on this computer. Free up some space on its disk first.".into())
        }
        Err(error) => failed(format!("Kuvo couldn't be stopped: {error}.")),
    };
    println!("{reply}");
    Ok(code)
}

/// A release being put in place or tried: the server is down for a moment, not stopped. And whether the
/// one that runs is bringing data over, which it doesn't answer during.
fn say_switching(reply: &mut serde_json::Value, home: &Home) {
    if kuvo_keeper::updater::switching(home) {
        reply["switching"] = true.into();
    }
    if kuvo_keeper::silence::bringing_data_over(home) {
        reply["moving"] = true.into();
    }
}

fn install_status(
    root: &std::ffi::OsString,
    bundle: Option<&std::ffi::OsString>,
    media: Option<&std::ffi::OsString>,
) -> Outcome {
    use std::{ffi::OsStr, path::Path};

    let usage = || {
        eprintln!("{}", command::INSTALL_STATUS_USAGE);
        Ok(ExitCode::from(2))
    };
    let (bundle, media) = (bundle.map(Path::new), media.map(Path::new));
    let platform = Platform::current();
    let account = Account::current()?;
    let folder = account.home_folder(platform, &env::vars_os().collect())?;
    let home = Home::new(folder.join(root))?;
    let selected = env::var_os("KUVO_HOME")
        .filter(|path| path != OsStr::new(""))
        .map_or_else(|| folder.join(".kuvo-code"), PathBuf::from);
    let located = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
    #[cfg(target_os = "macos")]
    let same_place = kuvo_move::install::same_mac_home;
    #[cfg(not(target_os = "macos"))]
    let same_place = |left: &Path, right: &Path| located(left) == located(right);
    if !same_place(home.root(), &selected) {
        return usage();
    }
    let real = same_place(home.root(), &account.home.join(".kuvo-code"));
    #[cfg(target_os = "macos")]
    let source = {
        let Some(id) = bundle
            .filter(|path| path.is_absolute())
            .and_then(|app| kuvo_move::mac::bundle_id(app).ok())
        else {
            println!(
                "{}",
                serde_json::json!({
                    "result":"refused","message":"Kuvo couldn't tell which app started it. Open Kuvo again."
                })
            );
            return Ok(ExitCode::FAILURE);
        };
        if real != (id == "run.kuvo.code") {
            let message = if real {
                "Only Kuvo itself sets up ~/.kuvo-code: a copy of it keeps a folder of its own."
            } else {
                "Kuvo itself sets up ~/.kuvo-code only."
            };
            println!(
                "{}",
                serde_json::json!({"result":"refused","message":message})
            );
            return Ok(ExitCode::FAILURE);
        }
        Some(folder.join("Library/Application Support").join(id))
    };
    #[cfg(not(target_os = "macos"))]
    let source: Option<PathBuf> = {
        let _ = bundle;
        None
    };
    // (Where a move failed, or was stopped, the app offers to start fresh.)
    #[cfg(target_os = "macos")]
    let with_fresh = |mut reply: serde_json::Value| {
        if kuvo_move::mac::fresh::tried(&home)
            && let Some(offer) = source.as_deref().and_then(|source| install_media::fresh_offer(&home, source, &folder))
            && !install_media::installing(&home)
        {
            reply["startFresh"] = offer;
        }
        reply
    };
    #[cfg(not(target_os = "macos"))]
    let with_fresh = |reply: serde_json::Value| reply;
    #[cfg(target_os = "macos")]
    let starting_fresh = kuvo_move::mac::fresh::starting_fresh(&home);
    #[cfg(not(target_os = "macos"))]
    let starting_fresh = false;
    if !starting_fresh && let Some(answer) = refused_install_attempt(&home) {
        println!("{}", with_fresh(answer));
        return Ok(ExitCode::FAILURE);
    }
    let wipe = kuvo_setup::wipe::installer_wipe(home.root(), true)?;
    #[cfg(target_os = "macos")]
    let app_wipe = match &source {
        Some(source) => mac_wipe::installer_wipe(source, &folder)?,
        None => kuvo_setup::wipe::InstallerWipe::None,
    };
    #[cfg(not(target_os = "macos"))]
    let app_wipe = kuvo_setup::wipe::InstallerWipe::None;
    if let Some(message) = app_wipe.pending_message().or(wipe.pending_message()) {
        println!("{}", wipe_waiting_status(&home, message));
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(media) = media {
        if !media.is_absolute() {
            return usage();
        }
        let key = (!real)
            .then(|| env::var("KUVO_TEST_RELEASE_KEY").ok())
            .flatten();
        let key = kuvo_keeper::manifest::update_keys(key.as_deref());
        if let Err(error) = kuvo_keeper::staging::check_install_media(&home, media, &key) {
            println!(
                "{}",
                serde_json::json!({"result":"failed","message":error.to_string()})
            );
            return Ok(ExitCode::FAILURE);
        }
    }
    let helper_ready = {
        #[cfg(target_os = "macos")]
        {
            let profile = located(&folder);
            home.bin()
                .join("kuvo-box")
                .is_file()
                .then(|| kuvo_keeper::mac_helper::LaunchAgent::for_account(&profile, real))
                .flatten()
                .and_then(|agent| agent.ready(&home).ok())
        }
        #[cfg(not(target_os = "macos"))]
        None
    };
    let judge = match kuvo_move::install::judge(&home, source.as_deref(), platform, helper_ready) {
        Ok(judge) => judge,
        Err(error) => {
            println!("{}", with_fresh(serde_json::json!({"result":"failed","message":error.said()})));
            return Ok(ExitCode::FAILURE);
        }
    };
    if let Some(message) = judge.unreadable_move() {
        println!("{}", with_fresh(serde_json::json!({"result":"refused","message":message})));
        return Ok(ExitCode::FAILURE);
    }
    let mut reply = with_fresh(serde_json::to_value(judge)?);
    install_wipe_offer(&mut reply, wipe.receipt().or(app_wipe.receipt()));
    say_switching(&mut reply, &home);
    if reply["verdict"] == "two" {
        reply["message"] = kuvo_move::install::TWO_HOMES_MOVE.into();
    }
    println!("{reply}");
    Ok(ExitCode::SUCCESS)
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
