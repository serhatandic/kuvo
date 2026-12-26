//! The shell installer hands signed Rust media to the existing released-app move.

use std::{
    cell::Cell,
    ffi::OsStr,
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use kuvo_keeper::{
    left_running,
    mac_helper::LaunchAgent,
    manifest::{SignedRelease, update_keys},
    staging::{self, MAX_ENVELOPE},
};
use kuvo_move::{install::{self, Verb, Verdict}, mac::fresh};
use kuvo_os::platform::{Account, Platform};
use kuvo_store::{files, home::Home, locks};
use kuvo_setup::wipe::ReinstallReceipt;
use serde_json::{Value, json};

/// How long what changes Kuvo here has to end before this says it's in the way.
const CHANGING: Duration = Duration::from_secs(90);
/// How long a first start after a move may bring data over before starting fresh is offered.
const FIRST_START: Duration = Duration::from_secs(30 * 60);
/// Held while this puts a release or a home in place.
const LOCK: &str = ".install-media.lock";
/// How long `status` may hold that, to see whether it's held.
const LOOKED_AT: Duration = Duration::from_secs(3);
const STARTS_ONLY_THERE: &str = "It's made, and starts by itself only in ~/.kuvo-code.";

/// What the installer was asked to do on this Mac.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Asked {
    Move,
    New,
    /// A new Kuvo beside an earlier one's data, whose move failed.
    Fresh,
}

/// The exit, and the answer the installer prints last.
type Answered = Result<(u8, Value), Box<dyn std::error::Error>>;

pub fn run(source: &OsStr, root: &OsStr, bundle: &OsStr, asked: Asked) -> ExitCode {
    let (source, root, bundle) = (Path::new(source), Path::new(root), Path::new(bundle));
    let mut done = install(source, root, bundle, asked);
    if asked != Asked::Move
        && done.as_ref().is_err_and(|error| disk_is_full(error.as_ref()))
        && Place::of(root, bundle).is_ok_and(|place| {
            (asked == Asked::Fresh || fresh::starting_fresh(&place.home)) && fresh::make_room(&place.home).unwrap_or(false)
        })
    {
        done = install(source, root, bundle, asked);
    }
    let (code, mut answer) = done.unwrap_or_else(|error| {
        let message = said(error);
        (1, json!({"result":"failed", "message":message}))
    });
    if code != 0 && let Ok(place) = Place::of(root, bundle) {
        let begun = fresh::starting_fresh(&place.home);
        if (begun || asked == Asked::Fresh)
            && answer["message"] == kuvo_move::DISK_FULL
            && let Ok(missing @ 1..) = missing_room(source, &place)
        {
            answer["message"] = format!("This computer’s disk is full, so Kuvo couldn’t be set up. Free up {} on {}, then try again.",
                kuvo_setup::leaving::size_words(missing), disk_name(place.home.root())).into();
        }
        // (Asked for a new one, nothing of an earlier Kuvo Code's failed to move.)
        if asked != Asked::New
            && answer["result"] != "waits"
            && answer["download"].is_null()
            && (asked == Asked::Move || answer["result"] == "failed" || fresh::tried(&place.home))
            && let Some(offer) = place.fresh_offer()
        {
            answer["startFresh"] = offer;
            // (For `status`, and for what's asked next. One that never got as far as trying failed too.)
            if asked == Asked::Move && let Err(error) = fresh::note_tried(&place.home) {
                eprintln!("Noting that the move failed: {error}");
            }
        }
    }
    // (A client that stopped reading changes nothing here.)
    let _ = writeln!(io::stdout().lock(), "{answer}");
    ExitCode::from(code)
}

fn disk_is_full(error: &(dyn std::error::Error + 'static)) -> bool {
    let error = match error.downcast_ref::<kuvo_move::Error>() {
        Some(kuvo_move::Error::Io(error)) => Some(error),
        _ => error.downcast_ref::<io::Error>(),
    };
    error.is_some_and(|error| matches!(error.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded))
}

/// How much room is missing on the home's disk for a new Kuvo: its release, unpacked as it's made, set up
/// and selected, and what it writes as it starts.
fn missing_room(source: &Path, place: &Place) -> io::Result<u64> {
    let (signed, _) = verified(source, &release_keys(place.real))?;
    let mut pack = fs::File::open(source.join(signed.pack_for(kuvo_keeper::manifest::local_target()?)?.filename()?))?;
    // (A gzip file ends with its size unpacked.)
    let mut size = [0; 4];
    pack.seek(io::SeekFrom::End(-4))?;
    pack.read_exact(&mut size)?;
    let needed = u64::from(u32::from_le_bytes(size)) * 3 + 50_000_000;
    let folder = if place.home.root().is_dir() { place.home.root() } else { &place.profile };
    Ok(needed.saturating_sub(kuvo_os::platform::available_space(folder)?))
}

/// The disk a folder is on, by the name Finder shows.
fn disk_name(folder: &Path) -> String {
    let named = folder.canonicalize().ok().and_then(|folder| Some(folder.strip_prefix("/Volumes").ok()?.iter().next()?.to_string_lossy().into_owned()));
    let boot = || {
        fs::read_dir("/Volumes").ok()?.flatten().find(|volume| fs::read_link(volume.path()).is_ok_and(|to| to == Path::new("/")))
            .map(|volume| volume.file_name().to_string_lossy().into_owned())
    };
    named.or_else(boot).unwrap_or_else(|| "this Mac’s disk".into())
}

/// An error in words for a person: one of Kuvo's own is in them already, the system's isn't.
fn said(error: Box<dyn std::error::Error>) -> String {
    match error.downcast::<kuvo_move::Error>().map_err(|error| error.downcast::<io::Error>()) {
        Ok(error) => error.said(),
        Err(Ok(error)) => kuvo_move::Error::Io(*error).said(),
        Err(Err(error)) => error.to_string(),
    }
}

/// Whose Kuvo an app sets up, and where.
struct Place {
    home: Home,
    /// The home folder it's in, and the account's own.
    profile: PathBuf,
    system: PathBuf,
    /// The app's bundle ID, and its folder, where an earlier Kuvo Code kept everything.
    id: String,
    app: PathBuf,
    /// This account's own Kuvo, not a copy's.
    real: bool,
}

impl Place {
    fn of(root: &Path, bundle: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let account = Account::current()?;
        let profile = account
            .home_folder(Platform::Mac, &std::env::vars_os().collect())?
            .canonicalize()?;
        let system = account.home.canonicalize()?;
        let target = profile.join(root);
        let real = install::same_mac_home(&target, &system.join(".kuvo-code"));
        let id = kuvo_move::mac::bundle_id(bundle)?;
        if real != (id == "run.kuvo.code") {
            return Err(io::Error::other(if real {
                "Only Kuvo itself sets up ~/.kuvo-code: a copy of it keeps a folder of its own."
            } else {
                "Kuvo itself sets up ~/.kuvo-code only."
            })
            .into());
        }
        let app = profile.join("Library/Application Support").join(&id);
        Ok(Self { home: Home::new(target)?, profile, system, id, app, real })
    }

    fn agent(&self) -> Option<LaunchAgent> {
        LaunchAgent::for_account(&self.profile, self.real)
    }

    fn fresh_offer(&self) -> Option<Value> {
        fresh_offer(&self.home, &self.app, &self.profile)
    }
}

/// Whether an installer is at work here: what it does hasn't failed.
pub fn installing(home: &Home) -> bool {
    let lock = home.updates().join(LOCK);
    lock.exists() && locks::try_file_lock(&lock).is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
}

/// What the app asks before it starts fresh, where that's possible (`startFresh`): said with every answer
/// that went no further, and by `status`, for an app whose installer was stopped. `app`: the earlier app's
/// folder.
pub fn fresh_offer(home: &Home, app: &Path, account: &Path) -> Option<Value> {
    // (A first start that brings data over to its version is waited for, but not for ever.)
    let first_start = fresh::never_up(home)
        .is_some_and(|since| since.elapsed().is_ok_and(|since| since < FIRST_START) && kuvo_keeper::silence::bringing_data_over(home));
    if first_start || kuvo_keeper::updater::switching(home) {
        return None;
    }
    serde_json::to_value(fresh::offer(home, app, account)?).ok()
}

fn install(source: &Path, root: &Path, bundle: &Path, asked: Asked) -> Answered {
    if root.file_name() != Some(root.as_os_str()) || !source.is_absolute() || !bundle.is_absolute()
    {
        return Err(io::Error::other("The release, app or Kuvo home has an invalid path.").into());
    }
    let place = Place::of(root, bundle)?;
    let Place { home, profile, system, id: app_id, app, real } = &place;
    let (real, restart) = (*real, asked == Asked::New);
    // (Asked for and cut short: whatever is asked next goes on with it.)
    let fresh = asked == Asked::Fresh || fresh::starting_fresh(home);
    if !fresh && let Some(answer) = super::refused_install_attempt(home) {
        return Ok((1, answer));
    }
    // (A removal that's under way ends first, and so does Kuvo's stop where its app was deleted.)
    let changing = kuvo_setup::leaving::changing_on_a_mac(home.root(), CHANGING)?;
    if changing.is_none() {
        return Ok((4, json!({"result":"waits", "verdict":"waits",
            "message":"Kuvo is being installed or removed on this Mac already. Wait until that’s done, then try again."})));
    }
    let wipe = kuvo_setup::wipe::installer_wipe(home.root(), false)?;
    if wipe.waiting() {
        return Ok(wipe_waiting(home, restart));
    }
    super::finish_earlier_removal(kuvo_setup::leaving::finish_left_held(home.root()));
    if fresh {
        return start_fresh(source, bundle, &place, wipe.receipt());
    }
    let before = install::judge(home, Some(app), Platform::Mac, None)?;
    if let Some(message) = before.unreadable_move() {
        return Ok((1, json!({"result":"refused", "message":message})));
    }
    let declined = match (restart, before.verdict) {
        (_, Verdict::Waits) => Some((4, "waits", "Another move is under way.")),
        (false, Verdict::Machine) => Some((
            1,
            "refused",
            "This Mac is set up as one of your machines already: Kuvo uses what's here.",
        )),
        (true, Verdict::Machine) => Some((
            1,
            "refused",
            "This computer is set up as one of your machines already: Kuvo uses what's here.",
        )),
        (false, Verdict::Two) => Some((1, "refused", install::TWO_HOMES_MOVE)),
        (true, Verdict::Two) => Some((
            1,
            "refused",
            "This Mac is set up as one of your machines, and has an earlier Kuvo Code's sessions too: both stay as they are.",
        )),
        (true, Verdict::App07 | Verdict::AppBox) => Some((
            1,
            "refused",
            "This Mac already has your Kuvo sessions and settings. Move them to their new folder instead.",
        )),
        (false, Verdict::Fresh) => Some((
            1,
            "refused",
            "There's nothing of an earlier Kuvo Code's on this Mac to move.",
        )),
        (_, Verdict::Back) => Some((
            1,
            "refused",
            "Your sessions on this Mac were moved back. You can move them to Kuvo again when you’re ready.",
        )),
        (true, Verdict::Moving) => Some((
            1,
            "refused",
            "Kuvo is moving your sessions to their new place on this Mac: that's finished first.",
        )),
        (true, Verdict::Stuck) => Some((
            1,
            "refused",
            "Kuvo was moving your sessions to their new place on this Mac and stopped part way: that's finished first.",
        )),
        (true, Verdict::Fresh | Verdict::Ours)
        | (
            false,
            Verdict::Ours | Verdict::App07 | Verdict::AppBox | Verdict::Moving | Verdict::Stuck,
        ) => None,
    };
    if let Some((code, result, message)) = declined {
        return Ok((code, json!({"result":result, "verdict":before.verdict, "message":message, "status":before.status})));
    }
    let keys = release_keys(real);
    let verified = || verified(source, &keys);
    if restart && before.verdict == Verdict::Ours {
        files::create_private_dirs(&home.updates())?;
        let _lock = locks::file_lock_within(&home.updates().join(LOCK), LOOKED_AT)?;
        if kuvo_setup::wipe::installer_wipe(home.root(), false)?.waiting() {
            return Ok(wipe_waiting(home, restart));
        }
        if fs::symlink_metadata(home.bin()).is_ok_and(|entry| entry.is_dir())
            && home.bin().join("kuvo-box").is_file()
        {
            let (signed, envelope) = verified()?;
            staging::select_install(home, &signed, source, &envelope)?;
        }
        // (Remove Kuvo turned it off here and kept its data: it's on again.)
        let off = home.run().join("off");
        let was_off = off.exists();
        files::remove_file_synced(&off)?;
        let launched = LaunchAgent::for_account(profile, real)
            .map(|agent| agent.start(home, app_id))
            .transpose();
        if launched.is_err() && was_off {
            files::write_secret(&off, b"")?;
        }
        let launched = launched?;
        kuvo_setup::leaving::taken_up(home.root())?;
        if launched.is_some()
            && let Some(receipt) = wipe.receipt()
        {
            kuvo_setup::wipe::finish_reinstall(home.root(), receipt)?;
        }
        files::remove_tree_synced(&home.updates().join("install"))?;
        return Ok((0, json!({"result":"nothing", "verdict":before.verdict, "status":before.status,
            "started":launched.is_some(),
            "message":launched.map_or(STARTS_ONLY_THERE, |started| started.message())})));
    }
    if !restart && before.verb != Some(Verb::Move) {
        let ours = before.verdict == Verdict::Ours;
        return Ok((u8::from(!ours), json!({"result":if ours {"nothing"} else {"refused"}, "verdict":before.verdict})));
    }
    let (signed, envelope) = verified()?;
    // A release past 0.8.0 starts only a Mac that never had Kuvo: an earlier Kuvo Code's sessions
    // move with 0.8.0, and nothing newer opens them first (kuvo_keeper::stone). The app offers
    // 0.8.0's disk image, which moves them and then updates itself.
    // (A Mac past 0.8.0 that's behind a later stop is offered that one's.)
    let behind = kuvo_keeper::stone::required_first(home, &signed, &keys);
    if signed.requires().is_some()
        && (before.verdict != Verdict::Fresh
            || (kuvo_move::mac::unfinished_install(home)?.is_none() && behind.is_some()))
    {
        let requires = behind.as_ref().map_or(kuvo_keeper::stone::STONE, |behind| &behind.requires);
        return Ok((1, json!({"result":"refused", "verdict":before.verdict, "status":before.status,
            "message":format!("This Mac has an earlier Kuvo Code: it moves to Kuvo {requires} first, then updates to this version."),
            "download":{"label":format!("Download Kuvo {requires}"), "url":kuvo_keeper::stone::mac_installer_url(requires)}})));
    }
    files::create_private_dirs(&home.updates())?;
    let _lock = locks::file_lock_within(&home.updates().join(LOCK), LOOKED_AT)?;
    if kuvo_setup::wipe::installer_wipe(home.root(), false)?.waiting() {
        return Ok(wipe_waiting(home, restart));
    }
    // Kuvo's folder may have been deleted while it ran: what still runs of it would write in this one.
    if before.verdict != Verdict::Ours {
        left_running::stop(home, LaunchAgent::for_account(profile, real).as_ref())?;
    }
    if !restart && let Err(error) = fresh::note_tried(home) {
        eprintln!("Noting that the move is tried: {error}");
    }
    let media = staging::prepare_install(home, &signed, source)?;
    if restart {
        let (result, set_aside) =
            kuvo_move::mac::new_home_from_media(home, &app.join("box"), system, &media, false);
        let mut value = serde_json::to_value(&result)?;
        if let Some(path) = set_aside {
            value["setAside"] = serde_json::to_value(path)?;
        }
        let code = result.exit_code();
        let after = install::judge(home, Some(app), Platform::Mac, None)?;
        value["verdict"] = serde_json::to_value(after.verdict)?;
        if code == 0 {
            staging::select_install(home, &signed, source, &envelope)?;
            if !start(&place, wipe.receipt(), &mut value)? {
                return Ok((1, value));
            }
            files::remove_tree_synced(&home.updates().join("install"))?;
        }
        return Ok((code, value));
    }
    let mut shown = (0, false);
    let mut progress = |step: &Value| {
        // (Further than before, or at a question of macOS's, or past it.)
        let next = (step["index"].as_u64().unwrap_or_default(), !step["waits"].is_null());
        if next.0 > shown.0 || next.0 == shown.0 && next.1 != shown.1 {
            shown = next;
            // The move and its journal outlive a client that stops reading.
            let _ = writeln!(io::stdout().lock(), "{step}");
        }
    };
    progress(&kuvo_move::rehome_progress("plan"));
    let move_result = kuvo_move::mac::Run {
        home,
        account: profile,
        system_account: system,
        bundle,
        release: &media.root().join("release"),
        engine: &media.root().join("engine"),
    }
    .execute(|step| {
        progress(&kuvo_move::rehome_status(home)["progress"]);
        end_here(real, "KUVO_TEST_MOVE_ENDS_AT", &format!("{step:?}"));
    });
    let mut value = serde_json::to_value(&move_result)?;
    if move_result.exit_code() == 0 && let Err(error) = fresh::forget_tried(home) {
        eprintln!("Noting that the move is done: {error}");
    }
    if move_result.exit_code() == 0 && value["result"] == "done" {
        staging::select_install(home, &signed, source, &envelope)?;
        if let Some(agent) = LaunchAgent::for_account(profile, real) {
            progress(&kuvo_move::rehome_progress("settle"));
            match agent.start(home, app_id) {
                Ok(message) => {
                    value["started"] = true.into();
                    value["message"] = message.message().into();
                }
                Err(error) => eprintln!("helper start: {error}"),
            }
        }
    }
    value["verdict"] =
        serde_json::to_value(install::judge(home, Some(app), Platform::Mac, None)?.verdict)?;
    if !real && move_result.exit_code() == 0 && home.updates().join("install").is_dir() {
        files::remove_tree_synced(&home.updates().join("install"))?;
    }
    Ok((move_result.exit_code(), value))
}

fn release_keys(real: bool) -> Vec<String> {
    let key = (!real)
        .then(|| std::env::var("KUVO_TEST_RELEASE_KEY").ok())
        .flatten();
    update_keys(key.as_deref())
}

fn verified(source: &Path, keys: &[String]) -> io::Result<(SignedRelease, Vec<u8>)> {
    let envelope = staging::read_release(&source.join("boxes.json"), MAX_ENVELOPE)?;
    let signed = SignedRelease::verify(&envelope, keys)?;
    Ok((signed, envelope))
}

/// Starts the Kuvo just made, saying how that went in `value`: whether it's to go on.
fn start(place: &Place, wiped: Option<&ReinstallReceipt>, value: &mut Value) -> io::Result<bool> {
    let Some(agent) = place.agent() else {
        value["started"] = false.into();
        value["message"] = STARTS_ONLY_THERE.into();
        return Ok(true);
    };
    match agent.start(&place.home, &place.id) {
        Ok(started) => {
            value["started"] = true.into();
            value["message"] = started.message().into();
            if let Some(receipt) = wiped {
                kuvo_setup::wipe::finish_reinstall(place.home.root(), receipt)?;
            }
            Ok(true)
        }
        Err(error) => {
            value["result"] = "failed".into();
            value["started"] = false.into();
            value["message"] = error.to_string().into();
            Ok(false)
        }
    }
}

/// A new Kuvo beside the data whose move failed ([`fresh`]). Each start with the mark there does all of it
/// again, so it can end anywhere.
fn start_fresh(source: &Path, bundle: &Path, place: &Place, wiped: Option<&ReinstallReceipt>) -> Answered {
    let Place { home, profile, system, app, real, .. } = place;
    let refused = |message: &str| Ok((1, json!({"result":"refused", "message":message})));
    let waited = fresh::never_up(home).is_some();
    if !fresh::starting_fresh(home) && place.fresh_offer().is_none() {
        let judged = install::judge(home, Some(app), Platform::Mac, None)?;
        return if judged.verdict == Verdict::Waits {
            Ok((4, json!({"result":"waits", "verdict":"waits", "message":"Another move is under way.", "status":judged.status})))
        } else {
            refused("Kuvo is set up on this Mac already, so it doesn’t start fresh. Open it again.")
        };
    }
    if !fresh::starting_fresh(home) && !fresh::tried(home) {
        // (Where that can't even be noted, a move that failed couldn't either.)
        fresh::note_tried(home)?;
        fresh::forget_tried(home)?;
        return refused("Kuvo starts fresh only where moving your sessions didn’t work, and that wasn’t tried on this Mac yet. Open it again.");
    }
    // (A damaged copy of the app changes nothing.)
    let (signed, envelope) = verified(source, &release_keys(*real))?;
    files::create_private_dirs(&home.updates())?;
    let _lock = locks::file_lock_within(&home.updates().join(LOCK), LOOKED_AT)?;
    let steps = Cell::new(0);
    let step = || {
        steps.set(steps.get() + 1);
        end_here(*real, "KUVO_TEST_FRESH_ENDS_AT", &steps.get().to_string());
    };
    let install = home.updates().join("install");
    if !fresh::starting_fresh(home) {
        // (There's room for it, or nothing changes. One unpacked for the move may be what's damaged.)
        if missing_room(source, place).is_ok_and(|missing| missing > 0) {
            return Err(io::Error::from(io::ErrorKind::StorageFull).into());
        }
        let there = install.exists();
        match staging::prepare_install(home, &signed, source) {
            Err(error) if !there || disk_is_full(&error) => return Err(error.into()),
            _ => {}
        }
        fresh::ask(home, waited)?;
        step();
    }
    left_running::stop_all(home, place.agent().as_ref())?;
    if fresh::came_up_after_all(home) {
        fresh::done(home)?;
        let mut value = json!({"result":"nothing", "verdict":Verdict::Ours});
        let on = start(place, wiped, &mut value)?;
        return Ok((u8::from(!on), value));
    }
    files::remove_tree_synced(&install)?;
    let media = staging::prepare_install(home, &signed, source)?;
    step();
    let release = media.root().join("release");
    let engine = media.root().join("engine");
    let run = kuvo_move::mac::Run { home, account: profile, system_account: system, bundle, release: &release, engine: &engine };
    fresh::set_aside(&run, app, *real, step)?;
    let (made, _) = kuvo_move::mac::new_home_from_media(home, &app.join("box"), system, &media, true);
    let mut value = serde_json::to_value(&made)?;
    if made.exit_code() != 0 {
        return Ok((made.exit_code(), value));
    }
    step();
    staging::select_install(home, &signed, source, &envelope)?;
    step();
    fresh::bring_machines(home, app);
    step();
    fresh::done(home)?;
    step();
    value["verdict"] = serde_json::to_value(Verdict::Ours)?;
    if !start(place, wiped, &mut value)? {
        return Ok((1, value));
    }
    files::remove_tree_synced(&home.updates().join("install"))?;
    Ok((0, value))
}

/// A test's: this process killed once `step` is on the disk.
fn end_here(real: bool, name: &str, step: &str) {
    if !real && std::env::var(name).is_ok_and(|at| at == step) {
        let _ = std::process::Command::new("/bin/kill").args(["-KILL", &std::process::id().to_string()]).status();
        std::thread::sleep(Duration::from_secs(10));
    }
}

fn wipe_waiting(home: &Home, restart: bool) -> (u8, Value) {
    (4, json!({"result":"waits", "verdict":"waits",
        "message":if restart {super::WIPE_WAIT} else {"Another move is under way."},
        "status":kuvo_move::rehome_status(home)}))
}
