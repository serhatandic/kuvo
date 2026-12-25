//! `opencode`, as an agent Kuvo runs types it in its shell.
//!
//! Most of OpenCode's commands start its background service, and that service takes up every
//! conversation its database has under way, also the ones Kuvo's own server is running: both then
//! run the same conversation, and a command can run twice. So the agents' PATH starts with a folder
//! that has an `opencode` of Kuvo's. It becomes the person's own OpenCode with the same words and
//! `--standalone`, OpenCode's own way to give one command a server of its own. That server uses the
//! same database (the person's sign-ins and settings) and takes up nothing.
//!
//! It also starts with the person's folders and without Kuvo's names, which an agent's shell has. (What
//! Kuvo gives its own server alone never gets to a shell: `withheld`.)
//!
//! Only agents get that folder. Kuvo's own server, its updates and a person's terminal don't.

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};

use kuvo_os::platform::{Environment, Platform, env_value, join_path, which};

/// The word `kuvo-box` is started with for it.
pub const COMMAND: &str = "agents-opencode";

const PLACE: &str = "run/agents/commands";

/// Said instead of starting the service (`service start`, `pair`).
const NOT_STARTED: &str = "opencode: not run. OpenCode's background service would also take up the conversations Kuvo is running now, and their commands could run twice. Other opencode commands work: each has a server of its own.";

pub(crate) fn folder(home: &Path) -> PathBuf {
    home.join(PLACE)
}

fn is_folder(path: &Path) -> bool {
    path.ends_with(PLACE)
}

/// Puts the command in its folder, or takes it away where there's no OpenCode (an agent that looks
/// for one is to find none).
pub(crate) fn keep(home: &Path, installed: bool) -> io::Result<()> {
    let folder = folder(home);
    let own = home.join("bin/kuvo-box");
    // (`bin` is always the version in use, but on Windows, where it's the one Kuvo was set up with.
    // A box run from elsewhere, as a developer's, is itself.)
    let own = if !cfg!(windows) && own.is_file() { own } else { std::env::current_exe()? };
    for (name, text) in scripts(&own) {
        let file = folder.join(name);
        if !installed {
            match fs::remove_file(&file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => continue,
            }
        }
        if fs::read(&file).is_ok_and(|kept| kept == text.as_bytes()) {
            continue;
        }
        kuvo_store::files::create_private_dirs(&folder)?;
        let mut made = tempfile::NamedTempFile::new_in(&folder)?;
        made.write_all(text.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            made.as_file().set_permissions(fs::Permissions::from_mode(0o700))?;
        }
        // (Closed before it gets its name: Linux doesn't run a file that's open for writing.)
        made.into_temp_path().persist(&file).map_err(|error| error.error)?;
    }
    Ok(())
}

const WAKE: &str = "kuvo-wake";
/// One that was replaced while it ran starts with this until it's gone.
const REPLACED: &str = ".replaced-";

/// `kuvo-wake` for the agents on Windows, where `bin` isn't the version in use: this program itself
/// under that name, so that no shell there reads its words a second time, as cmd does for a script.
pub(crate) fn keep_wake(home: &Path) -> io::Result<()> {
    let folder = folder(home);
    kuvo_store::files::create_private_dirs(&folder)?;
    let own = std::env::current_exe()?;
    let wake = format!("{WAKE}{}", std::env::consts::EXE_SUFFIX);
    for (from, name) in [(own.with_file_name("libunwind.dll"), "libunwind.dll"), (own, wake.as_str())] {
        let to = folder.join(name);
        let stamp = |file: &Path| fs::metadata(file).and_then(|file| Ok((file.len(), file.modified()?))).ok();
        // (A program that needs no such library has none beside it.)
        if stamp(&from).is_none_or(|own| stamp(&to) == Some(own)) {
            continue;
        }
        // A program that runs can be renamed, not replaced or deleted (nor can another link to it): the
        // one there goes aside first, and the link is made in its place.
        let aside = folder.join(format!("{REPLACED}{}-{name}", kuvo_store::now_ms()));
        match kuvo_store::files::replace_synced(&to, &aside) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        // (Copied where the home is on a disk that has no links.)
        let put = fs::hard_link(&from, &to).or_else(|_| {
            let fresh = folder.join(format!(".new-{name}"));
            fs::copy(&from, &fresh)?;
            kuvo_store::files::replace_synced(&fresh, &to)
        });
        if let Err(error) = put {
            let _ = kuvo_store::files::replace_synced(&aside, &to);
            return Err(error);
        }
    }
    for old in fs::read_dir(&folder)?.flatten().filter(|file| file.file_name().to_string_lossy().starts_with(REPLACED)) {
        let _ = fs::remove_file(old.path());
    }
    Ok(())
}

/// The home of the Kuvo whose `kuvo-wake` this process was started as (`keep_wake`).
pub fn started_as_wake() -> Option<PathBuf> {
    let own = std::env::current_exe().ok()?;
    let folder = own.parent().filter(|folder| is_folder(folder))?;
    (own.file_stem()? == WAKE).then(|| folder.ancestors().nth(3).map(Path::to_owned))?
}

fn scripts(own: &Path) -> Vec<(&'static str, String)> {
    let shown = own.to_string_lossy();
    let shown = if cfg!(windows) { shown.replace('\\', "/") } else { shown.into_owned() };
    let mut made = vec![("opencode", format!("#!/bin/sh\nexec {} {COMMAND} \"$@\"\n", quoted(&shown)))];
    if cfg!(windows) {
        // (Git Bash runs the one above, PowerShell and cmd this one.)
        let own = own.to_string_lossy().replace('%', "%%");
        made.push(("opencode.cmd", format!("@\"{own}\" {COMMAND} %*\r\n")));
    }
    made
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// `path` with the folder first.
pub(crate) fn first(home: &Path, path: &OsStr) -> OsString {
    let folder = folder(home);
    join_path(Platform::current(), [folder.as_os_str(), &without(path)])
}

/// `path` without any Kuvo's folder of these (a box can itself be started from an agent's shell).
pub(crate) fn without(path: &OsStr) -> OsString {
    if !std::env::split_paths(path).any(|folder| is_folder(&folder)) {
        return path.to_owned();
    }
    let kept: Vec<_> = std::env::split_paths(path).filter(|folder| !is_folder(folder)).collect();
    std::env::join_paths(kept).unwrap_or_else(|_| path.to_owned())
}

/// `source` for a login shell, whose profile may put OpenCode's own folder first again.
#[cfg(unix)]
pub(crate) fn ahead(home: &Path, shell: &OsStr, source: &str) -> String {
    let folder = folder(home);
    let known = Path::new(shell).file_name().and_then(OsStr::to_str)
        .is_some_and(|name| ["sh", "bash", "zsh", "dash", "ksh", "fish"].contains(&name));
    match folder.to_str() {
        Some(shown) if known && folder.join("opencode").is_file() => {
            format!("export PATH={}:\"$PATH\"; {source}", quoted(shown))
        }
        _ => source.to_owned(),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum How {
    /// It takes `--standalone`.
    Standalone,
    /// It needs no server, or names the one it's for.
    AsIs,
    /// All it does is start the service.
    NotRun,
}

/// How OpenCode is to run `args`. A command this doesn't know gets `--standalone`: at worst
/// OpenCode says it doesn't take it, and nothing is taken up.
fn how(args: &[OsString]) -> How {
    let mut words = Vec::new();
    let mut service = false;
    let mut args = args.iter().map(|arg| arg.to_string_lossy());
    while let Some(arg) = args.next() {
        let name = arg.split('=').next().unwrap_or_default();
        match name {
            "--" => break,
            "--server" | "--standalone" | "--no-standalone" => return How::AsIs,
            "--service" => service = true,
            // (Those before the command that have a value of their own.)
            "--log-level" | "--prompt" | "-p" | "--session" | "-s" if words.is_empty() => {
                if !arg.contains('=') {
                    args.next();
                }
            }
            _ if arg.starts_with('-') => {}
            _ => words.push(arg.into_owned()),
        }
    }
    let word = |at: usize| words.get(at).map(String::as_str);
    match (word(0), word(1)) {
        (Some("service"), Some("start" | "restart")) | (Some("pair"), _) => How::NotRun,
        (Some("serve"), _) if service => How::NotRun,
        (Some("mcp"), Some("list" | "auth" | "logout"))
        | (Some("plugin"), Some("list" | "check" | "update"))
        | (Some("debug"), Some("agents" | "config")) => How::Standalone,
        (Some("upgrade" | "update" | "uninstall" | "acp" | "service" | "serve" | "mcp" | "plugin" | "debug"), _) => How::AsIs,
        _ => How::Standalone,
    }
}

fn set(env: &mut Environment, name: &str, value: OsString) {
    env.retain(|key, _| !key.eq_ignore_ascii_case(name));
    env.insert(name.into(), value);
}

/// An agent's environment with only the person's own settings for OpenCode: what Kuvo's launcher put
/// aside (`KUVO_OWN_<name>`, empty where there was none) is back, and Kuvo's own is out.
fn persons(env: Environment, home: Option<&Path>) -> Environment {
    let mut kept = Environment::new();
    let mut own = Vec::new();
    for (name, value) in env {
        let word = name.to_string_lossy().to_ascii_uppercase();
        if word.starts_with("KUVO_OWN_") {
            own.push((name.to_string_lossy()["KUVO_OWN_".len()..].to_owned(), value));
            continue;
        }
        let kuvos = match word.as_str() {
            "OPENCODE_CLIENT" | "OPENCODE_SESSION_ID" => true,
            // (OpenCode's program is made with Bun, which these are for.)
            "BUN_BE_BUN" | "BUN_RUNTIME_TRANSPILER_CACHE_PATH" => true,
            "XDG_DATA_HOME" | "XDG_CONFIG_HOME" | "XDG_STATE_HOME" | "XDG_CACHE_HOME" | "NPM_CONFIG_CACHE" | "BUN_INSTALL" => {
                home.is_some_and(|home| Path::new(&value).starts_with(home))
            }
            _ => word.starts_with("KUVO_"),
        };
        if !kuvos {
            kept.insert(name, value);
        }
    }
    for (name, value) in own {
        // (A folder that isn't Kuvo's is what the person's profile set since.)
        if !value.is_empty() && !name.is_empty() && env_value(Platform::current(), &kept, &name).is_none() {
            set(&mut kept, &name, value);
        }
    }
    kept
}

/// `kuvo-box agents-opencode …`: the person's own OpenCode, in this process's place.
pub fn run(args: &[OsString]) -> ExitCode {
    let env: Environment = std::env::vars_os().collect();
    let platform = Platform::current();
    let path = env_value(platform, &env, "PATH").unwrap_or_default().to_owned();
    let home = std::env::split_paths(&path).find(|folder| is_folder(folder))
        .and_then(|folder| folder.ancestors().nth(3).map(Path::to_owned));
    let mut env = persons(env, home.as_deref());
    set(&mut env, "PATH", without(&path));
    // (Nor through a link to it that someone made elsewhere.)
    let own = |path: &Path| fs::canonicalize(path).is_ok_and(|real| real.parent().is_some_and(is_folder));
    let Some(program) = which(OsStr::new("opencode"), &env, &[]).filter(|found| !own(found.path())) else {
        eprintln!("opencode: command not found");
        return ExitCode::from(127);
    };
    let mut how = how(args);
    // (One older than Kuvo runs has no such service, and refuses words it doesn't know.)
    if how != How::AsIs && crate::program_updates::opencode_is_older(home.as_deref(), program.path()) {
        how = How::AsIs;
    }
    if how == How::NotRun {
        eprintln!("{NOT_STARTED}");
        return ExitCode::FAILURE;
    }
    // (The PATH stays as it was: what this OpenCode runs is the agent's too.)
    set(&mut env, "PATH", path);
    let mut command = std::process::Command::new(program.path());
    command.env_clear().envs(&env);
    if how == How::Standalone {
        command.arg("--standalone");
    }
    command.args(args);
    let error = become_it(command);
    match error {
        Ok(status) => status,
        Err(error) => {
            eprintln!("opencode: {error}");
            ExitCode::from(126)
        }
    }
}

#[cfg(unix)]
fn become_it(mut command: std::process::Command) -> io::Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    Err(command.exec())
}

#[cfg(windows)]
fn become_it(mut command: std::process::Command) -> io::Result<ExitCode> {
    // (Ctrl-C is for the program, which ends as it likes. This one waits for it.)
    kuvo_os::windows::leave_ctrl_c_to_children()?;
    let status = command.status()?;
    // An exit status is 32 bits here, more than an ExitCode has.
    std::process::exit(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    fn told(line: &str) -> How {
        how(&line.split_whitespace().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn a_command_that_needs_a_server_gets_one_of_its_own() {
        for line in ["", ".", "models", "run fix it", "run -m a/b fix it", "auth list", "session list", "mcp list",
            "plugin update", "debug config", "--log-level debug models", "-s ses_1", "--prompt service", "stats --days 3",
            "run -- service start", "something-new"] {
            assert_eq!(told(line), How::Standalone, "{line}");
        }
        for line in ["upgrade", "uninstall", "acp", "serve --port 0", "serve --stdio", "mcp add x --url http://x", "plugin add x",
            "debug paths db", "service status", "service stop", "--server http://x models", "run --server=http://x hi",
            "models --standalone", "mcp"] {
            assert_eq!(told(line), How::AsIs, "{line}");
        }
        for line in ["service start", "--print-logs service restart", "pair", "serve --service", "serve --port 1 --service"] {
            assert_eq!(told(line), How::NotRun, "{line}");
        }
    }

    #[test]
    fn it_is_there_only_with_an_opencode_and_never_found_by_kuvo_itself() {
        let home = tempfile::tempdir().unwrap();
        let command = folder(home.path()).join("opencode");
        keep(home.path(), false).unwrap();
        assert!(!command.exists());
        keep(home.path(), true).unwrap();
        assert!(command.is_file());
        let person = std::env::join_paths(["/person/bin", "/usr/bin"].map(Path::new)).unwrap();
        let agents = first(home.path(), &person);
        assert_eq!(std::env::split_paths(&agents).next(), Some(folder(home.path())));
        // Once, also where the box was itself started from an agent's shell.
        assert_eq!(first(home.path(), &agents), agents);
        assert_eq!(without(&agents), person);
        keep(home.path(), false).unwrap();
        assert!(!command.exists());
    }

    #[test]
    fn kuvo_wake_is_this_very_program() {
        let home = tempfile::tempdir().unwrap();
        keep_wake(home.path()).unwrap();
        let wake = folder(home.path()).join(format!("kuvo-wake{}", std::env::consts::EXE_SUFFIX));
        let own = fs::read(std::env::current_exe().unwrap()).unwrap();
        assert!(fs::read(&wake).unwrap() == own);
        // One from the version before is replaced.
        fs::rename(&wake, home.path().join("was")).unwrap();
        fs::write(&wake, "older").unwrap();
        keep_wake(home.path()).unwrap();
        assert!(fs::read(&wake).unwrap() == own);
        assert_eq!(started_as_wake(), None, "this process has another name");
    }

    /// Not a test of its own: what `kuvo-wake` is while an agent waits for it.
    #[test]
    #[ignore]
    fn runs_for_a_while() {
        println!("it runs");
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    #[test]
    fn one_that_runs_or_is_held_is_replaced_as_soon_as_it_can_be() {
        let own = std::env::current_exe().unwrap();
        // (On this program's disk, so that it's a link.)
        let home = tempfile::tempdir_in(own.parent().unwrap()).unwrap();
        keep_wake(home.path()).unwrap();
        let wake = folder(home.path()).join(format!("kuvo-wake{}", std::env::consts::EXE_SUFFIX));
        let stamp = |file: &Path| fs::metadata(file).unwrap().modified().unwrap();
        // The version before, in the middle of a call.
        let older = || {
            fs::rename(&wake, home.path().join(kuvo_store::now_ms().to_string())).unwrap();
            fs::copy(&own, &wake).unwrap();
            fs::File::options().write(true).open(&wake).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        };
        older();
        let mut running = std::process::Command::new(&wake).args(["--ignored", "--exact", "--nocapture", "opencode::from_agents::tests::runs_for_a_while"])
            .stdout(std::process::Stdio::piped()).spawn().unwrap();
        // (Once it says so: one still being started can't be found any more, or isn't held yet.)
        let mut said = std::io::BufReader::new(running.stdout.take().unwrap()).lines();
        assert!(said.any(|line| line.unwrap().contains("it runs")), "it never ran");
        keep_wake(home.path()).unwrap();
        assert_eq!(stamp(&wake), stamp(&own));
        assert!(running.try_wait().unwrap().is_none(), "the call goes on");
        running.kill().unwrap();
        running.wait().unwrap();
        keep_wake(home.path()).unwrap();
        let left = || fs::read_dir(folder(home.path())).unwrap().flatten()
            .filter(|file| file.file_name().to_string_lossy().starts_with('.')).count();
        assert_eq!(left(), 0, "the one before is gone once its call ended");
        // Kuvo ended right after it put the one before aside.
        older();
        fs::rename(&wake, folder(home.path()).join(format!("{REPLACED}1-kuvo-wake"))).unwrap();
        keep_wake(home.path()).unwrap();
        assert_eq!((stamp(&wake), left()), (stamp(&own), 0));
        // One another program holds stays whole, and is replaced once it's let go.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            older();
            let scanned = fs::File::options().read(true).share_mode(1).open(&wake).unwrap();
            assert!(keep_wake(home.path()).is_err());
            assert_eq!(stamp(&wake), std::time::UNIX_EPOCH);
            drop(scanned);
            keep_wake(home.path()).unwrap();
            assert_eq!((stamp(&wake), left()), (stamp(&own), 0));
        }
    }

    #[test]
    fn it_starts_with_the_persons_settings_alone() {
        let home = tempfile::tempdir().unwrap();
        let inside = |name: &str| home.path().join(name).into_os_string();
        let env = |all: &[(&str, OsString)]| all.iter().map(|(name, value)| (OsString::from(name), value.clone())).collect::<Environment>();
        let kuvos = env(&[
            ("OPENCODE_CLIENT", "desktop".into()),
            ("OPENCODE_SESSION_ID", "ses_1".into()), ("KUVO_TOOL_RELAY_KEY", "k".into()), ("BUN_BE_BUN", "1".into()),
            ("XDG_DATA_HOME", inside("data")), ("KUVO_OWN_XDG_DATA_HOME", "/person/data".into()),
            ("XDG_STATE_HOME", inside("state")), ("KUVO_OWN_XDG_STATE_HOME", "".into()),
            ("XDG_CACHE_HOME", inside("cache")),
            ("XDG_CONFIG_HOME", "/person/config".into()), ("KUVO_OWN_XDG_CONFIG_HOME", "/before".into()),
            ("OPENCODE_CONFIG", "/person/opencode.json".into()), ("HOME", "/person".into()),
        ]);
        assert_eq!(persons(kuvos, Some(home.path())), env(&[
            ("XDG_DATA_HOME", "/person/data".into()), ("XDG_CONFIG_HOME", "/person/config".into()),
            ("OPENCODE_CONFIG", "/person/opencode.json".into()), ("HOME", "/person".into()),
        ]));
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_that_puts_opencode_first_does_not_win() {
        let home = tempfile::Builder::new().prefix("it's a home").tempdir().unwrap();
        assert_eq!(ahead(home.path(), OsStr::new("/bin/sh"), "x"), "x", "There's no OpenCode here.");
        keep(home.path(), true).unwrap();
        let source = ahead(home.path(), OsStr::new("/bin/sh"), "command -v opencode");
        let ran = std::process::Command::new("/bin/sh").args(["-c", &source]).output().unwrap();
        assert_eq!(String::from_utf8(ran.stdout).unwrap().trim(), folder(home.path()).join("opencode").to_str().unwrap());
        assert_eq!(ahead(home.path(), OsStr::new("/bin/tcsh"), "x"), "x");
    }
}
