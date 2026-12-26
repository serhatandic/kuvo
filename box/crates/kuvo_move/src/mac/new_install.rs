//! Admission and publication for a new Mac home.

use super::{
    Outcome, bounded, invalid,
    publication::{destination::Destination, now},
    source,
};
use crate::{Disk, Error, entries, install::HomeFacts, metadata};
use kuvo_store::{files, format, home::Home, layout, locks::OwnedLock, settings_store};
use serde::Serialize;
use serde_json::json;
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const NEW: &str = "updates/rehome/new";
const STAGE: &str = "updates/rehome/new-stage";
const PLUGIN: &str = "config/opencode/plugins/kuvo-code.js";
const APP_BOX_NEEDED: &str =
    "kuvo-link.js rehome needs KUVO_HOME, the app's own box's folder (<app folder>/box).";
const RELEASE_NEEDED: &str = "Kuvo's own files to put in its new home weren't given.";
const WAITS: &str = "Another move is under way: this one waits for it.";

pub fn interrupted(home: &Home) -> Result<Option<PathBuf>, Error> {
    let disk = Disk(home.root().to_owned());
    let marker = disk.path(NEW)?;
    if metadata(&marker)?.is_none() {
        return Ok(None);
    }
    Ok(HomeFacts::read(&disk)?
        .making_cut_short(&disk)?
        .then_some(marker))
}

#[derive(Serialize)]
pub struct NewReadiness {
    ready: bool,
    made: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
}

impl NewReadiness {
    fn refused(why: impl Into<String>) -> Self {
        Self {
            ready: false,
            made: false,
            why: Some(why.into()),
        }
    }
}

pub fn new_readiness(
    home: &Home,
    app_box: Option<&Path>,
    engine_data: Option<&Path>,
    account: &Path,
) -> NewReadiness {
    check(home, app_box, engine_data, account, None, false)
        .unwrap_or_else(|error| NewReadiness::refused(error.said()))
}

fn check(
    home: &Home,
    app_box: Option<&Path>,
    engine_data: Option<&Path>,
    account: &Path,
    staged_engine: Option<&Path>,
    fresh: bool,
) -> Result<NewReadiness, Error> {
    layout::inspect(home)?;
    let located = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let app_box = app_box
        .filter(|path| path.ends_with("box") && located(path) != located(home.root()))
        .ok_or_else(|| invalid(APP_BOX_NEEDED))?;
    let app = app_box.parent().ok_or_else(|| invalid(APP_BOX_NEEDED))?;
    if super::unfinished(home)?.is_some() {
        return Ok(NewReadiness::refused(
            "Kuvo on this Mac is moving: that finishes first.",
        ));
    }
    let disk = Disk(home.root().to_owned());
    let facts = HomeFacts::read(&disk)?;
    let interrupted = facts.making_cut_short(&disk)?;
    if facts.is("mac") && !interrupted {
        return Ok(NewReadiness {
            ready: false,
            made: true,
            why: None,
        });
    }
    let default_data = app.join("opencode/data/opencode");
    let database = entries(engine_data.unwrap_or(&default_data))
        .unwrap_or_default()
        .into_iter()
        .any(|file| {
            let name = file.file_name();
            let name = name.to_string_lossy();
            name.starts_with("opencode") && name.ends_with(".db")
        });
    let run = app_box.join("run");
    // (Starting fresh leaves that data where it is.)
    if !fresh && (database
        || ["setup-card.json", kuvo_store::link::NAME, "serve.json", "keeper.json"]
            .iter()
            .any(|name| run.join(name).exists()))
    {
        return Ok(NewReadiness::refused(
            "This Mac already has Kuvo data. Move it to the new folder instead.",
        ));
    }
    if located(home.root()) == located(&account.join(".kuvo-code"))
        && !app.ends_with("run.kuvo.code")
    {
        return Ok(NewReadiness::refused(
            "Only the original Kuvo app can use ~/.kuvo-code. A copy needs its own folder.",
        ));
    }
    let workers = source::recorded_workers(&disk)?;
    if !interrupted
        && metadata(&disk.path("bin/kuvo-start")?)?.is_some()
        && metadata(&disk.path("run/off")?)?.is_none()
        && (facts.identity() || facts.is("machine") || workers.contains(&"its keeper"))
    {
        return Ok(NewReadiness::refused(
            "Kuvo is set up in this Mac's ~/.kuvo-code already: both keep running as they are.",
        ));
    }
    if !workers.is_empty() {
        return Ok(NewReadiness::refused(
            "Something is running in this Mac's ~/.kuvo-code: it's made there once that's stopped.",
        ));
    }
    let engine = app.join("engine");
    if staged_engine.is_none() && entries(staged_engine.unwrap_or(&engine))
        .unwrap_or_default()
        .is_empty()
    {
        return Ok(NewReadiness::refused(
            "The engine isn't downloaded yet: Kuvo is set up on this Mac once it is.",
        ));
    }
    Ok(NewReadiness {
        ready: true,
        made: false,
        why: None,
    })
}

pub fn new_home(
    home: &Home,
    app_box: Option<&Path>,
    engine_data: Option<&Path>,
    account: &Path,
    release: Option<&Path>,
    keeps_awake_off: bool,
) -> Outcome {
    make_home(
        home,
        app_box,
        engine_data,
        account,
        release,
        None,
        keeps_awake_off,
        false,
    )
    .0
}

pub fn new_home_from_media(
    home: &Home,
    app_box: &Path,
    account: &Path,
    media: &Home,
    fresh: bool,
) -> (Outcome, Option<PathBuf>) {
    make_home(
        home,
        Some(app_box),
        None,
        account,
        Some(&media.root().join("release")),
        Some(&media.root().join("engine")),
        false,
        fresh,
    )
}

fn make_home(
    home: &Home,
    app_box: Option<&Path>,
    engine_data: Option<&Path>,
    account: &Path,
    release: Option<&Path>,
    staged_engine: Option<&Path>,
    keeps_awake_off: bool,
    fresh: bool,
) -> (Outcome, Option<PathBuf>) {
    let say = |result, message| Outcome {
        result,
        message,
        started: None,
        status: crate::rehome_status(home),
    };
    let make = || -> Result<(Outcome, Option<PathBuf>), Error> {
        let admit = || -> Result<Option<Outcome>, Error> {
            let readiness = check(home, app_box, engine_data, account, staged_engine, fresh)?;
            Ok(if readiness.made {
                Some(say("nothing", None))
            } else {
                readiness.why.map(|why| say("refused", Some(why)))
            })
        };
        if let Some(outcome) = admit()? {
            return Ok((outcome, None));
        }
        let Some(release) = release else {
            return Ok((say("refused", Some(RELEASE_NEEDED.into())), None));
        };
        if let Some(why) = release_refusal(release)? {
            return Ok((say("refused", Some(why.into())), None));
        }
        let disk = Disk(home.root().to_owned());
        let wait = Duration::from_secs(3);
        let _layout = match layout::lock_for_move(home, wait) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Ok((say("waits", Some(WAITS.into())), None));
            }
            other => other?,
        };
        let _rehome = match OwnedLock::acquire_rehome(&disk.path("updates/rehome/lock")?, wait) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Ok((say("waits", Some(WAITS.into())), None));
            }
            other => other?,
        };
        if let Some(outcome) = admit()? {
            return Ok((outcome, None));
        }
        let app = app_box
            .and_then(Path::parent)
            .ok_or_else(|| invalid(APP_BOX_NEEDED))?;
        let interrupted = HomeFacts::read(&disk)?.making_cut_short(&disk)?;
        let began = now();
        let marker = disk.path(NEW)?;
        files::write_atomic(
            &marker,
            &serde_json::to_vec(&json!({"at":began,"formatVersion":1}))
                .map_err(io::Error::other)?,
        )?;
        let set_aside = match publish(
            &disk,
            release,
            staged_engine.unwrap_or(&app.join("engine")),
            began,
            keeps_awake_off,
            interrupted,
            staged_engine.is_some(),
        ) {
            Ok(path) => path,
            Err(error) => {
                files::remove_tree_synced(&disk.path(STAGE)?)?;
                if !disk.path(kuvo_os::mac_box::KIND_FILE)?.is_file() {
                    files::remove_file_synced(&marker)?;
                }
                return Err(error);
            }
        };
        layout::publish(home)?;
        files::remove_file_synced(&marker)?;
        Ok((say("done", None), set_aside))
    };
    make().unwrap_or_else(|error| (say("failed", Some(error.said())), None))
}

fn release_refusal(release: &Path) -> Result<Option<&'static str>, Error> {
    let bin = release.join("bin");
    if !bin.join("kuvo-start").is_file()
        || !release.join(PLUGIN).is_file()
        || !(bin.join("kuvo-box").is_file() || bin.join("kuvo-link.js").is_file())
    {
        return Ok(Some(RELEASE_NEEDED));
    }
    if !bin
        .join("Kuvo Helper.app/Contents/MacOS/Kuvo Helper")
        .is_file()
    {
        return Ok(Some(
            "Kuvo Helper isn't in this copy of Kuvo, so nothing would start Kuvo on this Mac in its own home.",
        ));
    }
    format::BOX_FILES.read(&release.join("box.json"))?;
    Ok(None)
}

fn publish(
    disk: &Disk,
    release: &Path,
    engine: &Path,
    began: u64,
    keeps_awake_off: bool,
    interrupted: bool,
    native_media: bool,
) -> Result<Option<PathBuf>, Error> {
    let stage = disk.path(STAGE)?;
    files::remove_tree_synced(&stage)?;
    if interrupted {
        for name in ["bin.new", "engine.new"] {
            files::remove_tree_synced(&disk.path(name)?)?;
        }
    }
    files::create_private_dirs(&stage)?;
    let bin = release.join("bin");
    let output = bounded::copy(
        Command::new("/bin/cp")
            .env_clear()
            .arg("-RLp")
            .arg(&bin)
            .arg(stage.join("bin")),
    )?;
    if !output.status.success() {
        return Err(invalid(&format!(
            "{} couldn't be cloned: {}",
            bin.display(),
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(300)
                .collect::<String>()
        )));
    }
    let plugin = stage.join(PLUGIN);
    files::create_private_dirs(plugin.parent().expect("the plugin has a parent"))?;
    fs::copy(release.join(PLUGIN), &plugin)?;
    fs::set_permissions(&plugin, fs::Permissions::from_mode(0o644))?;
    if !native_media {
        bounded::clone(engine, &stage.join("engine"), true)?;
    }
    if native_media {
        fs::copy(release.join("box.json"), stage.join("box.json"))?;
    }
    if keeps_awake_off {
        settings_store::change(&stage, settings_store::WORK, |work| {
            work.insert("keepsAwake".into(), false.into());
            Ok(())
        })?;
    }
    files::write_new(&stage.join(kuvo_os::mac_box::KIND_FILE), b"mac\n")?;
    files::sync_tree(&stage, &disk.0)?;
    let set_aside = Destination::fresh(disk, began)?.take(disk, began, |_| {})?;
    for name in ["bin", "config"] {
        files::place_mac_entry(&stage.join(name), &disk.path(name)?)?;
    }
    if !native_media {
        files::place_mac_entry(&stage.join("engine"), &disk.path("engine")?)?;
    }
    if native_media {
        files::place_mac_entry(&stage.join("box.json"), &disk.path("box.json")?)?;
    }
    files::place_mac_entry(&stage.join("box"), &disk.path("box")?)?;
    files::remove_empty_dir_synced(&stage)?;
    Ok(set_aside)
}
