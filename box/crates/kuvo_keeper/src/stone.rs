//! The stops on the way to the newest release. A release after 0.8.0 names the one a computer runs
//! before it (`requires`), its own Rust release, confirmed, with the move of its older folder done;
//! a computer that runs that version or a later one takes it. A computer that never had Kuvo can
//! start at the newest.
//!
//! 0.8.0 is the first stop ([`STONE`]): a computer that had Kuvo before 0.8.0 runs 0.8.0 first,
//! whatever a release names. A later stop is any release after it. A computer that's behind the one
//! its feed's newest release names takes that one instead, from its own signed record on its own
//! tag, or, where it's behind what that one names too, the one before it ([`next_stop`]). Each names
//! only an older version than its own, so this ends, and a stop that can't be had is waited for,
//! never passed.
//!
//! Two things follow from where a computer stands ([`standing`]):
//! - Which feed it reads. Until it's past 0.8.0, the names every older version reads, which stay
//!   0.8.0's once 0.8.0 is out (`boxes.json`). Past it, the live ones (`boxes-current.json`).
//!   A release's own signed record, for repair, is `boxes-release.json` from 0.8.0 on.
//! - Whether it takes a box/2 release at all ([`admit`]), on every path that prepares or switches
//!   to one: the feed, the installers' media, the app's, and an update given by hand.

use std::{fmt, fs, io};

use kuvo_store::{home::Home, layout};

use crate::{
    fleet,
    manifest::{SignedRelease, local_target},
    prepare_command::version_order,
};

/// The version every computer that had Kuvo before runs, confirmed, before anything newer.
pub const STONE: &str = "0.8.0";

/// The feed every version before 0.8.0 reads; 0.8.0's for good once 0.8.0 is out.
pub const GATEWAY_FEED: &str = "boxes.json";
/// The live feed, which only computers past 0.8.0 read.
pub const CURRENT_FEED: &str = "boxes-current.json";
/// A release's own signed record on its own tag, for repair, from 0.8.0 on (before: `boxes.json`).
pub const RELEASE_RECORD: &str = "boxes-release.json";

/// The Mac's disk image on every release's own tag (scripts/release.sh, scripts/release-lanes.mjs).
pub const MAC_INSTALLER: &str = "Kuvo.dmg";

/// Where `version`'s Mac disk image is, on its own tag (`v<version>`), as scripts/release.sh
/// publishes it and its appcast names it: for a Mac with an earlier Kuvo Code given a newer app by
/// hand, which takes this version (the stone) first.
pub fn mac_installer_url(version: &str) -> String {
    download(version, MAC_INSTALLER)
}

fn download(version: &str, name: &str) -> String {
    format!("{}/download/v{version}/{name}", crate::updater::RELEASES)
}

/// Whether a release of `version` can name `stop` as what a computer runs before it: 0.8.0 or a
/// later release, and an earlier one than itself, so the stops before a release never go round.
pub(crate) fn can_require(version: &str, stop: &str) -> bool {
    version_order(stop).is_some_and(|order| {
        version_order(STONE) <= Some(order) && Some(order) < version_order(version)
    })
}

/// Where a computer stands against 0.8.0, the first stop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    /// Nothing of Kuvo's is here yet: it can start at the newest.
    Fresh,
    /// It had Kuvo before and doesn't run 0.8.0 or later, confirmed, with its move done.
    Behind,
    /// It runs 0.8.0 or later, its own Rust release, confirmed, with its move done.
    Past,
}

/// A box/2 release this computer can't take yet.
#[derive(Debug)]
pub struct Behind {
    /// The version it takes first: 0.8.0 where it isn't past that, else the one the release names.
    pub requires: String,
}

impl Behind {
    /// Browsers show a shell script as text. The release page gives the Linux install command.
    pub fn installer_url(&self, target: &str) -> String {
        if target.contains("-linux-") {
            return format!("{}/tag/v{}", crate::updater::RELEASES, self.requires);
        }
        self.installer_download_url(target)
    }

    /// The file to download, including for the Linux install command.
    pub fn installer_download_url(&self, target: &str) -> String {
        let name = match target {
            "aarch64-pc-windows-gnullvm" => "KuvoSetup-arm64.exe",
            "x86_64-pc-windows-gnullvm" => "KuvoSetup-x64.exe",
            "aarch64-apple-darwin" | "x86_64-apple-darwin" => MAC_INSTALLER,
            _ => "install.sh",
        };
        download(&self.requires, name)
    }
}

impl fmt::Display for Behind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "This computer updates to Kuvo {} first, then to this release.",
            self.requires
        )
    }
}

impl std::error::Error for Behind {}

/// Whether `error` is a release refused by [`admit`].
pub fn is_behind(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Behind>())
}

/// Whether this computer takes `signed`: any box/1 release (as before), and a box/2 release only
/// where nothing of Kuvo's is here yet or it's past the version the release requires.
pub fn admit(home: &Home, signed: &SignedRelease, keys: &[String]) -> io::Result<()> {
    match required_first(home, signed, keys) {
        Some(behind) => Err(io::Error::new(io::ErrorKind::PermissionDenied, behind)),
        None => Ok(()),
    }
}

/// The same gate for installers, which also need the version to offer for download.
pub fn required_first(home: &Home, signed: &SignedRelease, keys: &[String]) -> Option<Behind> {
    let requires = signed.requires()?;
    let first = match running(home, keys) {
        Running::Nothing => return None,
        Running::Rust(version) if version_order(&version) >= version_order(STONE) => {
            if version_order(&version) >= version_order(requires) {
                return None;
            }
            requires
        }
        Running::Rust(_) | Running::Other => STONE,
    };
    Some(Behind { requires: first.to_owned() })
}

/// What a computer takes next where `newest`, its feed's release, is one it can't take yet: the stop
/// that release names, or, where it can't take that one yet either, the stop before it, and so on.
/// Each is read from its own signed record, on its tag in `releases`, for a private channel too: a
/// stop is a full release, and those hold only betas. An error: one of them can't be read, or isn't
/// what it should be, and nothing is taken in its place. None: `newest` itself can be taken, or this
/// computer isn't past 0.8.0, whose feed brings it 0.8.0.
pub async fn next_stop(
    home: &Home,
    releases: Option<&str>,
    newest: &fleet::Candidate,
    keys: &[String],
    fetcher: &fleet::Fetcher,
) -> io::Result<Option<fleet::Candidate>> {
    let mut found = None;
    let mut release = newest.clone();
    // (Each round's version is an earlier one than the round's before: `can_require`.)
    while let Some(behind) = release.behind(home, keys) {
        if behind.requires == STONE {
            return Ok(None);
        }
        release = stop(releases, &behind.requires, keys, fetcher).await?;
        found = Some(release.clone());
    }
    Ok(found)
}

/// `version`'s own signed release.
async fn stop(
    releases: Option<&str>,
    version: &str,
    keys: &[String],
    fetcher: &fleet::Fetcher,
) -> io::Result<fleet::Candidate> {
    let releases = releases.ok_or_else(|| not_found(version))?.trim_end_matches('/');
    let stop = fetcher
        .check(&format!("{releases}/download/v{version}/{RELEASE_RECORD}"), keys)
        .await?
        .ok_or_else(|| not_found(version))?
        .into_shared()?;
    // (A release after 0.8.0 always names one before it: `SignedRelease::verify`.)
    if stop.version() != version || stop.requires().is_none() {
        return Err(another(version, stop.version()));
    }
    Ok(stop)
}

fn not_found(version: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("Kuvo {version} couldn't be found to give this computer first."),
    )
}

fn another(version: &str, there: &str) -> io::Error {
    io::Error::other(format!("The download doesn't hold Kuvo {version}'s release ({there})."))
}

/// Where this computer stands against [`STONE`]: the feed it reads follows from it.
pub fn standing(home: &Home, keys: &[String]) -> Standing {
    match running(home, keys) {
        Running::Nothing => Standing::Fresh,
        Running::Rust(version) if version_order(&version) >= version_order(STONE) => Standing::Past,
        Running::Rust(_) | Running::Other => Standing::Behind,
    }
}

/// Whether this computer reads the live feeds.
pub fn past(home: &Home, keys: &[String]) -> bool {
    standing(home, keys) == Standing::Past
}

/// The signed feed's name in a channel's folder, for a computer that's `past` 0.8.0 or not.
pub fn feed_name(past: bool) -> &'static str {
    if past { CURRENT_FEED } else { GATEWAY_FEED }
}

/// What a computer that runs `running` gives an older one it brings up to date (a released machine,
/// over SSH): its own release where that's box/1, as before; where it's past 0.8.0 (box/2, which the
/// older one refuses), 0.8.0's own, read from 0.8.0's tag and checked. The older one then goes on
/// from 0.8.0 by itself, as every computer does.
pub async fn for_older(
    home: &Home,
    running: &fleet::Candidate,
    keys: &[String],
    fetcher: &fleet::Fetcher,
) -> io::Result<fleet::Candidate> {
    if running.requires().is_none() {
        return Ok(running.clone());
    }
    // A private channel can mirror the signed stone and its packs. Its frozen feed
    // might still hold a beta, in which case try the public tag as before.
    if let Some(url) = running.private_feed(false)
        && let Ok(stone) = checked_stone(&url, keys, fetcher).await
    {
        return Ok(stone);
    }
    let recovery = || format!(
        "Kuvo {STONE} is needed first. Download its signed release from {}",
        download(STONE, RELEASE_RECORD)
    );
    let releases = crate::updater::releases(home).ok_or_else(|| io::Error::other(recovery()))?;
    stone_from(&releases, keys, fetcher)
        .await
        .map_err(|error| io::Error::other(format!("{error} {}", recovery())))
}

async fn stone_from(
    releases: &str,
    keys: &[String],
    fetcher: &fleet::Fetcher,
) -> io::Result<fleet::Candidate> {
    let url = format!("{}/download/v{STONE}/{RELEASE_RECORD}", releases.trim_end_matches('/'));
    checked_stone(&url, keys, fetcher).await
}

async fn checked_stone(
    url: &str,
    keys: &[String],
    fetcher: &fleet::Fetcher,
) -> io::Result<fleet::Candidate> {
    let stone = fetcher
        .check(url, keys)
        .await?
        .ok_or_else(|| not_found(STONE))?
        .into_shared()?;
    if stone.version() != STONE || stone.requires().is_some() || !stone.launches_rust() {
        return Err(another(STONE, stone.version()));
    }
    Ok(stone)
}

/// The name of `version`'s own signed record on its own tag.
pub fn release_record(version: &str) -> &'static str {
    if version_order(version).is_some() && version_order(version) >= version_order(STONE) {
        RELEASE_RECORD
    } else {
        GATEWAY_FEED
    }
}

enum Running {
    /// No release, no version, no older folder.
    Nothing,
    /// A Rust release of this version, its own pack, confirmed, with the folder's move done.
    Rust(String),
    /// Anything else: an older box, a TypeScript one, a compatibility step, a move not done, or
    /// something that can't be read.
    Other,
}

fn running(home: &Home, keys: &[String]) -> Running {
    let Ok((version, working)) = fleet::installed(home) else {
        return Running::Other;
    };
    let layout = layout::inspect(home).ok();
    let moved = layout == Some(layout::Layout::Current);
    match working {
        // The working release: during a trial the one before it, which is the one confirmed.
        Some(release) => {
            let own = (|| {
                let envelope = fleet::installed_envelope(home, &release)?;
                let signed = SignedRelease::verify(envelope.as_bytes(), keys).ok()?;
                if !signed.launches_rust() {
                    return None;
                }
                let pack = signed.pack_for(local_target().ok()?).ok()?;
                // (Its own Rust pack: the compatibility step a TypeScript box takes first carries
                // the same version, from another pack.)
                (signed.reference(pack).target().ok()? == release).then(|| signed.version().to_owned())
            })();
            match own {
                Some(version) if moved => Running::Rust(version),
                _ => Running::Other,
            }
        }
        None if version.is_none() => {
            // The layout was already current on Rust betas. Removing the programs doesn't
            // undo that move. Even an unmarked released machine can still have its link.
            let missing = |path| fs::symlink_metadata(path)
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
            if layout == Some(layout::Layout::Unmarked)
                && missing(home.bin())
                && missing(home.root().join(kuvo_store::link::PATH))
                && missing(home.root().join(kuvo_store::link::FILE))
                && missing(home.root().join(kuvo_store::link::RECEIPT))
                && missing(home.run().join("removed.json"))
            {
                Running::Nothing
            } else {
                Running::Other
            }
        }
        // A folder `bin`, nothing selected: whatever an unsigned box.json beside it says, nothing
        // signed says what runs. (A Mac installer's own media, made in place before it's selected,
        // is taken by the installer as made, not by this: crate::staging::select_install.)
        None => Running::Other,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer as _, SigningKey};
    use kuvo_store::{home::Home, layout};
    use serde_json::{Value, json};

    use super::{Standing, admit, feed_name, is_behind, release_record, standing};
    use crate::{
        fleet::Candidate,
        manifest::{BOX1, BOX2, SignedRelease, local_target},
    };

    const RUST: &str = "ab";

    fn signer() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    fn keys() -> Vec<String> {
        vec![STANDARD.encode(signer().verifying_key().as_bytes())]
    }

    fn signed(body: &Value) -> String {
        let manifest = serde_json::to_vec(body).unwrap();
        let mut message = b"kuvo-box v1\n".to_vec();
        message.extend_from_slice(&manifest);
        json!({
            "key": STANDARD.encode(signer().verifying_key().as_bytes()),
            "manifest": STANDARD.encode(&manifest),
            "signature": STANDARD.encode(signer().sign(&message).to_bytes()),
        })
        .to_string()
    }

    fn body(format: &str, version: &str, digest: &str) -> Value {
        let here = local_target().unwrap();
        let pack = |name: &str| json!({"url": format!("https://example.invalid/{name}.tar.gz"), "sha256": digest.repeat(32)});
        let mut body = json!({"kuvo": format, "version": version, "spreads": true, "launch": "rust",
            "switchAt": "2026-01-01T00:00:00Z", "pack": pack("box"), "packs": {here: pack(here)}});
        if format == BOX2 {
            body["requires"] = "0.8.0".into();
        }
        body
    }

    /// A release after 0.8.0 that requires `stop` first.
    fn requiring(version: &str, stop: &str, digest: &str) -> Value {
        let mut body = body(BOX2, version, digest);
        body["requires"] = stop.into();
        body
    }

    fn release(format: &str, version: &str) -> SignedRelease {
        SignedRelease::verify(signed(&body(format, version, "cd")).as_bytes(), &keys()).unwrap()
    }

    fn fresh() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("home")).unwrap();
        fs::create_dir_all(home.root()).unwrap();
        (dir, home)
    }

    /// A computer whose selected release is `version`'s Rust pack (`digest`, two hex digits
    /// repeated), signed as `signed` says, its folder moved.
    fn running(version: &str, digest: &str, record: &Value) -> (tempfile::TempDir, Home) {
        let (dir, home) = fresh();
        let release = format!("versions/{version}-{}/bin", &digest.repeat(32)[..12]);
        let folder = home.root().join(release.trim_end_matches("/bin"));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("boxes.json"), signed(record)).unwrap();
        fs::write(home.root().join(crate::SELECTOR), &release).unwrap();
        layout::publish(&home).unwrap();
        (dir, home)
    }

    fn behind(result: std::io::Result<()>) -> bool {
        result.is_err_and(|error| is_behind(&error))
    }

    #[test]
    fn a_box2_release_is_taken_only_once_0_8_0_runs_here_confirmed() {
        let newer = release(BOX2, "0.8.1");
        // Nothing of Kuvo's here yet: a first install starts at the newest.
        let (_dir, home) = fresh();
        assert_eq!(standing(&home, &keys()), Standing::Fresh);
        admit(&home, &newer, &keys()).expect("a fresh computer");

        // 0.8.0's own Rust release, confirmed, its folder moved.
        let (_dir, home) = running("0.8.0", RUST, &body(BOX1, "0.8.0", RUST));
        assert_eq!(standing(&home, &keys()), Standing::Past);
        admit(&home, &newer, &keys()).expect("past 0.8.0");
        let (_dir, home) = running("0.8.1", RUST, &body(BOX2, "0.8.1", RUST));
        admit(&home, &release(BOX2, "0.8.2"), &keys()).expect("past 0.8.0, on box/2 itself");

        // A beta before 0.8.0.
        let (_dir, home) = running("0.8.0-beta.66", RUST, &body(BOX1, "0.8.0-beta.66", RUST));
        assert_eq!(standing(&home, &keys()), Standing::Behind);
        assert!(behind(admit(&home, &newer, &keys())));
        admit(&home, &release(BOX1, "0.8.0"), &keys()).expect("0.8.0 itself, box/1, as before");

        // 0.8.0 on trial: the release before it is what's confirmed.
        let (_dir, home) = running("0.8.0", RUST, &body(BOX1, "0.8.0", RUST));
        fs::create_dir_all(home.run()).unwrap();
        fs::write(home.run().join("previous"), format!("versions/0.8.0-beta.66-{}/bin", &RUST.repeat(32)[..12])).unwrap();
        assert!(behind(admit(&home, &newer, &keys())), "a trial isn't confirmed");

        // 0.8.0's TypeScript compatibility step: the same version, not its Rust pack.
        let (_dir, home) = running("0.8.0", "ef", &body(BOX1, "0.8.0", RUST));
        assert!(behind(admit(&home, &newer, &keys())), "the compatibility step");

        // 0.8.0's Rust release, but the move of its older folder isn't done.
        let (_dir, home) = running("0.8.0", RUST, &body(BOX1, "0.8.0", RUST));
        fs::write(home.root().join(layout::FILE), "{\"version\":1}\n").unwrap();
        assert!(behind(admit(&home, &newer, &keys())), "the move isn't done");

        // Its record isn't signed with a key this computer trusts.
        let (_dir, home) = running("0.8.0", RUST, &body(BOX1, "0.8.0", RUST));
        let stranger = vec![STANDARD.encode(SigningKey::from_bytes(&[9; 32]).verifying_key().as_bytes())];
        assert!(behind(admit(&home, &newer, &stranger)));

        // A TypeScript beta's folder, and an older one's with nothing but its folder version.
        let (_dir, home) = fresh();
        fs::create_dir_all(home.bin()).unwrap();
        fs::write(home.bin().join("box-version"), "0.8.0-beta.1\n").unwrap();
        assert!(behind(admit(&home, &newer, &keys())), "TypeScript beta.1");
        let (_dir, home) = fresh();
        fs::write(home.root().join(layout::FILE), "{\"version\":1}\n").unwrap();
        assert!(behind(admit(&home, &newer, &keys())), "an older folder");

        // A plain `bin` folder whose unsigned box.json says Rust past 0.8.0, nothing selected:
        // nothing signed says what runs, so it isn't past 0.8.0.
        let (_dir, home) = fresh();
        fs::create_dir_all(home.bin()).unwrap();
        fs::write(home.bin().join("box-version"), "0.8.1\n").unwrap();
        fs::write(home.root().join("box.json"), r#"{"kuvo":"box/1","version":"0.8.1","launch":"rust"}"#).unwrap();
        layout::publish(&home).unwrap();
        assert_eq!(standing(&home, &keys()), Standing::Behind);
        assert!(behind(admit(&home, &newer, &keys())), "an unselected, unsigned folder");
    }

    /// What a computer that runs `version` takes before a release that requires `stop`.
    fn first(home: &Home, version: &str, stop: &str) -> Option<String> {
        let release = SignedRelease::verify(signed(&requiring(version, stop, "cd")).as_bytes(), &keys()).unwrap();
        let first = super::required_first(home, &release, &keys()).map(|behind| behind.requires);
        assert_eq!(behind(admit(home, &release, &keys())), first.is_some());
        first
    }

    #[test]
    fn a_release_is_taken_only_from_the_stop_it_names_or_later() {
        let on = |version: &str| {
            let format = if crate::prepare_command::version_order(version) > crate::prepare_command::version_order("0.8.0") { BOX2 } else { BOX1 };
            running(version, RUST, &body(format, version, RUST))
        };
        for (version, takes) in [
            ("0.8.0", Some("0.9.0")),
            ("0.8.7", Some("0.9.0")),
            ("0.9.0-beta.4", Some("0.9.0")),
            ("0.9.0", None),
            ("0.9.1", None),
            ("1.1.0", None),
            // Before 0.8.0 that one is first, whatever the release names.
            ("0.8.0-beta.66", Some("0.8.0")),
        ] {
            let (_dir, home) = on(version);
            assert_eq!(first(&home, "1.2.0", "0.9.0").as_deref(), takes, "{version}");
        }
        let (_dir, home) = fresh();
        assert_eq!(first(&home, "1.2.0", "0.9.0"), None, "a first install starts at the newest");
        fs::create_dir_all(home.bin()).unwrap();
        fs::write(home.bin().join("box-version"), "0.7.2\n").unwrap();
        assert_eq!(first(&home, "1.2.0", "0.9.0").as_deref(), Some("0.8.0"), "0.7.2");

        // The stop on trial: what's confirmed is the release before it.
        let (_dir, home) = on("0.9.0");
        let older = format!("versions/0.8.0-{}", "ef".repeat(6));
        fs::create_dir_all(home.root().join(&older)).unwrap();
        fs::write(home.root().join(&older).join("boxes.json"), signed(&body(BOX1, "0.8.0", "ef"))).unwrap();
        fs::create_dir_all(home.run()).unwrap();
        fs::write(home.run().join("previous"), format!("{older}/bin")).unwrap();
        assert_eq!(first(&home, "1.2.0", "0.9.0").as_deref(), Some("0.9.0"), "a trial isn't confirmed");

        // By hand or from an installer it's named the same, to download.
        let (_dir, home) = on("0.8.0");
        let release = SignedRelease::verify(signed(&requiring("1.2.0", "0.9.0", "cd")).as_bytes(), &keys()).unwrap();
        let behind = super::required_first(&home, &release, &keys()).unwrap();
        assert_eq!(behind.to_string(), "This computer updates to Kuvo 0.9.0 first, then to this release.");
        assert_eq!(behind.installer_url("aarch64-apple-darwin"), format!("{}/download/v0.9.0/Kuvo.dmg", crate::updater::RELEASES));
    }

    #[test]
    fn a_moved_home_without_its_programs_still_goes_through_the_stone() {
        let (_dir, home) = fresh();
        layout::publish(&home).unwrap();
        fs::create_dir_all(home.root().join("agents/sessions/ses_kept")).unwrap();
        assert_eq!(standing(&home, &keys()), Standing::Behind);
        assert!(behind(admit(&home, &release(BOX2, "0.8.1"), &keys())));
        admit(&home, &release(BOX1, "0.8.0"), &keys()).unwrap();
    }

    #[test]
    fn a_released_machine_with_only_its_link_is_not_a_first_install() {
        let (_dir, home) = fresh();
        fs::create_dir_all(home.run()).unwrap();
        fs::write(home.root().join(kuvo_store::link::PATH), "{}").unwrap();
        assert!(behind(admit(&home, &release(BOX2, "0.8.1"), &keys())));
    }

    #[test]
    fn a_reinstall_offers_the_required_release_for_the_computer() {
        let (_dir, home) = running("0.8.0-beta.66", RUST, &body(BOX1, "0.8.0-beta.66", RUST));
        let behind = super::required_first(&home, &release(BOX2, "0.8.1"), &keys()).unwrap();
        for (target, asset) in [
            ("aarch64-apple-darwin", "Kuvo.dmg"),
            ("x86_64-pc-windows-gnullvm", "KuvoSetup-x64.exe"),
            ("aarch64-pc-windows-gnullvm", "KuvoSetup-arm64.exe"),
        ] {
            assert_eq!(behind.installer_url(target), format!("{}/download/v0.8.0/{asset}", crate::updater::RELEASES));
        }
        for target in ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"] {
            assert_eq!(behind.installer_url(target), format!("{}/tag/v0.8.0", crate::updater::RELEASES));
            assert_eq!(behind.installer_download_url(target), format!("{}/download/v0.8.0/install.sh", crate::updater::RELEASES));
        }
    }

    /// A Windows PC added over SSH starts from the programs in its own `bin`, with its signed record
    /// beside it: its release is named by that record's pack, as a staged one is, so it counts as
    /// running 0.8.0 and takes what comes after it (one identity, not its program's own digest).
    #[test]
    fn a_first_release_from_a_signed_package_counts_as_running_it() {
        let (_dir, home) = fresh();
        let program = format!("kuvo-box{}", std::env::consts::EXE_SUFFIX);
        fs::create_dir_all(home.bin()).unwrap();
        let bytes = b"the release's own program";
        fs::write(home.bin().join(&program), bytes).unwrap();
        let digest = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(bytes));
        let record = json!({"kuvo": "box/1", "version": "0.8.0", "engine": "2.2.6", "launch": "rust",
            "files": {format!("bin/{program}"): digest}});
        fs::write(home.root().join("box.json"), record.to_string()).unwrap();
        fs::write(home.root().join(crate::staging::SIGNED), signed(&body(BOX1, "0.8.0", RUST))).unwrap();
        layout::publish(&home).unwrap();
        crate::staging::select_first_release_with(home.root(), &[], &keys()).unwrap();
        let (_, selected) = crate::fleet::installed(&home).unwrap();
        assert_eq!(selected.unwrap().to_string(), format!("versions/0.8.0-{}/bin", &RUST.repeat(32)[..12]));
        assert_eq!(standing(&home, &keys()), Standing::Past);
        admit(&home, &release(BOX2, "0.8.1"), &keys()).expect("past 0.8.0");

        // One whose record isn't signed with a key this computer trusts is named by its program, and
        // isn't past 0.8.0.
        let (_dir, home) = fresh();
        fs::create_dir_all(home.bin()).unwrap();
        fs::write(home.bin().join(&program), bytes).unwrap();
        fs::write(home.root().join("box.json"), record.to_string()).unwrap();
        fs::write(home.root().join(crate::staging::SIGNED), signed(&body(BOX1, "0.8.0", RUST))).unwrap();
        layout::publish(&home).unwrap();
        let stranger = vec![STANDARD.encode(SigningKey::from_bytes(&[9; 32]).verifying_key().as_bytes())];
        crate::staging::select_first_release_with(home.root(), &[], &stranger).unwrap();
        let (_, selected) = crate::fleet::installed(&home).unwrap();
        assert_eq!(selected.unwrap().to_string(), format!("versions/0.8.0-{}/bin", &digest[..12]));
        assert_eq!(standing(&home, &keys()), Standing::Behind);
    }

    #[test]
    fn a_box1_reader_refuses_box2_and_box2_says_what_it_requires() {
        let envelope = signed(&body(BOX2, "0.8.1", "cd"));
        let release = SignedRelease::verify(envelope.as_bytes(), &keys()).expect("box/2");
        assert_eq!(release.requires(), Some("0.8.0"));
        // Every reader before 0.8.0 takes box/1 alone (`kuvo != "box/1"` is "That isn't a release.").
        let old = SignedRelease::verify_as(envelope.as_bytes(), &keys(), &[BOX1]);
        assert_eq!(old.unwrap_err().to_string(), "That isn't a release.");
        assert!(SignedRelease::verify_as(signed(&body(BOX1, "0.8.0", "cd")).as_bytes(), &keys(), &[BOX1]).is_ok());

        let refused = |change: &dyn Fn(&mut Value)| {
            let mut body = body(BOX2, "0.8.1", "cd");
            change(&mut body);
            SignedRelease::verify(signed(&body).as_bytes(), &keys()).is_err()
        };
        assert!(refused(&|body| { body.as_object_mut().unwrap().remove("requires"); }), "box/2 without requires");
        assert!(refused(&|body| body["requires"] = "soon".into()), "requires no version");
        assert!(refused(&|body| body["requires"] = "0.7.2".into()));
        // Only a version from 0.8.0 on, and before its own: one that can't be reached is no release.
        for stop in ["0.8.0-beta.103", "0.8.1", "0.8.2", "0.9.0", "0.8.1-beta.1.2", "v0.8.0", "0.8", " 0.8.0", "", "99999999999999999999.0.0"] {
            assert!(refused(&|body| body["requires"] = stop.into()), "{stop:?}");
        }
        assert!(refused(&|body| body["requires"] = Value::Null));
        assert!(refused(&|body| body["requires"] = json!(["0.8.0"])));
        assert!(refused(&|body| body["version"] = "0.8.0".into()), "0.8.0 itself requires nothing");
        let later = SignedRelease::verify(signed(&requiring("1.2.0", "0.9.0", "cd")).as_bytes(), &keys()).unwrap();
        assert_eq!(later.requires(), Some("0.9.0"));
        assert!(refused(&|body| { body.as_object_mut().unwrap().remove("launch"); }), "box/2 is only Rust");
        assert!(refused(&|body| body["kuvo"] = BOX1.into()), "box/1 with requires");
        assert!(refused(&|body| body["kuvo"] = "box/3".into()), "a format to come");
    }

    #[cfg(unix)]
    #[test]
    fn offline_prepare_trusts_the_same_scratch_key_through_staging() {
        use sha2::{Digest, Sha256};

        let (dir, home) = running("0.8.0", RUST, &body(BOX1, "0.8.0", RUST));
        let program = b"#!/bin/sh\nexit 0\n".as_slice();
        let version = b"0.8.1\n".as_slice();
        let digest = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let record = json!({"kuvo":"box/1", "version":"0.8.1", "launch":"rust",
            "files":{"bin/kuvo-box":digest(program), "bin/box-version":digest(version)}}).to_string();
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (name, bytes) in [("box.json", record.as_bytes()), ("bin/kuvo-box", program), ("bin/box-version", version)] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, name, bytes).unwrap();
        }
        let pack = tar.into_inner().unwrap().finish().unwrap();
        let target = local_target().unwrap();
        let mut newer = body(BOX2, "0.8.1", "cd");
        newer["packs"][target]["sha256"] = digest(&pack).into();
        fs::write(dir.path().join(format!("{target}.tar.gz")), pack).unwrap();
        fs::write(dir.path().join("boxes.json"), signed(&newer)).unwrap();
        let answer = crate::prepare_command::prepare_update(&home, dir.path(), Some(&keys()[0])).unwrap();
        assert_eq!(answer["result"], "waiting", "{answer}");
        assert!(home.run().join("fleet-ready.json").is_file());
    }

    #[test]
    fn box1_cannot_hide_an_invalid_requirement() {
        for requires in [json!("garbage"), Value::Null] {
            let mut record = body(BOX1, "0.8.0", RUST);
            record["requires"] = requires;
            assert!(SignedRelease::verify(signed(&record).as_bytes(), &keys()).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_release_record_that_cannot_be_read_is_not_absent() {
        for record in [crate::SELECTOR, "run/previous"] {
            let (_dir, home) = fresh();
            fs::create_dir_all(home.run()).unwrap();
            std::os::unix::fs::symlink("missing", home.root().join(record)).unwrap();
            assert!(behind(admit(&home, &release(BOX2, "0.8.1"), &keys())));
        }
    }

    /// GitHub's releases, stood in on this computer: `files` by path, anything else not found.
    fn releases(files: Vec<(&'static str, String)>) -> String {
        use std::io::{BufRead as _, BufReader, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/releases", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut line = String::new();
                let _ = BufReader::new(&stream).read_line(&mut line);
                let path = line.split(' ').nth(1).unwrap_or_default();
                let answer = match files.iter().find(|(name, _)| *name == path) {
                    Some((_, body)) => format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()),
                    None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                };
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        address
    }

    #[tokio::test]
    async fn a_private_main_can_give_the_signed_stone_without_public_access() {
        let (_dir, home) = fresh();
        let stone = signed(&body(BOX1, "0.8.0", "ef"));
        let address = releases(vec![("/releases/boxes.json", stone.clone())]);
        let mut private = body(BOX2, "0.8.1", RUST);
        private["packs"][local_target().unwrap()]["url"] = format!("{address}/pack.tar.gz").into();
        let newer = Candidate::verify(signed(&private), &keys()).unwrap();
        let given = super::for_older(&home, &newer, &keys(), &crate::fleet::Fetcher::default()).await.unwrap();
        assert_eq!(given.envelope(), stone);
    }

    /// 2.0.0 requires 1.2.0, which requires 0.9.0, which requires 0.8.0: one after the other.
    #[tokio::test]
    async fn several_stops_are_taken_one_after_the_other() {
        let next = |home: Home, address: String| async move {
            let newest = Candidate::verify(signed(&requiring("2.0.0", "1.2.0", "ef")), &keys()).unwrap();
            super::next_stop(&home, Some(&address), &newest, &keys(), &crate::fleet::Fetcher::default()).await
                .map(|stop| stop.map(|stop| stop.version().to_owned()))
        };
        let stops = || vec![
            ("/releases/download/v1.2.0/boxes-release.json", signed(&requiring("1.2.0", "0.9.0", "cd"))),
            ("/releases/download/v0.9.0/boxes-release.json", signed(&requiring("0.9.0", "0.8.0", "cd"))),
        ];
        for (version, takes) in [("0.8.0", Some("0.9.0")), ("0.9.0", Some("1.2.0")), ("1.2.0", None), ("0.8.0-beta.66", None)] {
            let record = if version.starts_with("0.8.0") { body(BOX1, version, RUST) } else { requiring(version, "0.8.0", RUST) };
            let (_dir, home) = running(version, RUST, &record);
            assert_eq!(next(home, releases(stops())).await.unwrap().as_deref(), takes, "{version}");
        }
        // A stop that isn't there, isn't that very release, or that this computer doesn't trust: an
        // error, never the newest or another stop instead.
        let (_dir, home) = running("0.8.0", RUST, &body(BOX1, "0.8.0", RUST));
        let gone = next(home.clone(), releases(stops()[..1].to_vec())).await.unwrap_err();
        assert_eq!(gone.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(gone.to_string(), "Kuvo 0.9.0 couldn't be found to give this computer first.");
        let mut unsigned = signed(&requiring("0.9.0", "0.8.0", "cd"));
        unsigned = unsigned.replacen(&STANDARD.encode(signer().verifying_key().as_bytes()), &STANDARD.encode([9; 32]), 1);
        for wrong in [signed(&requiring("0.9.1", "0.8.0", "cd")), signed(&body(BOX1, "0.9.0", "cd")), unsigned, "{}".into()] {
            let mut stops = stops();
            stops[1].1 = wrong;
            let refused = next(home.clone(), releases(stops)).await.unwrap_err();
            assert_ne!(refused.kind(), std::io::ErrorKind::NotFound, "{refused}");
        }
    }

    /// A release whose packs are named at the releases' second address is a public one still: the computer
    /// that runs it reads the public feed, not one beside its pack.
    #[test]
    fn a_pack_at_the_second_address_doesnt_make_a_channel_private() {
        let feed = |url: &str| {
            let mut release = body(BOX2, "0.8.1", RUST);
            release["packs"][local_target().unwrap()]["url"] = url.into();
            Candidate::verify(signed(&release), &keys()).unwrap().private_feed(true)
        };
        assert_eq!(feed(&format!("{}/download/v0.8.1/pack.tar.gz", crate::updater::SECOND_RELEASES)), None);
        assert_eq!(feed(&format!("{}/download/v0.8.1/pack.tar.gz", crate::updater::RELEASES)), None);
        assert_eq!(feed("https://feed.example/pack.tar.gz").as_deref(), Some("https://feed.example/boxes-current.json"));
    }

    /// A released machine (0.7.2, beta.1) takes 0.8.0 and nothing newer: a computer past 0.8.0 that
    /// brings it up to date over SSH gives it 0.8.0's own signed release, from 0.8.0's tag, never its
    /// own; one before gives its own, as before.
    #[tokio::test]
    async fn a_computer_past_0_8_0_gives_an_older_one_0_8_0_not_its_own() {
        use super::{for_older, stone_from};
        use crate::fleet::{Candidate, Fetcher};
        let fetcher = Fetcher::default();
        let (_dir, home) = fresh();

        // Its own release is box/1 (0.8.0 or before): that, with nothing read.
        let own = Candidate::verify(signed(&body(BOX1, "0.8.0", RUST)), &keys()).unwrap();
        let given = for_older(&home, &own, &keys(), &fetcher).await.unwrap();
        assert_eq!(given.envelope(), own.envelope());

        // Past 0.8.0 (box/2): never its own (here, with no releases named, nothing at all).
        let mut record = body(BOX2, "0.8.1", RUST);
        record["packs"][local_target().unwrap()]["url"] = "https://github.com/example/pack.tar.gz".into();
        let newer = Candidate::verify(signed(&record), &keys()).unwrap();
        let failure = for_older(&home, &newer, &keys(), &fetcher).await.err().unwrap();
        assert!(failure.to_string().contains("/download/v0.8.0/boxes-release.json"));

        // 0.8.0's own record on its tag.
        let stone = signed(&body(BOX1, "0.8.0", "ef"));
        let address = releases(vec![("/releases/download/v0.8.0/boxes-release.json", stone.clone())]);
        let given = stone_from(&address, &keys(), &fetcher).await.unwrap();
        assert_eq!((given.version(), given.envelope()), ("0.8.0", stone.as_str()));

        // Anything else there is refused: another version, a box/2 release, a key this computer doesn't
        // trust, or nothing.
        for (record, trusted) in [
            (signed(&body(BOX1, "0.8.0-beta.66", "ef")), keys()),
            (signed(&body(BOX2, "0.8.0", "ef")), keys()),
            (stone.clone(), vec![STANDARD.encode(SigningKey::from_bytes(&[9; 32]).verifying_key().as_bytes())]),
        ] {
            let address = releases(vec![("/releases/download/v0.8.0/boxes-release.json", record)]);
            assert!(stone_from(&address, &trusted, &fetcher).await.is_err());
        }
        assert!(stone_from(&releases(Vec::new()), &keys(), &fetcher).await.is_err(), "not published");
    }

    #[test]
    fn a_computer_reads_the_live_feed_once_past_0_8_0_and_repairs_from_its_own_record() {
        assert_eq!(feed_name(false), "boxes.json");
        assert_eq!(feed_name(true), "boxes-current.json");
        assert_eq!(release_record("0.8.0-beta.66"), "boxes.json");
        assert_eq!(release_record("0.7.2"), "boxes.json");
        assert_eq!(release_record("0.8.0"), "boxes-release.json");
        assert_eq!(release_record("0.8.1-beta.1"), "boxes-release.json");
        assert_eq!(release_record("0.9.0"), "boxes-release.json");
    }

    #[test]
    fn every_path_that_prepares_or_switches_refuses_a_box2_release_before_0_8_0() {
        let (dir, home) = running("0.8.0-beta.66", RUST, &body(BOX1, "0.8.0-beta.66", RUST));
        let envelope = signed(&body(BOX2, "0.8.1", "cd"));
        let newer = SignedRelease::verify(envelope.as_bytes(), &keys()).unwrap();
        let target = local_target().unwrap();
        // (The trusted keys here are Kuvo's own: what this computer runs is refused before them.)

        // Preparation, from the feed's download or a release given whole.
        let prepared = crate::staging::prepare(&home, &newer, target, std::io::Cursor::new(b"not read"), envelope.as_bytes(), &keys(), |_| {});
        assert!(prepared.is_err_and(|error| is_behind(&error)), "prepare");

        // An installer's media, put in place of an older box.
        let media = dir.path().join("media");
        fs::create_dir_all(&media).unwrap();
        fs::write(media.join(newer.pack_for(target).unwrap().filename().unwrap()), b"not read").unwrap();
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        {
            let selection = crate::staging::prepare_install_selection(&home, &newer, &media, envelope.as_bytes());
            assert!(selection.is_err_and(|error| is_behind(&error)), "installer media");
        }

        // The switch, should a box/2 release have been prepared before.
        let candidate = Candidate::verify(envelope.clone(), &keys()).unwrap();
        assert!(behind(candidate.admitted(&home, &keys())), "the feed's offer");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let switched = runtime.block_on(candidate.activate(&home, i64::MAX));
        assert!(switched.is_err_and(|error| is_behind(&error)), "the switch");

        // An update given by hand (`kuvo-box update --phase prepare --from <folder>`).
        fs::write(media.join("boxes.json"), &envelope).unwrap();
        let answer = crate::prepare_command::prepare_update(&home, &media, Some(&keys()[0])).unwrap();
        assert_eq!(answer["result"], "blocked", "{answer}");
        assert_eq!(answer["message"], "This computer updates to Kuvo 0.8.0 first, then to this release.");
        assert!(!home.run().join("fleet-ready.json").exists(), "nothing was prepared");
    }
}
