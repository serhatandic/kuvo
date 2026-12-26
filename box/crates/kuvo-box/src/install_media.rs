//! The shell installer hands signed Rust media to the existing released-app move.

use std::{
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
    time::Duration,
};

use kuvo_keeper::{
    left_running,
    mac_helper::LaunchAgent,
    manifest::{SignedRelease, update_keys},
    staging::{self, MAX_ENVELOPE},
};
use kuvo_move::install::{self, Verb, Verdict};
use kuvo_os::platform::{Account, Platform};
use kuvo_store::{files, home::Home, locks};
use serde_json::json;

/// How long what changes Kuvo here has to end before this says it's in the way.
const CHANGING: Duration = Duration::from_secs(90);

pub fn run(source: &OsStr, root: &OsStr, bundle: &OsStr, restart: bool) -> ExitCode {
    match move_app(
        Path::new(source),
        Path::new(root),
        Path::new(bundle),
        restart,
    ) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            let message = error
                .downcast_ref::<kuvo_move::Error>()
                .map_or_else(|| error.to_string(), kuvo_move::Error::said);
            println!("{}", json!({"result":"failed", "message":message}));
            ExitCode::FAILURE
        }
    }
}

fn move_app(
    source: &Path,
    root: &Path,
    bundle: &Path,
    restart: bool,
) -> Result<u8, Box<dyn std::error::Error>> {
    if root.file_name() != Some(root.as_os_str()) || !source.is_absolute() || !bundle.is_absolute()
    {
        return Err(io::Error::other("The release, app or Kuvo home has an invalid path.").into());
    }

    let account = Account::current()?;
    let profile = account
        .home_folder(Platform::Mac, &std::env::vars_os().collect())?
        .canonicalize()?;
    let system = account.home.canonicalize()?;
    let target = profile.join(root);
    let real = install::same_mac_home(&target, &system.join(".kuvo-code"));
    let app_id = kuvo_move::mac::bundle_id(bundle)?;
    if real != (app_id == "run.kuvo.code") {
        return Err(io::Error::other(if real {
            "Only Kuvo itself sets up ~/.kuvo-code: a copy of it keeps a folder of its own."
        } else {
            "Kuvo itself sets up ~/.kuvo-code only."
        })
        .into());
    }
    let home = Home::new(target)?;
    if super::refused_install_attempt(&home) {
        return Ok(1);
    }
    // (A removal that's under way ends first, and so does Kuvo's stop where its app was deleted.)
    let changing = kuvo_setup::leaving::changing_on_a_mac(home.root(), CHANGING)?;
    if changing.is_none() {
        println!(
            "{}",
            json!({"result":"waits", "verdict":"waits",
            "message":"Kuvo is being installed or removed on this Mac already. Wait until that’s done, then try again."})
        );
        return Ok(4);
    }
    let wipe = kuvo_setup::wipe::installer_wipe(home.root(), false)?;
    if wipe.waiting() {
        return Ok(wipe_waiting(&home, restart));
    }
    super::finish_earlier_removal(kuvo_setup::leaving::finish_left_held(home.root()));
    let app = profile.join("Library/Application Support").join(&app_id);
    let before = install::judge(&home, Some(&app), Platform::Mac, None)?;
    if let Some(message) = before.unreadable_move() {
        println!("{}", json!({"result":"refused", "message":message}));
        return Ok(1);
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
        println!(
            "{}",
            json!({"result":result, "verdict":before.verdict, "message":message, "status":before.status})
        );
        return Ok(code);
    }
    let key = (!real)
        .then(|| std::env::var("KUVO_TEST_RELEASE_KEY").ok())
        .flatten();
    let keys = update_keys(key.as_deref());
    let verified = || -> io::Result<(SignedRelease, Vec<u8>)> {
        let envelope = staging::read_release(&source.join("boxes.json"), MAX_ENVELOPE)?;
        let signed = SignedRelease::verify(&envelope, &keys)?;
        Ok((signed, envelope))
    };
    if restart && before.verdict == Verdict::Ours {
        files::create_private_dirs(&home.updates())?;
        let _lock = locks::try_file_lock(&home.updates().join(".install-media.lock"))?;
        if kuvo_setup::wipe::installer_wipe(home.root(), false)?.waiting() {
            return Ok(wipe_waiting(&home, restart));
        }
        if fs::symlink_metadata(home.bin()).is_ok_and(|entry| entry.is_dir())
            && home.bin().join("kuvo-box").is_file()
        {
            let (signed, envelope) = verified()?;
            staging::select_install(&home, &signed, source, &envelope)?;
        }
        // (Remove Kuvo turned it off here and kept its data: it's on again.)
        let off = home.run().join("off");
        let was_off = off.exists();
        files::remove_file_synced(&off)?;
        let launched = LaunchAgent::for_account(&profile, real)
            .map(|agent| agent.start(&home, &app_id))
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
        println!(
            "{}",
            json!({"result":"nothing", "verdict":before.verdict, "status":before.status,
                "started":launched.is_some(),
                "message":launched.map_or("It's made, and starts by itself only in ~/.kuvo-code.", |started| started.message())})
        );
        return Ok(0);
    }
    if !restart && before.verb != Some(Verb::Move) {
        let ours = before.verdict == Verdict::Ours;
        println!(
            "{}",
            json!({"result":if ours {"nothing"} else {"refused"}, "verdict":before.verdict})
        );
        return Ok(u8::from(!ours));
    }
    let (signed, envelope) = verified()?;
    // A release past 0.8.0 starts only a Mac that never had Kuvo: an earlier Kuvo Code's sessions
    // move with 0.8.0, and nothing newer opens them first (kuvo_keeper::stone). The app offers
    // 0.8.0's disk image, which moves them and then updates itself.
    // (A Mac past 0.8.0 that's behind a later stop is offered that one's.)
    let behind = kuvo_keeper::stone::required_first(&home, &signed, &keys);
    if signed.requires().is_some()
        && (before.verdict != Verdict::Fresh
            || (kuvo_move::mac::unfinished_install(&home)?.is_none() && behind.is_some()))
    {
        let requires = behind.as_ref().map_or(kuvo_keeper::stone::STONE, |behind| &behind.requires);
        println!(
            "{}",
            json!({"result":"refused", "verdict":before.verdict, "status":before.status,
                "message":format!("This Mac has an earlier Kuvo Code: it moves to Kuvo {requires} first, then updates to this version."),
                "download":{"label":format!("Download Kuvo {requires}"), "url":kuvo_keeper::stone::mac_installer_url(requires)}})
        );
        return Ok(1);
    }
    files::create_private_dirs(&home.updates())?;
    let _lock = locks::try_file_lock(&home.updates().join(".install-media.lock"))?;
    if kuvo_setup::wipe::installer_wipe(home.root(), false)?.waiting() {
        return Ok(wipe_waiting(&home, restart));
    }
    // Kuvo's folder may have been deleted while it ran: what still runs of it would write in this one.
    if before.verdict != Verdict::Ours {
        left_running::stop(&home, LaunchAgent::for_account(&profile, real).as_ref())?;
    }
    let media = staging::prepare_install(&home, &signed, source)?;
    if restart {
        let (result, set_aside) =
            kuvo_move::mac::new_home_from_media(&home, &app.join("box"), &system, &media);
        let mut value = serde_json::to_value(&result)?;
        if let Some(path) = set_aside {
            value["setAside"] = serde_json::to_value(path)?;
        }
        let code = result.exit_code();
        let after = install::judge(&home, Some(&app), Platform::Mac, None)?;
        value["verdict"] = serde_json::to_value(after.verdict)?;
        if code == 0 {
            staging::select_install(&home, &signed, source, &envelope)?;
            match LaunchAgent::for_account(&profile, real) {
                Some(agent) => match agent.start(&home, &app_id) {
                    Ok(started) => {
                        value["started"] = true.into();
                        value["message"] = started.message().into();
                        if let Some(receipt) = wipe.receipt() {
                            kuvo_setup::wipe::finish_reinstall(home.root(), receipt)?;
                        }
                    }
                    Err(error) => {
                        value["result"] = "failed".into();
                        value["started"] = false.into();
                        value["message"] = error.to_string().into();
                        println!("{value}");
                        return Ok(1);
                    }
                },
                None => {
                    value["started"] = false.into();
                    value["message"] =
                        "It's made, and starts by itself only in ~/.kuvo-code.".into();
                }
            }
            files::remove_tree_synced(&home.updates().join("install"))?;
        }
        println!("{value}");
        return Ok(code);
    }
    let mut shown = 0;
    let mut progress = |step: &serde_json::Value| {
        if let Some(index) = step["index"].as_u64().filter(|index| *index > shown) {
            shown = index;
            // The move and its journal outlive a client that stops reading.
            let _ = writeln!(io::stdout().lock(), "{step}");
        }
    };
    progress(&kuvo_move::rehome_progress("plan"));
    let move_result = kuvo_move::mac::Run {
        home: &home,
        account: &profile,
        system_account: &system,
        bundle,
        release: &media.root().join("release"),
        engine: &media.root().join("engine"),
    }
    .execute(|_| progress(&kuvo_move::rehome_status(&home)["progress"]));
    let mut value = serde_json::to_value(&move_result)?;
    if move_result.exit_code() == 0 && value["result"] == "done" {
        staging::select_install(&home, &signed, source, &envelope)?;
        if let Some(agent) = LaunchAgent::for_account(&profile, real) {
            progress(&kuvo_move::rehome_progress("settle"));
            match agent.start(&home, &app_id) {
                Ok(message) => {
                    value["started"] = true.into();
                    value["message"] = message.message().into();
                }
                Err(error) => eprintln!("helper start: {error}"),
            }
        }
    }
    value["verdict"] =
        serde_json::to_value(install::judge(&home, Some(&app), Platform::Mac, None)?.verdict)?;
    let _ = writeln!(io::stdout().lock(), "{value}");
    if !real && move_result.exit_code() == 0 && home.updates().join("install").is_dir() {
        files::remove_tree_synced(&home.updates().join("install"))?;
    }
    Ok(move_result.exit_code())
}

fn wipe_waiting(home: &Home, restart: bool) -> u8 {
    println!(
        "{}",
        json!({"result":"waits", "verdict":"waits",
        "message":if restart {super::WIPE_WAIT} else {"Another move is under way."},
        "status":kuvo_move::rehome_status(home)})
    );
    4
}
