//! Opens Kuvo. `cargo run -p kuvo` reaches this Mac's own box;
//! `cargo run -p kuvo --features stand-in -- --stand-in` runs against a made-up one, touching nothing real.

// Windows: a release opens no console beside its window (`--selftest` and the other checks write
// to the pipes they're run with).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[macro_use]
extern crate kuvo_log;

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext as _, Bounds, Focusable, TitlebarOptions, WindowBounds, WindowOptions, point, px, size};
use kuvo::launch::{Launch, Opens};
use kuvo::updates::Updates;
use kuvo::{Home, bind_keys};
use kuvo_box::BoxClient;
use kuvo_box::boxes::Boxes;
use kuvo_box::install::Installer;
use kuvo_box::link::WebSocketDial;
use kuvo_box::transport::Transport;
use kuvo_ui::{Appearance, Assets, Theme};

fn main() {
    let launched = std::time::Instant::now();
    // A Mac: what an administrator runs where only they may change the app (Restart to Update asked for
    // their password): the version that's chosen put in place, and nothing else of the app's.
    #[cfg(target_os = "macos")]
    if let [first, rest @ ..] = &std::env::args().skip(1).collect::<Vec<_>>()[..]
        && first == kuvo_installed_app::mac::AS_ADMIN
    {
        std::process::exit(kuvo_installed_app::mac::put_in_place_as_admin(rest));
    }
    // Asked for the made-up box in a build without it: said plainly, never this Mac's real box instead.
    if arguments().into_iter().any(|argument| argument == "--stand-in") && !cfg!(feature = "stand-in") {
        eprintln!("This build has no stand-in box. Run it with: cargo run -p kuvo --features stand-in -- --stand-in");
        std::process::exit(2);
    }
    // What this computer holds, as the installer the bundle carries says it, and nothing more: no
    // window, nothing set up, moved or started (`kuvo --install-status`, for checking a built
    // bundle). As when the app opens, `status` first stages the release and the engine in the
    // box's home (`updates/install`): for Kuvo itself that's the real `~/.kuvo-code`.
    if arguments().into_iter().any(|argument| argument == "--install-status") {
        std::process::exit(install_status());
    }
    // Whether this build's Sparkle loads as the app would load it, and the feed it names; nothing
    // started, nothing reached (`kuvo --updater-status`: the release and a signed copy check it).
    if arguments().into_iter().any(|argument| argument == "--updater-status") {
        std::process::exit(updater_status());
    }
    // Whether this build sets up and reaches this computer's Kuvo, with no window: its version,
    // then the installer it carries run as the app runs it, then this computer's Kuvo reached
    // (`kuvo --selftest`, for a build on a computer it's checked on). 0 where it did, 1 where not.
    if arguments().into_iter().any(|argument| argument == "--selftest") {
        std::process::exit(selftest());
    }
    // The version this program is, and nothing else: how a new version is tried before it's switched to
    // (its libraries are loaded by then).
    if arguments().first().is_some_and(|first| first == "--app-version") {
        use std::io::Write as _;
        std::process::exit(i32::from(writeln!(std::io::stdout(), "{}", kuvo::updates::version()).is_err()));
    }
    // Windows and Linux: what brings the app back once it's gone, as the version that opens now.
    // (A Mac: the same, and what puts the version that waits in place as the app quits.)
    if let [brings_back, goes] = &arguments()[..]
        && (brings_back == kuvo::reopen::BRINGS_BACK || cfg!(target_os = "macos") && brings_back == kuvo::reopen::PUTS_IN_PLACE)
    {
        #[cfg(target_os = "macos")]
        std::process::exit(goes.parse().map_or(1, |goes| kuvo::reopen::mac_brings_back(goes, brings_back == kuvo::reopen::BRINGS_BACK)));
        #[cfg(not(target_os = "macos"))]
        std::process::exit(std::env::current_exe().ok().zip(goes.parse().ok()).map_or(1, |(own, goes)| kuvo_installed_app::coming_back::bring_back(&own, goes)));
    }
    // Windows: this app registered as what opens `kuvo-code://` links for your account, or taken
    // out (`kuvo --register-links`, `kuvo --unregister-links`: the installer's), then it ends.
    if let Some(verb) = arguments().into_iter().find(|argument| argument == "--register-links" || argument == "--unregister-links") {
        std::process::exit(link_handler(&verb));
    }
    // Windows: Kuvo uninstalled, from Installed apps (`Kuvo.exe --uninstall`, with `--quiet` and
    // `--all-data` for scripts): Remove Kuvo in a window of its own, the app open or not.
    #[cfg(windows)]
    if arguments().first().is_some_and(|first| first == "--uninstall") {
        std::process::exit(uninstall());
    }
    // Linux: this app's device key taken out of the keyring, as Kuvo is removed (the box asks for it:
    // the key is the app's to reach), then it ends. 0 where it's gone.
    #[cfg(target_os = "linux")]
    if arguments().first().is_some_and(|first| first == "--forget-key") {
        std::process::exit(forget_key());
    }
    // Windows and Linux: one app for each Kuvo home. Opened again (or by a `kuvo-code://` link)
    // while it's open, this launch hands its links to the app already open, which comes to the
    // front, and ends here. (macOS keeps one app itself, and hands it its links.)
    #[cfg(not(target_os = "macos"))]
    let handed = if stand_in() { None } else { one_app(&arguments()) };
    // An installed app that proves itself as a new version notes that it opens, before anything that could
    // fail; and one that restarted comes back as it was.
    #[cfg(not(target_os = "macos"))]
    let (installed, reopened) = if stand_in() { (None, None) } else { (Opening::begin(), your_settings().and_then(|settings| kuvo::reopen::Reopened::read(settings.parent()?))) };
    // (A Mac's app that its computer's Kuvo updates notes the same, in Kuvo's own folder.)
    #[cfg(target_os = "macos")]
    let (mac_opening, reopened) = if stand_in() { (None, None) } else { (kuvo::reopen::mac_begins(), your_settings().and_then(|settings| kuvo::reopen::Reopened::read(settings.parent()?))) };
    // (Only the app that stays prunes its downloads: never a launch that hands over and ends.)
    if !stand_in() {
        std::thread::spawn(kuvo::open_shown::prune_download_cache);
    }
    let application = gpui_platform::application().with_assets(Assets);
    // Links opened in the app (`kuvo-code://open`, Kuvo Helper's menu bar item opening a computer or
    // a session in this very app): kept until the window takes them, as one can come as it opens.
    application.on_open_urls(kuvo::notifications::opened::take);
    // (Windows and Linux open it with the link as its argument.)
    #[cfg(not(target_os = "macos"))]
    kuvo::notifications::opened::take(arguments());
    application.run(move |cx: &mut App| {
        #[cfg(not(target_os = "macos"))]
        if let Some(handed) = handed {
            // (Quitting, it takes no more: a launch just then becomes the app itself, with its link.)
            let taken = handed.clone();
            cx.on_app_quit(move |_| {
                taken.close();
                async {}
            })
            .detach();
            cx.spawn(async move |cx| {
                while let Ok(links) = handed.recv().await {
                    cx.update(|cx| {
                        kuvo::notifications::opened::take(links);
                        to_front(cx);
                    });
                }
            })
            .detach();
        }
        #[cfg(not(target_os = "macos"))]
        if let Some(installed) = installed {
            cx.on_app_quit(move |_| {
                installed.end();
                async {}
            })
            .detach();
        }
        #[cfg(target_os = "macos")]
        if let Some(app) = mac_opening {
            cx.on_app_quit(move |cx| {
                let waits = Updates::get(cx).is_some_and(|updates| updates.read(cx).facts().ready.is_some());
                kuvo::reopen::mac_quits(&app, waits);
                async {}
            })
            .detach();
        }
        #[cfg(target_os = "macos")]
        let restarts = std::env::current_exe().ok().zip(your_settings()).filter(|_| !stand_in()).and_then(|(own, settings)| kuvo::reopen::Restarts::of_mac(own, settings.parent()?.to_owned()));
        #[cfg(not(target_os = "macos"))]
        let restarts = std::env::current_exe().ok().zip(your_settings()).filter(|_| !stand_in()).and_then(|(own, settings)| kuvo::reopen::Restarts::of(own, settings.parent()?.to_owned()));
        if let Some(restarts) = restarts {
            cx.set_global(restarts);
        }
        bind_keys(cx);
        // Reduce Motion, as macOS has it now and as it changes: the bots and spinners hold still.
        kuvo::reduce_motion::init(cx);
        // Touch ID, or this Mac's password, before what lets something use what's yours from now on.
        kuvo::confirm_you::init(cx);
        // Your settings, kept in the app's own folder (none for the made-up box: kept while it runs).
        kuvo::yours::init(if stand_in() { None } else { your_settings() }, cx);
        // What your other computers' Settings last said, beside them: shown while those sleep.
        kuvo::settings::copies::init((!stand_in()).then(your_settings).flatten().map(|settings| settings.with_file_name(kuvo::settings::copies::FOLDER)), cx);
        // What's typed and not sent, there again as the app is opened again.
        if let Some(folder) = (!stand_in()).then(your_settings).flatten().and_then(|settings| Some(settings.parent()?.to_owned())) {
            kuvo::unsent::init(folder, reopened.as_ref().map(|reopened| (reopened.at(), reopened.written.clone())), cx);
        }
        // Pictures pasted into a composer, kept beside your settings to attach.
        if let Some(folder) = (!stand_in()).then(your_settings).flatten().and_then(|settings| settings.parent().map(|folder| folder.join("Pasted"))) {
            cx.set_global(kuvo::pasted::PastedFolder(folder));
        }
        // Who its notifications are from (macOS takes it from the bundle; Linux from this).
        cx.set_app_identity("run.kuvo.code", "Kuvo");
        // Its updates: its computer's Kuvo's; on a Mac whose Kuvo doesn't update it yet, Sparkle, where the
        // bundle carries it and names a feed (`updates`). The stand-in's app has a made-up updater, so Settings › Updates shows as it would.
        if stand_in() {
            stand_in_updates(cx);
        } else {
            kuvo::updates::start(cx);
        }
        // Its menu bar (Quit with ⌘Q among it, and Check for Updates… where it updates itself), and
        // quitting as its window closes (it has only the one). The first Quit, on a Mac whose Kuvo
        // stays at work in the menu bar, says so first (`kuvo::quit_note`, answered in
        // `app_menu`), remembered in your settings.
        kuvo::app_menu::init(cx);
        cx.on_window_closed(|cx, _| {
            // (The small window beside System Settings isn't the app's own.)
            if !cx.windows().iter().any(|window| window.downcast::<Home>().is_some() || window.downcast::<Launch>().is_some()) {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1240.), px(820.)), cx);
        // (One that restarted is where it was, and asks for the front only if it was there.)
        let front = reopened.as_ref().is_none_or(|reopened| reopened.front);
        let placed = reopened.as_ref().and_then(|reopened| reopened.placed?.bounds());
        let options = WindowOptions {
            focus: front,
            // GPUI owns the custom title bar's hit testing, including double clicks on controls.
            app_owns_titlebar_drag: true,
            #[cfg(target_os = "linux")]
            window_decorations: Some(gpui::WindowDecorations::Client),
            window_bounds: Some(placed.unwrap_or(WindowBounds::Windowed(bounds))),
            titlebar: Some(TitlebarOptions { title: Some("Kuvo".into()), appears_transparent: true, traffic_light_position: Some(point(px(16.), px(16.))) }),
            window_min_size: Some(size(px(720.), px(480.))),
            ..Default::default()
        };
        let opened = if stand_in() && first_run().is_none() {
            let (boxes, first) = stand_in_boxes();
            cx.open_window(options, |window, cx| {
                Theme::init(kuvo::yours::appearance(Appearance::of(window), cx), cx);
                kuvo::yours::follow_system(window);
                #[cfg(target_os = "linux")]
                window.observe_button_layout_changed(|window, _| window.refresh()).detach();
                cx.new(|cx| Home::new(boxes, first, true, window, cx))
            })
            .map(|window| {
                window
                    .update(cx, |home, window, cx| {
                        let landing = home.workspace().read(cx).landing().focus_handle(cx);
                        window.focus(&landing, cx);
                    })
                    .ok();
            })
        } else {
            // This computer's Kuvo, set up where it isn't yet, then the app.
            let opens = if stand_in() {
                stand_in_opens()
            } else {
                kuvo::usage_note::launched(launched, cx);
                opens()
            };
            cx.open_window(options, |window, cx| {
                Theme::init(kuvo::yours::appearance(Appearance::of(window), cx), cx);
                kuvo::yours::follow_system(window);
                #[cfg(target_os = "linux")]
                window.observe_button_layout_changed(|window, _| window.refresh()).detach();
                cx.new(|cx| Launch::new(opens, true, window, cx))
            })
            .map(|_| ())
        };
        opened.expect("open Kuvo's window");
        if front {
            cx.activate(true);
        }
    });
}


/// This opening of the installed app, noted while its version proves itself.
#[cfg(not(target_os = "macos"))]
struct Opening(kuvo_installed_app::App);

#[cfg(not(target_os = "macos"))]
impl Opening {
    fn begin() -> Option<Self> {
        if !kuvo::reopen::has_screen() {
            return None;
        }
        let own = std::env::current_exe().ok()?;
        let app = kuvo_installed_app::App::around(&own)?;
        let version = app.version_of(&own)?;
        if let Err(error) = app.note_began(&version) {
            eprintln!("Kuvo couldn’t note that it opens: {error}");
        }
        Some(Self(app))
    }

    fn end(&self) {
        kuvo::reopen::came_back();
        let _ = self.0.note_ended();
    }
}

/// Asks the installer this build carries what this computer holds (`status`: it sets up, moves and
/// starts nothing, and writes only its own staging in the box's home, `updates/install`), and
/// prints its steps and its answer as they are. 0 where it answered;
/// 1 where this build carries none or may not run it, or it gave no answer.
fn install_status() -> i32 {
    use kuvo_box::install::{Progress, Ran, Verb};
    let installer = match opens().installer {
        Ok(installer) => installer,
        Err(why) => {
            eprintln!("{}", why.0);
            return 1;
        }
    };
    println!("app: {} ({})", installer.carried().bundle.display(), installer.carried().id);
    println!("home: ~/{}", installer.root());
    let ran = installer.run(Verb::Status, &mut |progress| {
        if let Progress::Step(step) = progress {
            println!("step: {}", step.title.unwrap_or(step.step));
        }
    });
    match ran {
        Ran::Answered { exit, answer } => {
            let word = |said: Option<String>| said.unwrap_or_else(|| "none".into());
            println!("exit: {exit}");
            if let Some(result) = answer.result {
                println!("result: {result}");
            }
            println!("verdict: {}", word(answer.verdict));
            println!("verb: {}", word(answer.verb));
            if let Some(message) = answer.message {
                println!("message: {message}");
            }
            0
        }
        Ran::Broken(why) => {
            eprintln!("{why}");
            1
        }
    }
}

/// Sets up this computer's Kuvo where it isn't yet and reaches it, as the window does, printing
/// each step: the installer's `status` and what it names, then this computer's Kuvo answering
/// within a minute. 0 where it answered; 1 with why, where it didn't.
fn selftest() -> i32 {
    use kuvo_box::install::{End, Progress};
    println!("kuvo: {} ({})", kuvo::updates::version(), kuvo_box::this_app::commit().unwrap_or(env!("KUVO_BUILD_COMMIT")));
    let opens = opens();
    let installer = match opens.installer {
        Ok(installer) => installer,
        Err(why) => {
            println!("failed: {}", why.0);
            return 1;
        }
    };
    println!("release: {}", installer.carried().release.display());
    let outcome = installer.set_up(&mut |progress| match progress {
        Progress::Asking => println!("step: asking"),
        Progress::Running { verb, verdict, .. } => println!("step: {} ({})", verb.word(), verdict.unwrap_or_default()),
        Progress::Step(step) => println!("step: {}", step.title.unwrap_or(step.step)),
    });
    println!("setup: {:?} {}", outcome.end, outcome.verdict.as_deref().unwrap_or("none"));
    if !matches!(outcome.end, End::Attach | End::Started) {
        println!("failed: {}", outcome.message.unwrap_or_else(|| "it wasn't set up".into()));
        return 1;
    }
    let started = std::time::Instant::now();
    loop {
        let why = match (opens.attach)() {
            Ok((boxes, first)) if boxes.nearest().is_some() => match first.connect() {
                Ok(info) => {
                    println!("attached: {} ({}, engine {})", info.name, info.kind, info.engine.as_deref().unwrap_or("not running"));
                    println!("ok");
                    return 0;
                }
                Err(error) => error.to_string(),
            },
            Ok(_) => "this computer's Kuvo isn't among them".to_owned(),
            Err(why) => why,
        };
        if started.elapsed() > std::time::Duration::from_secs(60) {
            println!("failed: {why}");
            return 1;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

#[cfg(target_os = "macos")]
fn updater_status() -> i32 {
    kuvo::updates::sparkle::status()
}

#[cfg(not(target_os = "macos"))]
fn updater_status() -> i32 {
    eprintln!("This build has no updater of its own.");
    1
}

/// This app among the others for its Kuvo home: the first, hearing what later launches hand it;
/// none where it couldn't tell (it runs as it is). Another being first, what this launch was
/// opened with goes to it, and this one ends here.
#[cfg(not(target_os = "macos"))]
fn one_app(arguments: &[String]) -> Option<async_channel::Receiver<Vec<String>>> {
    let folder = your_settings()?.parent()?.to_owned();
    match kuvo::one_app::claim(&folder, arguments) {
        kuvo::one_app::Claim::First(handed) => {
            links_here();
            Some(handed)
        }
        kuvo::one_app::Claim::Handed => std::process::exit(0),
        kuvo::one_app::Claim::Alone(why) => {
            eprintln!("Kuvo couldn’t check whether it’s open already ({why}); opening anyway.");
            None
        }
    }
}

/// Windows: `kuvo-code://` links opened by this app where nothing opens them, or what did is gone
/// (an app moved or deleted), as a Mac's app has its own: only an installed app (one that carries
/// a release), and only for the account's own home, never a test's.
#[cfg(not(target_os = "macos"))]
fn links_here() {
    if !cfg!(windows) || !kuvo_box::place::home_is_the_accounts() {
        return;
    }
    let Ok(executable) = std::env::current_exe() else { return };
    if kuvo_box::install::carried(&executable).is_none() {
        return;
    }
    let gone = kuvo::link_handler::registered().is_none_or(|command| !kuvo::link_handler::opens_a_program(&command));
    if gone && let Err(error) = kuvo::link_handler::register(&executable) {
        eprintln!("kuvo-code links couldn’t be registered: {error}");
    }
}

/// The app's window in front, as it is when it's opened again.
#[cfg(not(target_os = "macos"))]
fn to_front(cx: &mut App) {
    for window in cx.windows() {
        if window.downcast::<Home>().is_some() || window.downcast::<Launch>().is_some() {
            window.update(cx, |_, window, _| window.activate_window()).ok();
        }
    }
    cx.activate(true);
}

/// Registers this app for `kuvo-code://` links (`--register-links`), or takes its registration out
/// (`--unregister-links`), saying what it did. 0 where it did; 1 where it couldn't.
fn link_handler(verb: &str) -> i32 {
    let Ok(executable) = std::env::current_exe() else {
        eprintln!("Kuvo couldn’t find where it’s installed.");
        return 1;
    };
    let done = if verb == "--register-links" { kuvo::link_handler::register(&executable).map(|()| "registered") } else { kuvo::link_handler::unregister(&executable).map(|taken| if taken { "unregistered" } else { "not registered by this copy" }) };
    // (Said where there's somewhere to say it: an installer may start it with no console.)
    use std::io::Write as _;
    match done {
        Ok(said) => {
            let _ = writeln!(std::io::stdout(), "kuvo-code links: {said}");
            0
        }
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "kuvo-code links couldn’t be changed: {error}");
            1
        }
    }
}

/// Removes Kuvo from this PC, as its own Kuvo does it, or the box's program this app carries.
#[cfg(windows)]
fn uninstall() -> i32 {
    let arguments = arguments();
    let this = kuvo::uninstall::ThisPc::of_this_app()
        .ok_or_else(|| "Some of Kuvo’s files are missing. Run Kuvo’s setup again, then uninstall it.".to_owned());
    kuvo::uninstall::run(&arguments, this, your_settings())
}

#[cfg(target_os = "linux")]
fn forget_key() -> i32 {
    let Some(home) = kuvo_box::place::home_folder() else { return 1 };
    // (It's named after the home folder as that was written: through a link, maybe, or as it is.)
    let real = home.canonicalize().ok().filter(|real| *real != home);
    let forgotten = [Some(home), real].into_iter().flatten().all(|home| linux_keeper(&home, kuvo_box::install::REAL_ROOT, kuvo_box::install::REAL_APP).forget_kept());
    i32::from(!forgotten)
}

#[cfg(target_os = "linux")]
fn linux_keeper(home: &std::path::Path, root: &str, app_id: &str) -> kuvo::keeper::LinuxKeeper {
    kuvo::keeper::LinuxKeeper::new(format!("{app_id}.desktop:{}", home.join(root).display()), &kuvo::keeper::folder_of(home, root))
}

/// What it was asked to do: what follows its name, or a link alone where one opened it.
fn arguments() -> Vec<String> {
    kuvo::link_handler::given(std::env::args().skip(1))
}

/// Whether it's run against the made-up box (`--stand-in`, with the `stand-in` feature).
fn stand_in() -> bool {
    cfg!(feature = "stand-in") && arguments().into_iter().any(|argument| argument == "--stand-in")
}

/// How this build sets up and reaches this computer's Kuvo: the installer the app's bundle
/// carries (none for a build run outside one, which only attaches), and its own folders. Kuvo
/// itself keeps to `~/.kuvo-code`; a copy of the app (a demo's) to the root it's given
/// (`KUVO_DEMO_MACHINE_ROOT`, a folder's name in your home folder) and its own bundle ID.
fn opens() -> Opens {
    let demo_root = std::env::var("KUVO_DEMO_MACHINE_ROOT").ok();
    let home = kuvo_box::place::home_folder().unwrap_or_default();
    let installer = std::env::current_exe().map_err(|_| kuvo_box::install::OnlyAttaches("Kuvo couldn’t find where it’s installed.".into())).and_then(|executable| Installer::for_app(&executable, demo_root.as_deref(), &home));
    // Whose folders and keys this build keeps to: a copy of the app never the real Kuvo's.
    let names = std::env::current_exe().ok().and_then(|executable| kuvo_box::install::names_for(&executable, demo_root.as_deref(), &home));
    Opens {
        waits_within: kuvo::launch::WAITS_WITHIN,
        installer,
        attach: Arc::new(move || match &names {
            Some(names) => your_boxes(&names.root, &names.app_id),
            None => Err("This copy of Kuvo has no folder of its own to use.".to_owned()),
        }),
    }
}

/// Where your settings are kept: `settings.json` in this build's own folder (`~/.kuvo-code/desktop`;
/// a copy of the app's in its own root), none where it has no folder of its own.
fn your_settings() -> Option<PathBuf> {
    let demo_root = std::env::var("KUVO_DEMO_MACHINE_ROOT").ok();
    let home = kuvo_box::place::home_folder()?;
    let names = kuvo_box::install::names_for(&std::env::current_exe().ok()?, demo_root.as_deref(), &home)?;
    Some(kuvo::keeper::folder_of(&home, &names.root).join(kuvo::yours::FILE))
}

/// Your boxes: the one on this computer (the nearest), and every other of your computers, each
/// reached directly as a paired device. With none here, the computers kept from the last run; with
/// neither, why the window has nothing to show.
fn your_boxes(root: &str, app_id: &str) -> Result<(Boxes, BoxClient), String> {
    let home = kuvo_box::place::home_folder().unwrap_or_default();
    let found = kuvo_box::place::this_mac_of(&home, root, app_id).ok_or_else(|| format!("Kuvo isn't set up on {}.", kuvo_box::place::LOCAL_LABEL)).and_then(|found| kuvo_box::place::server(&found, kuvo_box::place::LOCAL_LABEL).map_err(|error| error.to_string()));
    #[cfg(target_os = "macos")]
    let keeper: Arc<dyn kuvo_box::link::Keeper> = Arc::new(kuvo::keeper::Keychain::new(format!("{app_id}.desktop")));
    // (Windows: one credential for each Kuvo home, so a test's never takes the real one's.)
    #[cfg(windows)]
    let keeper: Arc<dyn kuvo_box::link::Keeper> = Arc::new(kuvo::keeper::CredentialManager::new(format!("{app_id}.desktop:{}", home.join(root).display())));
    #[cfg(target_os = "linux")]
    let keeper: Arc<dyn kuvo_box::link::Keeper> = Arc::new(linux_keeper(&home, root, app_id));
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let keeper: Arc<dyn kuvo_box::link::Keeper> = Arc::new(kuvo::keeper::PrivateFile::new(kuvo::keeper::folder_of(&home, root).join("identity")));
    let (nearest, missing) = match found {
        Ok(server) => (Some(Arc::new(server) as Arc<dyn Transport>), None),
        Err(why) => (None, Some(why)),
    };
    let boxes = kuvo::keeper::boxes(&home, root, nearest, keeper, Arc::new(WebSocketDial));
    // The nearest box; with none here, the first of your computers the last run kept.
    let first = boxes.nearest().or_else(|| boxes.rows().iter().find(|row| row.usable()).and_then(|row| boxes.client(row.key())));
    first.map(|first| (boxes, first)).ok_or_else(|| missing.unwrap_or_else(|| format!("Kuvo isn't set up on {}.", kuvo_box::place::LOCAL_LABEL)))
}

/// The made-up box. Its other computers are made up too, reached as it says (no relay, no key).
#[cfg(feature = "stand-in")]
fn stand_in_boxes() -> (Boxes, BoxClient) {
    use kuvo::stand_in::{Replies, StandIn};
    answering(StandIn::new(Replies::Live))
}

#[cfg(feature = "stand-in")]
fn answering(stand_in: kuvo::stand_in::StandIn) -> (Boxes, BoxClient) {
    let boxes = kuvo::home::stand_in_boxes(stand_in);
    let first = boxes.nearest().expect("the stand-in is the nearest box");
    (boxes, first)
}

/// With `--first-run <name>`, how the made-up computer stands as the app is first opened on it.
fn first_run() -> Option<String> {
    let mut arguments = arguments().into_iter().skip_while(|argument| argument != "--first-run");
    arguments.next().map(|_| arguments.next().unwrap_or_else(|| "crowded".into()))
}

/// The app's first minutes on a made-up computer: its made-up installer takes about as long as a
/// real one, and then the made-up box answers. `moving`: it moves an earlier Kuvo Code there;
/// `stopped`: it can't set it up.
#[cfg(feature = "stand-in")]
fn stand_in_opens() -> Opens {
    use kuvo::stand_in::{Replies, StandIn, first_run::Scenario};
    use kuvo_box::install::{OnlyAttaches, stand_in::Bundle};
    let name = first_run().unwrap_or_default();
    let scenario = match name.as_str() {
        "moving" | "stopped" => Scenario::Nothing,
        name => Scenario::named(name).unwrap_or_else(|| {
            eprintln!("There's no first run “{name}”. Use nothing, mixed, all-ready, crowded, running, moving or stopped.");
            std::process::exit(2);
        }),
    };
    let folder = std::env::temp_dir().join(format!("kuvo-first-run-{}", std::process::id()));
    let bundle = Bundle::make(&folder, "run.kuvo.code.trial.first-run");
    let steps = ["Checking this computer", "Copying your sessions and settings", "Bringing your sessions up to date", "Checking nothing is missing", "Finishing up"];
    let step = |(ix, title): (usize, &&str)| format!(r#"{{"step":"step{ix}","title":"{title}","index":{},"of":{}}}"#, ix + 1, steps.len());
    let moves: Vec<String> = steps.iter().enumerate().map(step).chain([r#"{"result":"done","verdict":"ours","started":true,"status":{}}"#.into()]).collect();
    bundle.takes("status", 0.7).takes("new", 1.8).takes("move", 2.5);
    if name == "moving" {
        let listed: Vec<String> = steps.iter().enumerate().map(|(ix, title)| format!(r#"{{"step":"step{ix}","title":"{title}"}}"#)).collect();
        bundle.says("status", None, 0, &[&format!(r#"{{"verdict":"app-07","verb":"move","status":{{"steps":[{}]}}}}"#, listed.join(","))]);
    } else {
        bundle.says("status", None, 0, &[r#"{"verdict":"fresh","verb":"new","status":{}}"#]);
    }
    bundle.says("move", None, 0, &moves.iter().map(String::as_str).collect::<Vec<_>>());
    bundle.says("new", None, 0, &[r#"{"step":"engine"}"#, r#"{"result":"done","verdict":"ours","started":true,"status":{}}"#]);
    if name == "stopped" {
        bundle.says("new", None, 1, &[r#"{"step":"engine"}"#, r#"{"result":"failed","message":"This computer is offline, so Kuvo’s engine can’t be downloaded. Connect to the internet, then try again."}"#]);
    }
    // (Its script needs a shell to run it: elsewhere the box is there at once.)
    let installer = if cfg!(unix) { Installer::for_app(&bundle.executable(), Some(".kuvo-trial-first-run"), &folder) } else { Err(OnlyAttaches(String::new())) };
    let stand_in = if name == "moving" { StandIn::new(Replies::Live) } else { StandIn::first_run(Replies::Live, kuvo::time::now_ms(), scenario) };
    let attach = move || if name == "stopped" { Err("Kuvo isn’t running on this computer.".into()) } else { Ok(answering(stand_in.clone())) };
    Opens { installer, attach: Arc::new(attach), waits_within: kuvo::launch::WAITS_WITHIN }
}

#[cfg(not(feature = "stand-in"))]
fn stand_in_opens() -> Opens {
    unreachable!("built without the stand-in box")
}

/// A made-up updater for the stand-in's app: it updates itself, and was last checked an hour ago.
#[cfg(feature = "stand-in")]
fn stand_in_updates(cx: &mut App) -> gpui::Entity<Updates> {
    let updater = kuvo::updates::stand_in::StandIn::new(kuvo::updates::version(), Some(kuvo::time::now_ms() - 3_600_000.0));
    Updates::install(std::rc::Rc::new(updater), None, cx)
}

#[cfg(not(feature = "stand-in"))]
fn stand_in_updates(cx: &mut App) -> gpui::Entity<Updates> {
    kuvo::updates::start(cx)
}

#[cfg(not(feature = "stand-in"))]
fn stand_in_boxes() -> (Boxes, BoxClient) {
    unreachable!("built without the stand-in box")
}
