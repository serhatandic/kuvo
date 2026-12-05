use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use kuvo_os::{
    platform::{Account, Environment, Executable, Platform, login_environment, which},
    process::{Spawn, Stdio},
};
use kuvo_store::{files, locks::OwnedLock};
use sha2::{Digest, Sha256};

use super::address::Address;

const BASE: &[&str] = &[
    "BatchMode=yes",
    "RemoteCommand=none",
    "RequestTTY=no",
    "ConnectTimeout=15",
    "ServerAliveInterval=15",
    "ServerAliveCountMax=3",
    "ClearAllForwardings=yes",
    "ForwardAgent=no",
    "ForwardX11=no",
    "UpdateHostKeys=no",
    "ControlMaster=no",
    "ControlPath=none",
];

#[derive(Clone)]
pub(super) struct Connection {
    program: Executable,
    env: Environment,
    account: PathBuf,
    system_account: bool,
    home: PathBuf,
    address: Address,
}

pub(super) struct Ran {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub refused_input: Option<String>,
    private_known_hosts_command: bool,
}

pub(super) struct SeedTransfer {
    pub settings: Vec<u8>,
    pub sign_ins: Vec<u8>,
    /// Each step the copy says it starts, then its ready for the sign-ins, which go only if this
    /// lets them.
    pub progress: Box<dyn FnMut(SeedProgress) -> Result<(), String> + Send>,
}

/// What the copy on the other computer says before it takes the sign-ins.
#[derive(Clone, Copy)]
pub(super) enum SeedProgress {
    /// It starts this step of the add.
    Step(&'static str),
    /// It's ready for the sign-ins.
    Ready,
}

pub(super) enum Input {
    Bytes(Vec<u8>),
    Seed(SeedTransfer),
}

impl Input {
    pub fn prepend(&mut self, mut prefix: Vec<u8>) {
        let first = match self {
            Self::Bytes(bytes) => bytes,
            Self::Seed(seed) => &mut seed.settings,
        };
        prefix.append(first);
        *first = prefix;
    }
}

#[derive(Clone)]
pub(super) struct HostKey {
    pub kind: String,
    pub fingerprint: String,
    line: String,
}

pub(super) struct ChangedKey {
    line: usize,
    previous: String,
}

impl Connection {
    pub(super) fn open(home: PathBuf, address: Address) -> io::Result<Self> {
        let platform = Platform::current();
        let account = Account::current()?;
        let mut env: Environment = std::env::vars_os()
            .filter(|(name, _)| !name.as_encoded_bytes().starts_with(b"="))
            .collect();
        let account_home = account.home_folder(platform, &env)?;
        let test = env
            .get(OsStr::new("KUVO_TEST_SSH"))
            .map(PathBuf::from)
            .filter(|path| {
                path.is_absolute()
                    && home != account.home.join(".kuvo-code")
                    && account_home != account.home
            });
        let program = if let Some(path) = test {
            Executable::Native(path)
        } else if platform == Platform::Mac {
            Executable::Native("/usr/bin/ssh".into())
        } else {
            which(OsStr::new("ssh"), &env, &[])
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "OpenSSH is unavailable"))?
        };
        if !env.contains_key(OsStr::new("SSH_AUTH_SOCK"))
            && account_home == account.home
            && let Ok(Some(login)) = login_environment(
                &account,
                &env,
                Duration::from_secs(2),
                Duration::from_secs(2),
            )
            && let Some(agent) = login.get(OsStr::new("SSH_AUTH_SOCK"))
        {
            env.insert("SSH_AUTH_SOCK".into(), agent.clone());
        }
        Ok(Self {
            program,
            env,
            system_account: account_home == account.home,
            account: account_home,
            home,
            address,
        })
    }

    pub(super) fn known(&self) -> PathBuf {
        self.home.join("ssh/known_hosts")
    }

    pub(super) fn probe_keys(&self, stop: &AtomicBool) -> io::Result<Vec<HostKey>> {
        let folder = self.home.join("run/ssh-scan");
        files::create_private_dirs(&folder)?;
        let file = folder.join(kuvo_wire::keys::encode(
            &crate::random::<9>().map_err(io::Error::other)?,
        ));
        let _ = self.call(
            [
                "StrictHostKeyChecking=accept-new".into(),
                format!("UserKnownHostsFile={}", quote(&file)),
                format!("GlobalKnownHostsFile={}", null_file()),
                "HashKnownHosts=no".into(),
                "CheckHostIP=no".into(),
                "PubkeyAuthentication=no".into(),
                "PasswordAuthentication=no".into(),
                "KbdInteractiveAuthentication=no".into(),
                "GSSAPIAuthentication=no".into(),
                "HostbasedAuthentication=no".into(),
                "IdentityAgent=none".into(),
            ],
            "true",
            Input::Bytes(Vec::new()),
            Duration::from_secs(60),
            stop,
        );
        let text = fs::read_to_string(&file).unwrap_or_default();
        let _ = files::remove_file_synced(&file);
        let _ = fs::remove_dir(&folder);
        Ok(text.lines().filter_map(host_key).take(8).collect())
    }

    pub(super) fn changed_key(&self, ran: &Ran) -> Option<ChangedKey> {
        let place = ran.stderr.lines().find_map(|line| {
            let (_, place) = line.strip_prefix("Offending ")?.split_once("key in ")?;
            Some(place)
        })?;
        let (file, line) = place.rsplit_once(':')?;
        // OpenSSH names output from KnownHostsCommand after the lookup that produced it.
        // Only our own command may identify a line in our file, never a user's command.
        if Path::new(file) != self.known()
            && !(ran.private_known_hosts_command && file == "KnownHostsCommand-HOSTNAME")
        {
            return None;
        }
        let line = line.trim_end().parse::<usize>().ok()?.checked_sub(1)?;
        let previous = fs::read_to_string(self.known())
            .ok()?
            .lines()
            .nth(line)?
            .to_owned();
        Some(ChangedKey { line, previous })
    }

    pub(super) fn trust(&self, keys: &[HostKey], changed: Option<&ChangedKey>) -> io::Result<()> {
        let path = self.known();
        let _lock = OwnedLock::acquire(
            &self.home.join("ssh/.known_hosts.lock"),
            Duration::from_secs(3),
        )?;
        let kept = fs::read_to_string(&path).or_else(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Ok(String::new())
            } else {
                Err(error)
            }
        })?;
        if let Some(changed) = changed
            && kept.lines().nth(changed.line) != Some(changed.previous.as_str())
        {
            return Err(io::Error::other(
                "The known host key changed while awaiting confirmation.",
            ));
        }
        let mut lines: Vec<_> = kept
            .lines()
            .map(str::trim)
            .enumerate()
            .filter_map(|(index, text)| {
                let same_host = || {
                    keys.iter().any(|key| {
                        key.line.split_ascii_whitespace().next()
                            == text.split_ascii_whitespace().next()
                    })
                };
                (!text.is_empty()
                    && !changed.is_some_and(|changed| changed.line == index || same_host()))
                .then_some(text)
            })
            .collect();
        for key in keys {
            if !lines.contains(&key.line.as_str()) {
                lines.push(&key.line);
            }
        }
        files::write_atomic(&path, format!("{}\n", lines.join("\n")).as_bytes())
    }

    pub(super) fn run(
        &self,
        command: &str,
        input: Vec<u8>,
        limit: Duration,
        stop: &AtomicBool,
    ) -> io::Result<Ran> {
        self.run_input(command, Input::Bytes(input), limit, stop)
    }

    pub(super) fn run_input(
        &self,
        command: &str,
        input: Input,
        limit: Duration,
        stop: &AtomicBool,
    ) -> io::Result<Ran> {
        let (mut spawn, private_known_hosts_command) =
            self.trusted_command(self.program.clone(), stop)?;
        spawn
            .args
            .extend(["--".into(), self.address.as_str().into(), command.into()]);
        let mut ran = execute(spawn, input, limit, stop)?;
        ran.private_known_hosts_command = private_known_hosts_command;
        Ok(ran)
    }

    /// Ask OpenSSH itself which host-specific config applies (including Include, Match and aliases).
    /// Its `-G` output loses quoting around filenames, so do not reconstruct a custom list from it:
    /// leave both the configured files untouched and add our confirmed keys via its separate input.
    fn trusted_command(&self, program: Executable, stop: &AtomicBool) -> io::Result<(Spawn, bool)> {
        let config = self.account.join(".ssh/config");
        if self.system_account || config.is_file() {
            let mut probe = self.command(self.program.clone(), []);
            probe
                .args
                .extend(["-G".into(), "--".into(), self.address.as_str().into()]);
            let effective = execute(
                probe,
                Input::Bytes(Vec::new()),
                Duration::from_secs(10),
                stop,
            )?;
            if !effective.status.success() {
                return Err(io::Error::other("Could not read the SSH configuration."));
            }
            let output = String::from_utf8_lossy(&effective.stdout);
            let setting = |name: &str| {
                output.lines().find_map(|line| {
                    let (key, value) = line.split_once(' ')?;
                    key.eq_ignore_ascii_case(name).then_some(value)
                })
            };
            if let Some(hosts) = setting("userknownhostsfile") {
                let default = |home: &Path| {
                    format!(
                        "{} {}",
                        home.join(".ssh/known_hosts").display(),
                        home.join(".ssh/known_hosts2").display()
                    )
                };
                let is_default = hosts == default(&self.account)
                    || hosts == default(&Account::current()?.home)
                    || hosts == "~/.ssh/known_hosts ~/.ssh/known_hosts2";
                if !is_default {
                    let mut options = vec!["StrictHostKeyChecking=yes".into()];
                    let user_command = setting("knownhostscommand")
                        .filter(|command| !command.eq_ignore_ascii_case("none") && !command.is_empty());
                    let own_command = self.known().is_file();
                    if own_command {
                        let mut command = format!(
                            "KnownHostsCommand={} ssh-known-hosts",
                            quote(&std::env::current_exe()?)
                        );
                        if let Some(user_command) = user_command {
                            // OpenSSH parses and expands the original arguments itself.
                            // Keep its command after our reader's mode, not in a shell.
                            command.push(' ');
                            command.push_str(user_command);
                        }
                        options.push(command);
                    }
                    let mut spawn = self.command(program, options);
                    if own_command {
                        spawn
                            .env
                            .insert("KUVO_HOME".into(), self.home.as_os_str().into());
                    }
                    return Ok((spawn, own_command));
                }
            }
        }
        Ok((self.command(program, self.default_trusted_options()), false))
    }

    fn default_trusted_options(&self) -> [String; 2] {
        let ssh = self.account.join(".ssh");
        let hosts = [
            ssh.join("known_hosts"),
            ssh.join("known_hosts2"),
            self.known(),
        ];
        let hosts = hosts
            .iter()
            .map(|path| quote(path))
            .collect::<Vec<_>>()
            .join(" ");
        [
            "StrictHostKeyChecking=yes".into(),
            format!("UserKnownHostsFile={hosts}"),
        ]
    }

    pub(super) fn copy(
        &self,
        source: &Path,
        remote: &str,
        limit: Duration,
        stop: &AtomicBool,
    ) -> io::Result<Ran> {
        let program = if Platform::current() == Platform::Mac {
            Executable::Native("/usr/bin/scp".into())
        } else {
            which(OsStr::new("scp"), &self.env, &[]).ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "OpenSSH scp is unavailable")
            })?
        };
        let name = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let (mut spawn, _) = self.trusted_command(program, stop)?;
        spawn.cwd = source.parent().map(Path::to_owned);
        spawn.args.push("-s".into());
        // The same OpenSSH program the add connects with.
        if let Executable::Native(ssh) = &self.program {
            spawn.args.extend(["-S".into(), ssh.into()]);
        }
        spawn.args.extend([
            "--".into(),
            Path::new(".").join(name).into_os_string(),
            format!("{}:{remote}", self.address.as_str()).into(),
        ]);
        execute(spawn, Input::Bytes(Vec::new()), limit, stop)
    }

    fn call(
        &self,
        options: impl IntoIterator<Item = String>,
        command: &str,
        input: Input,
        limit: Duration,
        stop: &AtomicBool,
    ) -> io::Result<Ran> {
        let mut spawn = self.command(self.program.clone(), options);
        spawn
            .args
            .extend(["--".into(), self.address.as_str().into(), command.into()]);
        execute(spawn, input, limit, stop)
    }

    fn command(&self, program: Executable, options: impl IntoIterator<Item = String>) -> Spawn {
        let mut spawn = Spawn::new(program.path(), self.env.clone());
        spawn.executable = program;
        let config = self.account.join(".ssh/config");
        if !self.system_account && config.is_file() {
            spawn.args.extend(["-F".into(), config.into_os_string()]);
        }
        for option in BASE.iter().map(|value| value.to_string()).chain(options) {
            spawn.args.extend(["-o".into(), OsString::from(option)]);
        }
        spawn
    }
}

fn execute(mut spawn: Spawn, input: Input, limit: Duration, stop: &AtomicBool) -> io::Result<Ran> {
    if stop.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    spawn.stdin = Stdio::Pipe;
    spawn.stdout = Stdio::Pipe;
    spawn.stderr = Stdio::Pipe;
    let mut child = spawn.spawn()?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    std::thread::scope(move |scope| {
        let out = scope.spawn(move || match input {
            Input::Bytes(input) => std::thread::scope(|pipes| {
                pipes.spawn(move || {
                    if let Some(mut stdin) = stdin {
                        let _ = stdin.write_all(&input);
                    }
                });
                read(stdout).map(|bytes| (bytes, None))
            }),
            Input::Seed(seed) => exchange_seed(stdin, stdout, seed),
        });
        let err = scope.spawn(move || read(stderr));
        let deadline = Instant::now() + limit;
        let status = loop {
            if child.has_exited()? {
                break child.wait()?;
            }
            if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                child.stop(Duration::from_millis(500), |_| {})?;
                return Err(if stop.load(Ordering::Acquire) {
                    io::ErrorKind::Interrupted
                } else {
                    io::ErrorKind::TimedOut
                }
                .into());
            }
            std::thread::sleep(Duration::from_millis(40));
        };
        let (stdout, refused_input) = out
            .join()
            .map_err(|_| io::Error::other("SSH output worker stopped"))??;
        let stderr = err
            .join()
            .map_err(|_| io::Error::other("SSH error worker stopped"))??;
        Ok(Ran {
            status,
            stdout,
            stderr: String::from_utf8_lossy(&stderr).into(),
            refused_input,
            private_known_hosts_command: false,
        })
    })
}

fn exchange_seed(
    stdin: Option<impl Write>,
    stdout: Option<impl Read>,
    seed: SeedTransfer,
) -> io::Result<(Vec<u8>, Option<String>)> {
    let mut stdin = stdin.ok_or_else(|| io::Error::other("SSH input did not open."))?;
    let mut stdout =
        BufReader::new(stdout.ok_or_else(|| io::Error::other("SSH output did not open."))?);
    // A remote worker can refuse early and close stdin. Still read its exit and reply.
    let sent = stdin
        .write_all(&seed.settings)
        .and_then(|_| stdin.write_all(b"\n"))
        .is_ok();
    let mut first = Vec::new();
    let mut refused = None;
    if sent {
        let mut progress = seed.progress;
        // (Its steps, then ready: a few lines, each named. Anything else is its reply.)
        for _ in 0..8 {
            stdout.by_ref().take(16_384).read_until(b'\n', &mut first)?;
            let said = match first.as_slice() {
                b"{\"ready\":true}\n" => SeedProgress::Ready,
                b"{\"step\":\"engine\"}\n" => SeedProgress::Step("engine"),
                b"{\"step\":\"starting\"}\n" => SeedProgress::Step("starting"),
                b"{\"step\":\"seeding\"}\n" => SeedProgress::Step("seeding"),
                _ => break,
            };
            first.clear();
            let ready = matches!(said, SeedProgress::Ready);
            match progress(said) {
                Ok(()) if ready => {
                    let _ = stdin
                        .write_all(&seed.sign_ins)
                        .and_then(|_| stdin.write_all(b"\n"));
                    break;
                }
                Ok(()) => {}
                Err(error) => {
                    refused = Some(error);
                    break;
                }
            }
        }
    }
    drop(stdin);
    first.extend(read(Some(stdout))?);
    Ok((first, refused))
}

pub(super) fn sh(script: &str) -> String {
    format!(
        "exec sh -c 'kuvo_script=$(printf %s {} | base64 -d) || exit 127; eval \"$kuvo_script\"'",
        STANDARD.encode(script)
    )
}

fn quote(path: &Path) -> String {
    format!(
        "\"{}\"",
        path.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    )
}

fn null_file() -> &'static str {
    kuvo_os::platform::NULL_DEVICE
}

fn host_key(line: &str) -> Option<HostKey> {
    let mut parts = line.split_ascii_whitespace();
    let host = parts.next()?;
    let kind = parts.next()?;
    let blob = parts.next()?;
    if host.starts_with(['@', '#'])
        || host.contains(['\r', '\n'])
        || !kind
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-@._".contains(&b))
    {
        return None;
    }
    let decoded = STANDARD.decode(blob).ok()?;
    let kind_text = match kind {
        "ssh-ed25519" => "ED25519",
        "ssh-rsa" => "RSA",
        "ssh-dss" => "DSA",
        other if other.starts_with("ecdsa-") => "ECDSA",
        other => other,
    };
    Some(HostKey {
        kind: kind_text.into(),
        fingerprint: format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(decoded))),
        line: format!("{host} {kind} {blob}"),
    })
}

fn read(pipe: Option<impl Read>) -> io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    if let Some(mut pipe) = pipe {
        let mut buffer = [0u8; 8192];
        loop {
            let len = pipe.read(&mut buffer)?;
            if len == 0 {
                break;
            }
            let room = (4_000_000usize).saturating_sub(kept.len()).min(len);
            kept.extend_from_slice(&buffer[..room]);
        }
    }
    Ok(kept)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn saved_ssh_hosts_use_the_users_config_and_keep_kuvos_confirmed_keys() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let account = root.join("account");
        let home = root.join("kuvo");
        let ssh = account.join(".ssh");
        fs::create_dir_all(&ssh).unwrap();
        fs::create_dir_all(home.join("ssh")).unwrap();
        fs::write(ssh.join("my host keys"), "custom ssh-ed25519 fixture\n").unwrap();
        fs::write(ssh.join("global host keys"), "global ssh-ed25519 fixture\n").unwrap();
        fs::write(
            home.join("ssh/known_hosts"),
            "private ssh-ed25519 fixture\n",
        )
        .unwrap();
        fs::write(
            ssh.join("config"),
            format!(
                "Host *\n  UserKnownHostsFile {}\n  GlobalKnownHostsFile {}\n",
                quote(&ssh.join("my host keys")),
                quote(&ssh.join("global host keys")),
            ),
        )
        .unwrap();
        let program = root.join("ssh-fixture");
        fs::write(&program, r#"#!/bin/sh
strict=; config=; given=; command=; override=no
while [ $# -gt 0 ]; do
  case "$1" in
    -G) config=yes; shift ;;
    -F) given=$2; shift 2 ;;
    -o)
      case "$2" in
        StrictHostKeyChecking=*) strict=${2#*=} ;;
        UserKnownHostsFile=*|GlobalKnownHostsFile=*) override=yes ;;
        KnownHostsCommand=*) command=${2#*=} ;;
      esac
      shift 2 ;;
    --) shift; break ;;
    *) shift ;;
  esac
done
[ "$given" = "$HOME/.ssh/config" ] || exit 255
if [ "$config" = yes ]; then
  printf 'userknownhostsfile %s/my host keys\nglobalknownhostsfile %s/global host keys\n' "$HOME/.ssh" "$HOME/.ssh"
  if [ "$1" = combined ]; then printf 'knownhostscommand /usr/bin/printf "configured key"\n'; fi
  exit 0
fi
[ "$strict" = yes ] && [ "$override" = no ] || exit 255
case "$1" in
  custom) grep -qxF 'custom ssh-ed25519 fixture' "$HOME/.ssh/my host keys" ;;
  global) grep -qxF 'global ssh-ed25519 fixture' "$HOME/.ssh/global host keys" ;;
  private)
    case "$command" in *' ssh-known-hosts') ;; *) exit 255 ;; esac
    grep -qxF 'private ssh-ed25519 fixture' "$KUVO_HOME/ssh/known_hosts" ;;
  combined)
    case "$command" in *' ssh-known-hosts /usr/bin/printf "configured key"') ;; *) exit 255 ;; esac
    grep -qxF 'private ssh-ed25519 fixture' "$KUVO_HOME/ssh/known_hosts" ;;
  *) exit 255 ;;
esac
"#).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        for destination in ["custom", "global", "private", "combined", "unknown"] {
            let connection = Connection {
                program: Executable::Native(program.clone()),
                env: [
                    ("HOME".into(), account.as_os_str().into()),
                    ("PATH".into(), "/usr/bin:/bin".into()),
                ]
                .into_iter()
                .collect(),
                account: account.clone(),
                system_account: false,
                home: home.clone(),
                address: Address::read(destination).unwrap(),
            };
            let ran = connection
                .run(
                    "true",
                    Vec::new(),
                    Duration::from_secs(5),
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert_eq!(
                ran.status.success(),
                destination != "unknown",
                "{destination}"
            );
        }
        assert_eq!(
            fs::read_to_string(ssh.join("my host keys")).unwrap(),
            "custom ssh-ed25519 fixture\n"
        );
        assert_eq!(
            fs::read_to_string(ssh.join("global host keys")).unwrap(),
            "global ssh-ed25519 fixture\n"
        );
    }
}
