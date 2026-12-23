//! A Linux computer added over SSH is installed as every Linux computer is: from the running
//! signed release's pack for its system (with its manifest and installer), by that release's own installer. It holds
//! before its keeper starts (`install-linux hold`), so the computer joins first; then the same
//! installation finishes (`install-linux new`), with its keeper and its start after a restart
//! (the Windows sign-in task in WSL, the crontab line elsewhere).

use kuvo_keeper::fleet::VerifiedPack;

use super::{Destination, Reservation};

/// Where the media waits on the computer until its installation finishes, and what runs it.
const MEDIA: &str = r#"M="$K/updates/install/media""#;
/// The installer couldn't start the keeper of a computer that has joined.
pub(super) const NOT_STARTED: i32 = 3;

/// The installer's media, as an app carries it: the signed manifest, the installer, the pack.
fn media(pack: &VerifiedPack) -> Result<Vec<u8>, String> {
    let unreadable = || "Couldn’t read the Kuvo Code release.".to_owned();
    if matches!(
        pack.name.as_str(),
        "boxes.json" | "kuvo-install" | "kuvo-install-bin"
    ) {
        return Err(unreadable());
    }
    let mut archive = tar::Builder::new(Vec::new());
    for (path, bytes) in [
        ("boxes.json", pack.envelope.as_bytes()),
        (
            "kuvo-install",
            include_bytes!("../../../../../resources/install/kuvo-install").as_slice(),
        ),
        (pack.name.as_str(), pack.bytes.as_slice()),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o600);
        header.set_size(bytes.len() as u64);
        archive
            .append_data(&mut header, path, bytes)
            .map_err(|_| unreadable())?;
    }
    archive.into_inner().map_err(|_| unreadable())
}

impl Destination {
    /// The media put on the computer, then its installation made up to the keeper's start.
    pub(super) async fn install_release(
        &self,
        account: &mut Reservation<'_>,
        pack: VerifiedPack,
    ) -> Result<(), String> {
        let archive = tokio::task::spawn_blocking(move || media(&pack).map(|bytes| (bytes, pack)))
            .await
            .map_err(|_| "Couldn’t read the Kuvo Code release.")??;
        let (archive, pack) = archive;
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
            pack = pack.name,
            digest = pack.release.sha256,
        );
        let ran = account.run(&script, archive, 600).await?;
        let answer = String::from_utf8_lossy(&ran.stdout);
        let answer: serde_json::Value = answer
            .lines()
            .last()
            .and_then(|line| serde_json::from_str(line).ok())
            .unwrap_or_default();
        if ran.status.success() && answer["result"] == "held" {
            account.installed = Some(pack.release.target().map_err(|_| "Couldn’t read the Kuvo Code release.")?);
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
