use std::{
    ffi::{OsStr, OsString},
    io::{self, Read},
    path::{Path, PathBuf},
    process::ExitStatus,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use kuvo_os::{
    platform::{Account, Environment, Executable, Platform, login_environment, which},
    process::{Spawn, Stdio},
};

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

    fn known(&self) -> PathBuf {
        self.home.join("ssh/known_hosts")
    }

    pub(super) fn run(
        &self,
        command: &str,
        input: impl Read + Send,
        limit: Duration,
    ) -> io::Result<Ran> {
        let mut spawn = self.trusted_command()?;
        spawn
            .args
            .extend(["--".into(), self.address.as_str().into(), command.into()]);
        execute(spawn, input, limit)
    }

    /// Ask OpenSSH itself which host-specific config applies (including Include, Match and aliases).
    /// Its `-G` output loses quoting around filenames, so do not reconstruct a custom list from it:
    /// leave both the configured files untouched and add our confirmed keys via its separate input.
    fn trusted_command(&self) -> io::Result<Spawn> {
        let config = self.account.join(".ssh/config");
        if self.system_account || config.is_file() {
            let mut probe = self.command([]);
            probe
                .args
                .extend(["-G".into(), "--".into(), self.address.as_str().into()]);
            let effective = execute(probe, io::empty(), Duration::from_secs(10))?;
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
                    let mut spawn = self.command(options);
                    if own_command {
                        spawn
                            .env
                            .insert("KUVO_HOME".into(), self.home.as_os_str().into());
                    }
                    return Ok(spawn);
                }
            }
        }
        Ok(self.command(self.default_trusted_options()))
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

    fn command(&self, options: impl IntoIterator<Item = String>) -> Spawn {
        let mut spawn = Spawn::new(self.program.path(), self.env.clone());
        spawn.executable = self.program.clone();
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

fn execute(mut spawn: Spawn, mut input: impl Read + Send, limit: Duration) -> io::Result<Ran> {
    spawn.stdin = Stdio::Pipe;
    spawn.stdout = Stdio::Pipe;
    spawn.stderr = Stdio::Pipe;
    let mut child = spawn.spawn()?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    std::thread::scope(move |scope| {
        scope.spawn(move || {
            if let Some(mut stdin) = stdin {
                let _ = io::copy(&mut input, &mut stdin);
            }
        });
        let out = scope.spawn(move || read(stdout));
        let err = scope.spawn(move || read(stderr));
        let deadline = Instant::now() + limit;
        let status = loop {
            if child.has_exited()? {
                break child.wait()?;
            }
            if Instant::now() >= deadline {
                child.stop(Duration::from_millis(500), |_| {})?;
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(40));
        };
        let stdout = out
            .join()
            .map_err(|_| io::Error::other("SSH output worker stopped"))??;
        let stderr = err
            .join()
            .map_err(|_| io::Error::other("SSH error worker stopped"))??;
        Ok(Ran {
            status,
            stdout,
            stderr: String::from_utf8_lossy(&stderr).into(),
        })
    })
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
    use std::{fs, os::unix::fs::PermissionsExt};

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
                    io::empty(),
                    Duration::from_secs(5),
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
