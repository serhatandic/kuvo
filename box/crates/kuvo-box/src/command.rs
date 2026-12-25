//! Every way `kuvo-box` is started, parsed in one place.
//!
//! A starter names one of these shapes exactly. Anything else gets one plain refusal; the few
//! commands people type themselves say their own usage line, with exit status 2.

use std::{ffi::OsString, path::PathBuf};

use kuvo_server::ssh;

/// A command that works on the Kuvo home named by `KUVO_HOME` (on Windows, the account's).
#[derive(Debug)]
pub enum AtHome<'a> {
    /// The resident. `helper` is Kuvo Helper's start on a Mac (`serve --resident`), `supervised`
    /// the Windows keeper's (`serve --supervised`).
    Serve {
        helper: bool,
        supervised: bool,
    },
    /// The keeper, or a word to it.
    Keep(kuvo_keeper::Command),
    /// An SSH exchange: `route`, `route --internal [path]`, `route-to`.
    Route(ssh::Command),
    /// The installer joins a setup with the code on stdin (`install --join`).
    Join,
    /// A fresh rented computer obtains its encrypted installer code from the broker.
    RentalJoin,
    /// An SSH-enrolled computer joins under the given name, with the code on stdin.
    SshEnroll(&'a str),
    /// The SSH copy's seed is applied, or rolled back.
    #[cfg(unix)]
    SshSeed {
        rollback: bool,
    },
    /// A peer's seed arrives on stdin (`box seed`).
    Seed,
    /// A member's erase finishes (`wipe-member`).
    WipeMember,
    /// Kuvo is removed from this computer, as its resident handed over (`remove-kuvo`).
    RemoveKuvo,
    /// Kuvo stops on a Mac whose app was deleted (`app-deleted`).
    #[cfg(target_os = "macos")]
    AppDeleted,
    Uninstall {
        check: bool,
    },
    /// The Windows sign-in task is made and started, or removed.
    #[cfg(windows)]
    Startup {
        install: bool,
    },
    /// The installer's cancellation receipts are listed, or one on stdin is applied.
    Recovery {
        apply: bool,
    },
    /// What the resident started as this PID says about itself.
    /// `own_helper`: only where the selected release's own Kuvo Helper started it (a Mac's trial).
    ResidentInfo {
        pid: u32,
        own_helper: bool,
    },
    /// The keeper's release record is repaired.
    Repair,
    /// The WSL distribution named registers its Windows sign-in task.
    WslStartup(&'a str),
    /// COMPAT(2027-03-11): A released beta.1 Mac's settings verb over SSH.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    Settings(Settings<'a>),
    /// The SSH identity backups are kept under.
    BackupIdentity,
}

/// COMPAT(2027-03-11): A released beta.1 Mac's settings verbs (`box read|adopt|change|personalities`, `box key <name>`).
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settings<'a> {
    Read,
    Adopt,
    Change,
    Personalities,
    Key(&'a str),
}

/// What `rehome <root> …` asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Rehome {
    Status,
    /// `--new --check`, in either order.
    NewCheck,
    #[cfg(target_os = "macos")]
    SignIns,
    #[cfg(target_os = "macos")]
    New {
        release: Option<PathBuf>,
        keeps_awake: Option<bool>,
    },
    #[cfg(target_os = "macos")]
    Resume,
    #[cfg(target_os = "macos")]
    Back,
    #[cfg(target_os = "macos")]
    Settle,
    Run {
        app: PathBuf,
        release: PathBuf,
        engine: PathBuf,
    },
}

/// The fresh installer's verbs (Linux and native Windows).
#[cfg(any(target_os = "linux", windows))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallVerb {
    Status,
    Move,
    New,
    /// `new` up to its keeper's start: an add over SSH enrolls the computer first, then `new`
    /// finishes the same installation.
    Hold,
    /// `new` that joins a setup with the installer code on stdin before its keeper starts.
    Join,
    /// The installer run again on a computer that has Kuvo: put right, started, and asked to look for
    /// an update.
    #[cfg(target_os = "linux")]
    Again,
}

#[derive(Debug)]
pub enum Command<'a> {
    /// Commands on the Kuvo home.
    AtHome(AtHome<'a>),
    /// A coding agent's holder. Its own words are read by the holder.
    Hold(&'a [OsString]),
    /// The stdio MCP forwarder an agent starts in its sandbox.
    Mcp,
    /// OpenSSH reads the previously confirmed keys from this box’s private known_hosts file.
    SshKnownHosts(&'a [OsString]),
    /// The independently installed Bun runtime for npm tools.
    Bun(&'a [OsString]),
    /// `opencode` as an agent's shell runs it (`agents-opencode …`).
    AgentsOpenCode(&'a [OsString]),
    /// `kuvo-wake` as an agent's or a person's shell runs it (`wake …`).
    Wake(&'a [OsString]),
    /// The keeper's update preparation. Its own words are read by the keeper.
    Update(&'a [OsString]),
    /// Kuvo Helper's commands. Its own words are read by the keeper.
    #[cfg(target_os = "macos")]
    Helper(&'a [OsString]),
    #[cfg(target_os = "macos")]
    HelperHandOver,
    /// `box labels …`, read by the label restore.
    Labels(&'a [OsString]),
    /// The one switch from a TypeScript beta: its rollback copy.
    #[cfg(unix)]
    PreserveBeforeRust(BeforeRust),
    /// A release checks that its own executable starts.
    Selftest,
    Rehome {
        root: &'a OsString,
        action: Rehome,
    },
    /// Where Kuvo is for the root named, if any.
    Here {
        root: Option<&'a OsString>,
    },
    InstallStatus {
        root: &'a OsString,
        app: Option<&'a OsString>,
        media: Option<&'a OsString>,
    },
    /// Restart Kuvo on a computer whose Kuvo doesn't answer, as the app's installer asks it.
    Restart { root: &'a OsString },
    #[cfg(target_os = "macos")]
    InstallMedia {
        source: &'a OsString,
        root: &'a OsString,
        bundle: &'a OsString,
        start: bool,
    },
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    InstallReleased {
        source: &'a OsString,
        identity: &'a OsString,
        hold: bool,
    },
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    InstallReleasedMember {
        identity: &'a OsString,
    },
    /// A computer's first box from the signed release the installer carries
    /// (`install-linux`, `install-windows`).
    #[cfg(any(target_os = "linux", windows))]
    InstallFresh {
        verb: InstallVerb,
        source: &'a OsString,
        name: &'a OsString,
    },
    /// The desktop app put here from an unpacked release (`install-app <release> [--older]`).
    #[cfg(target_os = "linux")]
    InstallApp { release: &'a OsString, older: bool },
    /// Kuvo's uninstall in a terminal (`uninstall-linux [--keep-data | --all-data]`).
    #[cfg(target_os = "linux")]
    UninstallLinux(Option<kuvo_setup::leaving::Choice>),
    /// How a removal this Mac's Kuvo handed over ended, for its app that waits (`removal-ended
    /// keep|all`).
    #[cfg(target_os = "macos")]
    RemovalEnded(kuvo_setup::leaving::Choice),
    /// Kuvo's uninstall on this PC, where the Kuvo it has isn't running to be asked
    /// (`uninstall-windows describe|keep|all <root> [<worktrees>]`, `… ended <root> keep|all`).
    #[cfg(windows)]
    UninstallWindows {
        asked: crate::uninstall_windows::Asked,
        name: &'a OsString,
    },
    /// The app taken off a PC that has no Kuvo set up (`remove-app`).
    #[cfg(windows)]
    RemoveApp,
    /// A test fixture writes a file into its scratch home.
    #[cfg(all(windows, feature = "agent-runtime-fixture"))]
    FixtureWrite(&'a OsString),
}

/// Why a command line isn't one of the commands.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A command's own usage line, said as it is with exit status 2.
    Usage(&'static str),
    /// Said as `kuvo-box: …` with exit status 1.
    Plain(String),
}

/// The steps of the switch's rollback copy, in the order the keeper runs them.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BeforeRust {
    /// Whether this home can be switched, before anything is stopped.
    Check,
    /// Most of the copy, made while the beta still answers.
    Prepare,
    /// The copy finished with the beta stopped, and published.
    Copy,
}

/// The fresh installer's command on this system.
#[cfg(target_os = "linux")]
const FRESH_INSTALL: &str = "install-linux";
#[cfg(windows)]
const FRESH_INSTALL: &str = "install-windows";

const USAGE: &str = "usage: kuvo-box serve | keep [select <release> | handover | pause | off] | install --join | installer-recovery issue|apply | box seed | uninstall [--check] | wipe-member | route [--internal [path]] | route-to (set KUVO_HOME)";
pub const REHOME_USAGE: &str = "usage: kuvo-box rehome <root> --status | --resume | --settle | --sign-ins | --back | --new [--check | --release <folder> [--keeps-awake on|off]] | --run --app <bundle> --release <folder> --engine <folder>";
pub const INSTALL_STATUS_USAGE: &str =
    "usage: kuvo-box install --status --root <name> [--app <bundle>] [--media <folder>]";
#[cfg(windows)]
const UNINSTALL_WINDOWS_USAGE: &str =
    "usage: kuvo-box uninstall-windows describe|keep|all <root> [<worktrees whose changes go>], or ended <root> keep|all";
#[cfg(target_os = "linux")]
const UNINSTALL_LINUX_USAGE: &str = "Say --keep-data or --all-data after --uninstall, or neither to be asked.";
const UNINSTALL_USAGE: &str = "Usage: kuvo-box uninstall [--check]";
const HERE_USAGE: &str = "usage: kuvo-box here [<root>]";

impl<'a> Command<'a> {
    pub fn parse(args: &'a [OsString]) -> Result<Self, Refusal> {
        use AtHome as H;
        let words: Vec<_> = args.iter().map(|arg| arg.to_str()).collect();
        let rest = args.get(1..).unwrap_or_default();
        let home = |command| Ok(Self::AtHome(command));
        match words.as_slice() {
            #[cfg(all(windows, feature = "agent-runtime-fixture"))]
            [Some("fixture-write"), _] => Ok(Self::FixtureWrite(&args[1])),
            [Some("hold"), ..] => Ok(Self::Hold(rest)),
            [Some("mcp")] => Ok(Self::Mcp),
            [Some("ssh-known-hosts"), ..] => Ok(Self::SshKnownHosts(rest)),
            [Some("bun"), ..] => Ok(Self::Bun(rest)),
            [Some("update"), ..] => Ok(Self::Update(rest)),
            #[cfg(target_os = "macos")]
            [Some("helper-hand-over")] => Ok(Self::HelperHandOver),
            #[cfg(target_os = "macos")]
            [Some("helper"), ..] => Ok(Self::Helper(rest)),
            #[cfg(target_os = "macos")]
            [Some("install-media"), ..] => install_media(rest),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            [Some("install-released-machine"), _, _] => Ok(Self::InstallReleased {
                source: &args[1],
                identity: &args[2],
                hold: false,
            }),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            [Some("install-released-machine"), _, _, Some("--hold")] => Ok(Self::InstallReleased {
                source: &args[1],
                identity: &args[2],
                hold: true,
            }),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            [Some("install-released-machine-member"), _] => {
                Ok(Self::InstallReleasedMember { identity: &args[1] })
            }
            #[cfg(target_os = "linux")]
            [Some("install-app"), _] => Ok(Self::InstallApp { release: &args[1], older: false }),
            #[cfg(target_os = "linux")]
            [Some("install-app"), _, Some("--older")] => Ok(Self::InstallApp { release: &args[1], older: true }),
            #[cfg(target_os = "linux")]
            [Some("uninstall-linux"), rest @ ..] => match rest {
                [] => Ok(Self::UninstallLinux(None)),
                [Some("--keep-data")] => Ok(Self::UninstallLinux(Some(kuvo_setup::leaving::Choice::Keep))),
                [Some("--all-data")] => Ok(Self::UninstallLinux(Some(kuvo_setup::leaving::Choice::All))),
                _ => Err(Refusal::Usage(UNINSTALL_LINUX_USAGE)),
            },
            #[cfg(target_os = "macos")]
            [Some("removal-ended"), Some("keep")] => Ok(Self::RemovalEnded(kuvo_setup::leaving::Choice::Keep)),
            #[cfg(target_os = "macos")]
            [Some("removal-ended"), Some("all")] => Ok(Self::RemovalEnded(kuvo_setup::leaving::Choice::All)),
            #[cfg(windows)]
            [Some("uninstall-windows"), Some(asked), _, rest @ ..] if rest.len() < 2 => {
                use crate::uninstall_windows::Asked;
                use kuvo_setup::leaving::Choice;
                let count = || match rest.first() {
                    None => Ok(None),
                    Some(count) => count.and_then(|count| count.parse().ok()).map(Some).ok_or(Refusal::Usage(UNINSTALL_WINDOWS_USAGE)),
                };
                let asked = match (*asked, rest) {
                    ("describe", []) => Asked::Describe,
                    ("keep", _) => Asked::Remove(Choice::Keep, count()?),
                    ("all", _) => Asked::Remove(Choice::All, count()?),
                    ("ended", [Some("keep")]) => Asked::Ended(Choice::Keep),
                    ("ended", [Some("all")]) => Asked::Ended(Choice::All),
                    _ => return Err(Refusal::Usage(UNINSTALL_WINDOWS_USAGE)),
                };
                Ok(Self::UninstallWindows { asked, name: &args[2] })
            }
            #[cfg(windows)]
            [Some("uninstall-windows"), ..] => Err(Refusal::Usage(UNINSTALL_WINDOWS_USAGE)),
            #[cfg(windows)]
            [Some("remove-app")] => Ok(Self::RemoveApp),
            #[cfg(unix)]
            [Some("restart"), Some(name)] if one_name(name) => Ok(Self::Restart { root: &args[1] }),
            #[cfg(windows)]
            [Some(FRESH_INSTALL), Some("restart"), _, Some(name)] if one_name(name) => Ok(Self::Restart { root: &args[3] }),
            #[cfg(any(target_os = "linux", windows))]
            [Some(FRESH_INSTALL), Some(verb), _, _] => Ok(Self::InstallFresh {
                verb: match *verb {
                    "status" => InstallVerb::Status,
                    "move" => InstallVerb::Move,
                    "new" => InstallVerb::New,
                    "hold" => InstallVerb::Hold,
                    "join" => InstallVerb::Join,
                    #[cfg(target_os = "linux")]
                    "again" => InstallVerb::Again,
                    _ => return Err(Refusal::Plain(USAGE.into())),
                },
                source: &args[2],
                name: &args[3],
            }),
            #[cfg(unix)]
            [Some("preserve-before-rust")] => Ok(Self::PreserveBeforeRust(BeforeRust::Copy)),
            #[cfg(unix)]
            [Some("preserve-before-rust"), Some("--check")] => {
                Ok(Self::PreserveBeforeRust(BeforeRust::Check))
            }
            #[cfg(unix)]
            [Some("preserve-before-rust"), Some("--prepare")] => {
                Ok(Self::PreserveBeforeRust(BeforeRust::Prepare))
            }
            [Some("box"), Some("labels"), ..] => Ok(Self::Labels(&args[2..])),
            // COMPAT(2027-03-11): older Rust staging invokes --engine. Drop that form once those
            // readers no longer update to this release. It no longer checks an agent version.
            [Some("selftest")] | [Some("selftest"), Some("--engine"), Some(_)] => Ok(Self::Selftest),
            [Some("rehome"), ..] => rehome(rest),
            [Some("here")] => Ok(Self::Here { root: None }),
            [Some("here"), _] => Ok(Self::Here {
                root: Some(&args[1]),
            }),
            [Some("here"), ..] => Err(Refusal::Usage(HERE_USAGE)),
            [Some("install"), tail @ ..] if tail.contains(&Some("--status")) => {
                install_status(rest)
            }
            [Some("install"), Some("--join")] => home(H::Join),
            [Some("install"), Some("--rental-join")] => home(H::RentalJoin),
            #[cfg(windows)]
            [Some("install"), Some("--startup")] => home(H::Startup { install: true }),
            #[cfg(windows)]
            [Some("uninstall"), Some("--startup")] => home(H::Startup { install: false }),
            [Some("uninstall")] => home(H::Uninstall { check: false }),
            [Some("uninstall"), Some("--check")] => home(H::Uninstall { check: true }),
            [Some("uninstall"), ..] => Err(Refusal::Usage(UNINSTALL_USAGE)),
            [Some("backup-identity")] => home(H::BackupIdentity),
            [Some("ssh-enroll"), Some(name)] => home(H::SshEnroll(name)),
            #[cfg(unix)]
            [Some("ssh-copy-seed")] => home(H::SshSeed { rollback: false }),
            #[cfg(unix)]
            [Some("ssh-rollback-seed")] => home(H::SshSeed { rollback: true }),
            [Some("box"), Some("seed")] => home(H::Seed),
            [Some(kuvo_agents::opencode::from_agents::COMMAND), ..] => Ok(Self::AgentsOpenCode(rest)),
            [Some("wake"), ..] => Ok(Self::Wake(rest)),
            [Some("wipe-member")] => home(H::WipeMember),
            [Some("remove-kuvo")] => home(H::RemoveKuvo),
            #[cfg(target_os = "macos")]
            [Some("app-deleted")] => home(H::AppDeleted),
            [Some("serve")] => home(H::Serve {
                helper: false,
                supervised: false,
            }),
            [Some("serve"), Some("--resident")] => home(H::Serve {
                helper: true,
                supervised: false,
            }),
            #[cfg(windows)]
            [Some("serve"), Some("--supervised")] => home(H::Serve {
                helper: false,
                supervised: true,
            }),
            [Some("installer-recovery"), Some("issue")] => home(H::Recovery { apply: false }),
            [Some("installer-recovery"), Some("apply")] => home(H::Recovery { apply: true }),
            [Some("keep")] => home(H::Keep(kuvo_keeper::Command::Run)),
            [Some("keep"), Some("select"), Some(release)] => home(H::Keep(
                kuvo_keeper::Command::Select(release.parse().map_err(plain)?),
            )),
            [Some("keep"), Some("pause")] => home(H::Keep(kuvo_keeper::Command::Pause)),
            [Some("keep"), Some("off")] => home(H::Keep(kuvo_keeper::Command::Off)),
            [Some("keep"), Some("rescue")] => home(H::Keep(kuvo_keeper::Command::Rescue)),
            [Some("keep"), Some("updates")] => home(H::Keep(kuvo_keeper::Command::Updates)),
            [Some("keep"), Some("handover")] => home(H::Keep(kuvo_keeper::Command::Handover)),
            [Some("keep"), Some("probe")] => home(H::Keep(kuvo_keeper::Command::Probe)),
            [Some("keep"), Some("judge")] => home(H::Keep(kuvo_keeper::Command::Judge)),
            [Some("resident-info"), Some(pid)] => home(H::ResidentInfo {
                pid: pid.parse().map_err(plain)?,
                own_helper: false,
            }),
            [Some("resident-info"), Some(pid), Some("--own-helper")] => home(H::ResidentInfo {
                pid: pid.parse().map_err(plain)?,
                own_helper: true,
            }),
            // COMPAT(2027-03-11): An older keeper says no format version.
            // Goes when supported upgrades, restores and rollbacks no longer need the old records.
            [Some("repair")] | [Some("repair"), Some("--format-version"), Some("0" | "1")] => {
                home(H::Repair)
            }
            [Some("repair"), ..] => {
                Err(Refusal::Plain("Use repair with --format-version 1.".into()))
            }
            [Some("box"), Some("wsl-startup"), Some(distro)] => home(H::WslStartup(distro)),
            [
                Some("box"),
                Some(verb @ ("read" | "adopt" | "change" | "personalities")),
            ] => home(H::Settings(match *verb {
                "read" => Settings::Read,
                "adopt" => Settings::Adopt,
                "change" => Settings::Change,
                _ => Settings::Personalities,
            })),
            [Some("box"), Some("key"), Some(name)] => home(H::Settings(Settings::Key(name))),
            [Some("route")] | [Some("box"), Some("route")] => home(H::Route(ssh::Command::Route {
                internal: false,
                internal_path: None,
            })),
            [Some("route"), Some("--internal"), path @ ..] if path.len() <= 1 => {
                home(H::Route(ssh::Command::Route {
                    internal: true,
                    internal_path: args.get(2).map(|path| path.to_string_lossy().into_owned()),
                }))
            }
            [Some("route-to")] => home(H::Route(ssh::Command::RouteTo)),
            _ => Err(Refusal::Plain(USAGE.into())),
        }
    }

    /// Whether this start runs while the release it came from is leased against removal.
    pub fn leases_release(&self) -> bool {
        matches!(
            self,
            Self::Hold(_) | Self::Mcp | Self::Bun(_) | Self::AtHome(AtHome::Serve { .. } | AtHome::Keep(_))
        )
    }
}

fn plain(error: impl std::fmt::Display) -> Refusal {
    Refusal::Plain(error.to_string())
}

#[cfg(target_os = "macos")]
fn install_media(args: &[OsString]) -> Result<Command<'_>, Refusal> {
    let (start, paths) = match args.split_last() {
        Some((last, paths)) if last == "--start" => (true, paths),
        _ => (false, args),
    };
    let [source, root, bundle] = paths else {
        return Err(Refusal::Plain(USAGE.into()));
    };
    Ok(Command::InstallMedia {
        source,
        root,
        bundle,
        start,
    })
}

fn rehome(args: &[OsString]) -> Result<Command<'_>, Refusal> {
    let invalid = || Refusal::Usage(REHOME_USAGE);
    let Some((root, options)) = args.split_first() else {
        return Err(invalid());
    };
    if std::path::Path::new(root).file_name() != Some(root.as_os_str()) {
        return Err(invalid());
    }
    let words: Vec<_> = options.iter().map(|word| word.to_str()).collect();
    let action = match words.as_slice() {
        [Some("--new"), Some("--check")] | [Some("--check"), Some("--new")] => Rehome::NewCheck,
        [Some("--status")] => Rehome::Status,
        #[cfg(target_os = "macos")]
        [Some("--sign-ins")] => Rehome::SignIns,
        #[cfg(target_os = "macos")]
        [Some("--resume")] => Rehome::Resume,
        #[cfg(target_os = "macos")]
        [Some("--back")] => Rehome::Back,
        #[cfg(target_os = "macos")]
        [Some("--settle")] => Rehome::Settle,
        #[cfg(target_os = "macos")]
        [Some("--new"), ..] => {
            let mut words = options[1..].iter();
            let (mut release, mut keeps_awake) = (None, None);
            while let Some(word) = words.next() {
                match word.to_str() {
                    Some("--release") if release.is_none() => {
                        release = Some(PathBuf::from(words.next().ok_or_else(invalid)?));
                    }
                    Some("--keeps-awake") if keeps_awake.is_none() => {
                        keeps_awake = Some(match words.next().and_then(|value| value.to_str()) {
                            Some("on") => true,
                            Some("off") => false,
                            _ => return Err(invalid()),
                        });
                    }
                    _ => return Err(invalid()),
                }
            }
            Rehome::New {
                release,
                keeps_awake,
            }
        }
        _ => {
            let mut words = options.iter();
            let mut run = false;
            let (mut app, mut release, mut engine) = (None, None, None);
            while let Some(word) = words.next() {
                let slot = match word.to_str() {
                    Some("--run") if !run => {
                        run = true;
                        continue;
                    }
                    Some("--app") if app.is_none() => &mut app,
                    Some("--release") if release.is_none() => &mut release,
                    Some("--engine") if engine.is_none() => &mut engine,
                    _ => return Err(invalid()),
                };
                *slot = words
                    .next()
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute());
                if slot.is_none() {
                    return Err(invalid());
                }
            }
            let (true, Some(app), Some(release), Some(engine)) = (run, app, release, engine) else {
                return Err(invalid());
            };
            Rehome::Run {
                app,
                release,
                engine,
            }
        }
    };
    Ok(Command::Rehome { root, action })
}

/// Whether it's a folder's name alone: a home's, in the account's home folder.
fn one_name(name: &str) -> bool {
    std::path::Path::new(name).file_name() == Some(std::ffi::OsStr::new(name))
}

fn install_status(args: &[OsString]) -> Result<Command<'_>, Refusal> {
    let invalid = || Refusal::Usage(INSTALL_STATUS_USAGE);
    let mut words = args.iter().filter(|word| *word != "--status");
    let (mut root, mut app, mut media) = (None, None, None);
    while let Some(word) = words.next() {
        let slot = match word.to_str() {
            Some("--root") if root.is_none() => &mut root,
            Some("--app") if app.is_none() => &mut app,
            Some("--media") if media.is_none() => &mut media,
            _ => return Err(invalid()),
        };
        *slot = Some(words.next().ok_or_else(invalid)?);
    }
    let Some(root) = root.filter(|root| {
        let name = std::path::Path::new(root);
        name.file_name() == Some(name.as_os_str())
    }) else {
        return Err(invalid());
    };
    Ok(Command::InstallStatus { root, app, media })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<String, Refusal> {
        let args: Vec<OsString> = line.split_whitespace().map(Into::into).collect();
        Command::parse(&args).map(|command| format!("{command:?}"))
    }

    #[test]
    fn every_starters_shape_is_a_command() {
        for (line, expected) in [
            (
                "serve",
                "AtHome(Serve { helper: false, supervised: false })",
            ),
            (
                "serve --resident",
                "AtHome(Serve { helper: true, supervised: false })",
            ),
            ("keep", "AtHome(Keep(Run))"),
            ("keep handover", "AtHome(Keep(Handover))"),
            ("keep probe", "AtHome(Keep(Probe))"),
            ("keep updates", "AtHome(Keep(Updates))"),
            ("keep pause", "AtHome(Keep(Pause))"),
            ("keep off", "AtHome(Keep(Off))"),
            ("hold --a b", r#"Hold(["--a", "b"])"#),
            ("mcp", "Mcp"),
            ("install --join", "AtHome(Join)"),
            ("ssh-enroll Studio", r#"AtHome(SshEnroll("Studio"))"#),
            ("box seed", "AtHome(Seed)"),
            ("wipe-member", "AtHome(WipeMember)"),
            ("remove-kuvo", "AtHome(RemoveKuvo)"),
            ("uninstall", "AtHome(Uninstall { check: false })"),
            ("uninstall --check", "AtHome(Uninstall { check: true })"),
            (
                "installer-recovery issue",
                "AtHome(Recovery { apply: false })",
            ),
            (
                "installer-recovery apply",
                "AtHome(Recovery { apply: true })",
            ),
            (
                "resident-info 42",
                "AtHome(ResidentInfo { pid: 42, own_helper: false })",
            ),
            (
                "resident-info 42 --own-helper",
                "AtHome(ResidentInfo { pid: 42, own_helper: true })",
            ),
            ("repair", "AtHome(Repair)"),
            ("repair --format-version 1", "AtHome(Repair)"),
            ("box wsl-startup Ubuntu", r#"AtHome(WslStartup("Ubuntu"))"#),
            ("box read", "AtHome(Settings(Read))"),
            (
                "box key OPENAI_API_KEY",
                r#"AtHome(Settings(Key("OPENAI_API_KEY")))"#,
            ),
            ("backup-identity", "AtHome(BackupIdentity)"),
            (
                "route",
                "AtHome(Route(Route { internal: false, internal_path: None }))",
            ),
            (
                "box route",
                "AtHome(Route(Route { internal: false, internal_path: None }))",
            ),
            (
                "route --internal /kuvo/x",
                r#"AtHome(Route(Route { internal: true, internal_path: Some("/kuvo/x") }))"#,
            ),
            ("route-to", "AtHome(Route(RouteTo))"),
            (
                "update --phase prepare",
                r#"Update(["--phase", "prepare"])"#,
            ),
            ("box labels restore f", r#"Labels(["restore", "f"])"#),
            ("wake add +2h Look", r#"Wake(["add", "+2h", "Look"])"#),
            ("selftest", "Selftest"),
            ("selftest --engine 1.2.3", "Selftest"),
            ("here", "Here { root: None }"),
            (
                "rehome .kuvo-code --status",
                r#"Rehome { root: ".kuvo-code", action: Status }"#,
            ),
            (
                "rehome .kuvo-code --check --new",
                r#"Rehome { root: ".kuvo-code", action: NewCheck }"#,
            ),
            (
                "install --status --root .kuvo-code",
                r#"InstallStatus { root: ".kuvo-code", app: None, media: None }"#,
            ),
            #[cfg(unix)]
            ("restart .kuvo-code", r#"Restart { root: ".kuvo-code" }"#),
            #[cfg(windows)]
            ("install-windows restart release .kuvo-code", r#"Restart { root: ".kuvo-code" }"#),
        ] {
            assert_eq!(parsed(line), Ok(expected.to_owned()), "{line}");
        }
        assert!(parsed("keep select versions/0.8.0-0123456789ab/bin").is_ok());
        assert!(matches!(
            parsed("keep select 0.8.0"),
            Err(Refusal::Plain(_))
        ));
        assert!(parsed("rehome .kuvo-code --run --app /a --release /r --engine /e").is_ok());
    }

    #[test]
    fn anything_else_is_one_plain_refusal() {
        for line in [
            "",
            "serve --nope",
            "keep later",
            "mcp extra",
            "route --other",
            "box",
            "restart",
            "restart a/b",
        ] {
            assert_eq!(parsed(line), Err(Refusal::Plain(USAGE.into())), "{line}");
        }
        assert_eq!(
            parsed("repair --format-version 2"),
            Err(Refusal::Plain("Use repair with --format-version 1.".into()))
        );
        assert!(matches!(parsed("resident-info me"), Err(Refusal::Plain(_))));
    }

    #[test]
    fn typed_commands_keep_their_usage_lines() {
        for (line, usage) in [
            ("uninstall --now", UNINSTALL_USAGE),
            ("rehome a/b --status", REHOME_USAGE),
            ("rehome .kuvo-code --run --app relative", REHOME_USAGE),
            ("install --status --root a/b", INSTALL_STATUS_USAGE),
            ("install --status", INSTALL_STATUS_USAGE),
            ("here a b", HERE_USAGE),
        ] {
            assert_eq!(parsed(line), Err(Refusal::Usage(usage)), "{line}");
        }
    }
}
