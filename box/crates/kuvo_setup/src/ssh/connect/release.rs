//! A Linux computer added over SSH is installed as every Linux computer is: from the running
//! signed release's installer media for its system, by that release's own installer. It holds
//! before its keeper starts (`install-linux hold`), so the computer joins first; then the same
//! installation finishes (`install-linux new`), with its keeper and its start after a restart
//! (the Windows sign-in task in WSL, the crontab line elsewhere).

use std::path::Path;

use kuvo_keeper::{
    fleet::{self, Candidate, Fetcher, InstallerMedia},
    manifest::UPDATE_KEY,
};
use kuvo_store::home::Home;

use super::{Destination, Reservation, Target};

/// Where the media waits on the computer until its installation finishes, and what runs it.
const MEDIA: &str = r#"M="$K/updates/install/media""#;
/// The installer couldn't start the keeper of a computer that has joined.
pub(super) const NOT_STARTED: i32 = 3;

/// The running release's installer media for `target`'s system: the signed manifest, the
/// installer and the pack, held here or fetched from the release's own address.
pub(super) async fn media(
    home: &Path,
    target: Target,
    name: &str,
) -> Result<InstallerMedia, String> {
    let none = || {
        format!(
            "Kuvo Code has no files of its own to give {name} yet. Update Kuvo Code here, then try again."
        )
    };
    let pack = match target.cpu {
        "x86_64" => "x86_64-unknown-linux-musl",
        "aarch64" => "aarch64-unknown-linux-musl",
        _ => return Err(none()),
    };
    let home = Home::new(home.to_owned()).map_err(|_| none())?;
    // A test's own home may trust its own release key; every other home trusts Kuvo's.
    let key = std::env::var("KUVO_TEST_RELEASE_KEY")
        .ok()
        .filter(|_| kuvo_keeper::prepare_command::is_scratch(&home).unwrap_or(false))
        .unwrap_or_else(|| UPDATE_KEY.into());
    let running = fleet::installed(&home)
        .ok()
        .and_then(|(_, running)| running)
        .and_then(|release| fleet::installed_envelope(&home, &release))
        .and_then(|envelope| Candidate::verify(envelope, &key).ok())
        .ok_or_else(none)?;
    running
        .installer_media(&home, pack, &Fetcher::default())
        .await
        .map_err(|error| {
            eprintln!("Giving {name} Kuvo Code's release: {error}");
            format!(
                "Kuvo Code couldn’t get its files for {name}. Check that this computer is online, then try again."
            )
        })
}

impl Destination {
    /// The media put on the computer, then its installation made up to the keeper's start.
    pub(super) async fn install_release(
        &self,
        account: &mut Reservation<'_>,
        media: InstallerMedia,
    ) -> Result<(), String> {
        let script = format!(
            r#"set -eu
umask 077
K="$HOME/{root}"
{MEDIA}
I="$K/updates/install"
[ ! -L "$K" ] && [ ! -L "$K/run" ] && [ ! -L "$K/updates" ] && [ ! -L "$I" ] && [ ! -L "$M" ] || exit 78
[ ! -e "$K/run/setup-card.json" ] && [ ! -e "$K/run/link.json" ] && [ ! -e "$K/bin/kuvo-link.js" ] || exit 78
mkdir -p "$I"
T=$(mktemp -d "$I/.incoming.XXXXXXXX") || exit 1
trap 'rm -rf -- "$T"' EXIT
trap 'exit 1' HUP INT TERM
tar xf - -C "$T" boxes.json kuvo-install '{pack}'
if command -v sha256sum >/dev/null 2>&1; then sum=$(sha256sum <"$T/{pack}"); else sum=$(shasum -a 256 <"$T/{pack}"); fi
[ "${{sum%% *}}" = '{digest}' ] || exit 1
tar xOzf "$T/{pack}" bin/kuvo-box >"$T/kuvo-install-bin" 2>/dev/null ||
    tar xOzf "$T/{pack}" ./bin/kuvo-box >"$T/kuvo-install-bin"
chmod 700 "$T/kuvo-install-bin"
rm -rf -- "$M"
mv "$T" "$M"
trap - EXIT
"$M/kuvo-install-bin" install-linux hold "$M" '{root}' </dev/null
"#,
            root = self.root,
            pack = media.pack_name,
            digest = media.pack_sha256,
        );
        let ran = account.run(&script, media.archive, 600).await?;
        let answer = String::from_utf8_lossy(&ran.stdout);
        let answer: serde_json::Value = answer
            .lines()
            .last()
            .and_then(|line| serde_json::from_str(line).ok())
            .unwrap_or_default();
        if ran.status.success() && answer["result"] == "held" {
            return Ok(());
        }
        eprintln!(
            "Installing Kuvo Code on {}: {}{}",
            self.name,
            answer,
            ran.stderr.lines().last().unwrap_or_default()
        );
        Err(match answer["message"].as_str() {
            Some(message) => format!(
                "Kuvo Code couldn’t be installed on {}: {message}",
                self.name
            ),
            None => format!("Kuvo Code’s files couldn’t be put on {}.", self.name),
        })
    }

    /// After `ssh-enroll`, the installation finishes: its keeper starts, the normal way.
    pub(super) fn finish_release(&self) -> String {
        format!(
            r#"{MEDIA}
started=$("$M/kuvo-install-bin" install-linux new "$M" '{root}' </dev/null) || {{
  printf '%s\n' "$started" | tail -n 1 >&2
  exit {NOT_STARTED}
}}"#,
            root = self.root
        )
    }
}

/// What the installer said when the keeper of a computer that has joined didn't start.
pub(super) fn not_started(stderr: &str, name: &str) -> String {
    let said = stderr
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .and_then(|answer| answer["message"].as_str().map(str::to_owned));
    match said {
        Some(message) => {
            format!("{name} joined your computers, but Kuvo Code didn’t start there: {message}")
        }
        None => {
            format!("{name} joined your computers, but Kuvo Code didn’t start there. Try again.")
        }
    }
}
