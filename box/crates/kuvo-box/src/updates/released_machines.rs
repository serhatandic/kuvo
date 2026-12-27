//! COMPAT(2027-03-11): A released 0.7 machine has no release mail reader. Its main sends the signed
//! installer over the address it saved while setting up that account.

use std::{collections::BTreeMap, io, time::Duration};

use kuvo_keeper::fleet::{self, Candidate, Fetcher, InstallerMedia};
use kuvo_setup::{SavedMachine, SetupHandle, with_saved_machine};
use kuvo_store::{files, home::Home};
use serde_json::Value;
use tokio::{task::JoinHandle, time::Instant};

pub struct Checks {
    next: Instant,
    every: Duration,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl Checks {
    pub fn new(scratch: bool) -> Self {
        let (delay, every) = if scratch {
            (Duration::ZERO, Duration::from_secs(2))
        } else {
            (Duration::from_secs(20), Duration::from_secs(15 * 60))
        };
        Self {
            next: Instant::now() + delay,
            every,
            task: None,
        }
    }

    pub fn deadline(&self) -> Instant {
        if self.task.is_some() {
            Instant::now() + Duration::from_secs(2)
        } else {
            self.next
        }
    }

    pub async fn tick(
        &mut self,
        home: &Home,
        release: Option<&Candidate>,
        fetcher: &Fetcher,
        setup: &SetupHandle,
        standalone: bool,
    ) {
        if self.task.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        if let Some(task) = self.task.take() {
            match task.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => eprintln!("Checking the released machines: {error}"),
                Err(error) => eprintln!("The released-machine check stopped: {error}"),
            }
        }
        if Instant::now() >= self.next
            && home.root().join("machines.json").is_file()
            && let Some(release) = release
        {
            self.next = Instant::now() + self.every;
            self.task = Some(tokio::spawn(round(
                home.clone(),
                release.clone(),
                fetcher.clone(),
                setup.clone(),
                standalone,
                self.every,
            )));
        }
    }
}

impl Checks {
    /// Try Again on a machine still joining: its wait cleared, and a round at once. False when this
    /// box isn't waiting on it.
    pub fn retry(&mut self, home: &Home, id: &str) -> io::Result<bool> {
        let mut record = waiting(home);
        let Some(waits) = record.get_mut(id) else {
            return Ok(false);
        };
        waits.next = 0;
        files::write_secret(&home.root().join(WAITING), &serde_json::to_vec(&record)?)?;
        self.next = Instant::now();
        Ok(true)
    }
}

impl Drop for Checks {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

fn probe_script() -> String {
    format!(r#"
set -eu
K="$HOME/.kuvo-code"
[ "$(uname -s)" = Linux ] || exit 0
[ -d "$K" ] && [ ! -L "$K" ] && [ ! -e "$K/run/off" ] || exit 0
if [ -L "$K/bin" ]; then
    # An attempt that reached selection can still owe the keeper start.
    J="$K/updates/install/released-machine.json"
    [ -f "$J" ] && [ ! -L "$J" ] || exit 0
elif [ -f "$K/bin/box-version" ]; then
    case "$(cat "$K/bin/box-version")" in 0.7.2 | 0.8.0-beta.1) ;; *) exit 0 ;; esac
else
    [ -f "$K/bin/kuvo-start" ] || [ -f "$K/{}" ] || exit 0
fi
case "$(uname -m)" in
    x86_64) printf 'x86_64-unknown-linux-musl\n' ;;
    aarch64) printf 'aarch64-unknown-linux-musl\n' ;;
esac
"#, kuvo_store::link::PATH)
}

/// COMPAT(2027-03-11): What this computer knows of each released machine it's updating: one that's waiting to finish
/// updating, why, since when, and when it's tried next (`run/released-machines.json`).
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
const WAITING: &str = "run/released-machines.json";
/// The longest wait between tries, in rounds.
const LONGEST: u32 = 16;

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Waiting {
    state: String,
    /// Why, for the computers list: `busy` (another installation change, or its own processes in
    /// the way) or `failed`; `reason` says it in words, for the log.
    #[serde(default)]
    code: String,
    reason: String,
    tries: u32,
    since: i64,
    next: i64,
}

/// One machine's round: nothing to do there, done, or still to finish (why).
enum Step {
    Nothing,
    Done,
    Waits(&'static str, String),
}

use kuvo_store::now_ms as now;

fn waiting(home: &Home) -> BTreeMap<String, Waiting> {
    files::read(&home.root().join(WAITING))
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

async fn round(
    home: Home,
    release: Candidate,
    fetcher: Fetcher,
    setup: SetupHandle,
    standalone: bool,
    every: Duration,
) -> io::Result<()> {
    let Some(bytes) = files::read(&home.root().join("machines.json"))? else {
        return Ok(());
    };
    let records: Vec<Value> = serde_json::from_slice(&bytes)?;
    let before = waiting(&home);
    let mut after = before.clone();
    after.retain(|destination, _| records.iter().any(|row| row["destination"] == *destination));
    for record in records {
        let Some(destination) = record["destination"].as_str() else {
            continue;
        };
        if fleet::stopped(&home) || !standalone && !setup.may_switch_fleet().await {
            break;
        }
        // A try that didn't finish waits its turn: twice as long each time, up to a cap.
        if after.get(destination).is_some_and(|waits| waits.next > now()) {
            continue;
        }
        let (code, reason) = match upgrade(&home, destination, &release, &fetcher, &setup, standalone).await {
            Ok(Step::Nothing | Step::Done) => {
                after.remove(destination);
                continue;
            }
            // Off, or not answering at its address: tried again each round, quietly.
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => continue,
            Ok(Step::Waits(code, reason)) => (code, reason),
            Err(error) => ("failed", error.to_string()),
        };
        eprintln!("Checking the released machine {destination}: {reason}");
        let entry = after.entry(destination.to_owned()).or_insert(Waiting {
        state: "waiting".into(),
            code: String::new(),
        reason: String::new(),
        tries: 0,
        since: now(),
        next: 0,
        });
        entry.tries += 1;
        code.clone_into(&mut entry.code);
        entry.reason = reason;
        let rounds = 1u32 << entry.tries.saturating_sub(1).min(4);
        let wait = every.saturating_mul(rounds.min(LONGEST));
        entry.next = now() + i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
    }
    if after != before {
        if after.is_empty() {
            files::remove_file_synced(&home.root().join(WAITING))?;
        } else {
            files::write_secret(&home.root().join(WAITING), &serde_json::to_vec(&after)?)?;
        }
    }
    Ok(())
}

async fn upgrade(
    home: &Home,
    destination: &str,
    release: &Candidate,
    fetcher: &Fetcher,
    setup: &SetupHandle,
    standalone: bool,
) -> io::Result<Step> {
    let Some(target) = with_saved_machine(home, destination, probe).await? else {
        return Ok(Step::Nothing);
    };
    // It takes 0.8.0 first: where this computer runs a release past it, it gives 0.8.0's own, and the
    // machine goes on from there by itself (kuvo_keeper::stone::for_older).
    // A slow release download must never keep the account reserved.
    let release = kuvo_keeper::stone::for_older(home, release, &fleet::trusted_keys(home), fetcher).await?;
    let media = release.installer_media(home, target, fetcher).await?;
    with_saved_machine(home, destination, async |machine| {
        if probe(machine).await? != Some(target)
            || fleet::stopped(home)
            || !standalone && !setup.may_switch_fleet().await
        {
            return Ok(Step::Nothing);
        }
        // Its update brings it into this setup too, so it waits, quietly, until this computer can
        // write its setup.
        if !setup.may_bring_machines().await {
            return Ok(Step::Nothing);
        }
        let identity = machine.identity().to_owned();
        // The media once: a machine that has this pack already (a try that didn't finish) uses it.
        let kept = machine
            .run(&media_check(&media), io::empty(), Duration::from_secs(120))
            .await?;
        let script = install_script(&identity, &media);
        let input: Box<dyn io::Read + Send> = if kept.status.success() && String::from_utf8_lossy(&kept.stdout).trim() == "kept" {
            Box::new(io::empty())
        } else {
            Box::new(media.archive)
        };
        let installed = machine
            .run(&script, input, Duration::from_secs(1200))
            .await?;
        let reply = last_line(&installed.stdout);
        if installed.status.code() == Some(4) {
            return Ok(Step::Waits(
                "busy",
                reply["message"]
                    .as_str()
                    .unwrap_or("Another installation change is under way there.")
                    .to_owned(),
            ));
        }
        if !installed.status.success() {
            let message = reply["message"]
                .as_str()
                .unwrap_or("The released machine couldn't install its signed update.");
            return Ok(Step::Waits("failed", message.to_owned()));
        }
        if reply["result"] != "held" {
            return Ok(Step::Done);
        }
        // Held before its new keeper starts: brought in, or, where it trusts another Mac, as it is.
        let membership = match serde_json::from_value::<Option<kuvo_setup::BroughtComputer>>(
            reply["computer"].clone(),
        ) {
            Ok(Some(computer)) => match setup.bring_machine(destination, &identity, computer).await {
                Ok(brought) => serde_json::to_vec(&brought)?,
                Err(error) => {
                    eprintln!("Bringing {destination} into this setup: {error}");
                    Vec::new()
                }
            },
            _ => Vec::new(),
        };
        let started = machine
            .run(&member_script(&identity), io::Cursor::new(membership), Duration::from_secs(120))
            .await?;
        let reply = last_line(&started.stdout);
        if !started.status.success() {
            let message = reply["message"]
                .as_str()
                .unwrap_or("The released machine's new keeper couldn't start.");
            return Ok(Step::Waits("failed", message.to_owned()));
        }
        if let Some(message) = reply["message"].as_str() {
            eprintln!("Bringing {destination} into this setup: {message}");
        }
        Ok(Step::Done)
    })
    .await
}

fn last_line(output: &[u8]) -> Value {
    std::str::from_utf8(output)
        .ok()
        .and_then(|text| text.lines().rev().find(|line| !line.trim().is_empty()))
        .and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or_default()
}

/// The held update's second half, from the release it installed: the membership on stdin.
fn member_script(identity: &str) -> String {
    format!(
        r#"set -eu
K="$HOME/.kuvo-code"
[ ! -L "$K" ] || exit 78
exec "$K/bin/kuvo-box" install-released-machine-member '{identity}'
"#
    )
}

async fn probe(machine: &mut SavedMachine) -> io::Result<Option<&'static str>> {
    let probe = machine
        .run(&probe_script(), io::empty(), Duration::from_secs(60))
        .await?;
    if !probe.status.success() {
        return Err(io::Error::other(
            "The released machine couldn't be checked.",
        ));
    }
    Ok(
        match std::str::from_utf8(&probe.stdout)
            .map_err(io::Error::other)?
            .trim()
        {
            "x86_64-unknown-linux-musl" => Some("x86_64-unknown-linux-musl"),
            "aarch64-unknown-linux-musl" => Some("aarch64-unknown-linux-musl"),
            _ => None,
        },
    )
}

/// Whether this machine holds the media in full already: the pack by its digest, and what runs it.
fn kept_media(media: &InstallerMedia) -> String {
    format!(
        r#"K="$HOME/.kuvo-code"
M="$K/updates/install/media"
kept() {{
    [ ! -L "$K" ] && [ ! -L "$K/updates" ] && [ ! -L "$K/updates/install" ] && [ ! -L "$M" ] &&
        [ -f "$M/boxes.json" ] && [ -f "$M/kuvo-install" ] && [ -x "$M/kuvo-install-bin" ] &&
        [ -f "$M/{pack}" ] && sum=$(sha256sum <"$M/{pack}") && [ "${{sum%% *}}" = '{digest}' ]
}}"#,
        pack = media.pack_name,
        digest = media.pack_sha256,
    )
}

fn media_check(media: &InstallerMedia) -> String {
    format!("{}
if kept; then echo kept; fi
", kept_media(media))
}

fn install_script(identity: &str, media: &InstallerMedia) -> String {
    // The transport checked the saved machine ID. The pack name and digest
    // have a restricted alphabet and came from the verified manifest. What it
    // receives stays (in updates/install/media) until the update finishes, so
    // a try that doesn't finish never needs the media again.
    format!(
        r#"set -eu
umask 077
{kept}
I="$K/updates/install"
[ ! -L "$K" ] && [ ! -L "$K/updates" ] && [ ! -L "$I" ] && [ ! -L "$M" ] || exit 78
mkdir -p "$I"
if ! kept; then
    T=$(mktemp -d "$I/.incoming.XXXXXXXX") || exit 1
    trap 'rm -rf -- "$T"' EXIT
    trap 'exit 1' HUP INT TERM
    tar xf - -C "$T" boxes.json kuvo-install '{pack}'
    sum=$(sha256sum <"$T/{pack}")
    [ "${{sum%% *}}" = '{digest}' ] || exit 1
    tar xOzf "$T/{pack}" bin/kuvo-box >"$T/kuvo-install-bin" 2>/dev/null ||
        tar xOzf "$T/{pack}" ./bin/kuvo-box >"$T/kuvo-install-bin"
    chmod 700 "$T/kuvo-install-bin"
    rm -rf -- "$M"
    mv "$T" "$M"
fi
sh "$M/kuvo-install" released-machine --identity '{identity}' --hold
"#,
        kept = kept_media(media),
        pack = media.pack_name,
        digest = media.pack_sha256,
    )
}
