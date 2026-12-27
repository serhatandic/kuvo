//! The one line portable installations may put in the account's crontab.

use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    process::Output,
    thread,
    time::{Duration, Instant},
};

use kuvo_os::{
    platform::{Account, Environment, Platform},
    process::{Spawn, Stdio},
};
use kuvo_store::home::Home;

const TAG: &[u8] = b"# kuvo-code: starts its engine again after a restart";
#[cfg(target_os = "linux")]
const START: &[u8] = b"@reboot sh \"$HOME/.kuvo-code/bin/kuvo-start\" >/dev/null 2>&1 # kuvo-code: starts its engine again after a restart\n";
#[cfg(target_os = "linux")]
const SAVED_START: &[u8] = b"@reboot sh \"$HOME/.kuvo-code/bin/.kuvo-start-keeper\" >/dev/null 2>&1 # kuvo-code: starts its engine again after a restart\n";
const MAX_TABLE: u64 = 2_000_000;

enum Change {
    Check,
    Remove,
    #[cfg(target_os = "linux")]
    Install,
    #[cfg(any(target_os = "linux", test))]
    Rescue,
}

/// A scratch home can use a local stand-in. The real crontab belongs only to
/// the canonical installation in the system account.
pub fn uninstall(home: &Home, check: bool) -> io::Result<Option<bool>> {
    edit(home, if check { Change::Check } else { Change::Remove })
}

#[cfg(target_os = "linux")]
pub fn install(home: &Home) -> io::Result<Option<bool>> {
    edit(home, Change::Install)
}

#[cfg(target_os = "linux")]
pub fn install_rescue(home: &Home) -> io::Result<Option<bool>> {
    edit(home, Change::Rescue)
}

/// Whether this computer's cron runs, and so starts Kuvo again after a restart.
#[cfg(target_os = "linux")]
pub fn runs() -> bool {
    let there = CRONTABS.iter().any(|file| std::path::Path::new(file).is_file());
    // (systemd's own stand-in for cron has no program that stays.)
    let by_systemd = ["/usr/lib/systemd/system-generators/systemd-crontab-generator", "/lib/systemd/system-generators/systemd-crontab-generator"];
    there
        && (by_systemd.iter().any(|file| std::path::Path::new(file).is_file())
            || fs::read_dir("/proc").into_iter().flatten().flatten().any(|process| {
                fs::read_to_string(process.path().join("comm")).is_ok_and(|name| matches!(name.trim(), "cron" | "crond" | "fcron" | "dcron"))
            }))
}

const CRONTABS: [&str; 3] = ["/usr/bin/crontab", "/usr/sbin/crontab", "/bin/crontab"];

fn edit(home: &Home, change: Change) -> io::Result<Option<bool>> {
    let account = Account::current()?;
    let mut env: Environment = std::env::vars_os().collect();
    let profile = account
        .home_folder(Platform::current(), &env)?
        .canonicalize()?;
    if home.root().canonicalize()? != profile.join(".kuvo-code") {
        return Ok(None);
    }
    let executable = if profile == account.home.canonicalize()? {
        CRONTABS
            .into_iter()
            .map(PathBuf::from)
            .find(|file| file.is_file())
    } else {
        env.get(std::ffi::OsStr::new("KUVO_TEST_UNINSTALL_TOOLS"))
            .map(PathBuf::from)
            .and_then(|path| path.canonicalize().ok())
            .filter(|path| path.starts_with(&profile))
            .map(|path| path.join("crontab"))
            .filter(|file| fs::symlink_metadata(file).is_ok_and(|entry| entry.is_file()))
    };
    let Some(executable) = executable else {
        return Ok(None);
    };
    let _writer = if matches!(change, Change::Check) {
        None
    } else {
        Some(crate::rescue::wait_lock(&home.run().join(".crontab.lock"))?)
    };
    env.insert("LC_ALL".into(), "C".into());
    let mut task = Spawn::new(executable, env);
    task.cwd = Some(profile);
    task.stdout = Stdio::Pipe;
    task.stderr = Stdio::Pipe;
    let mut listed = run(&mut task, "-l", None)?;
    if !listed.status.success() {
        if !String::from_utf8_lossy(&listed.stderr)
            .to_ascii_lowercase()
            .contains("no crontab")
        {
            return Err(io::Error::other(
                "Kuvo couldn’t read the account's crontab.",
            ));
        }
        listed.stdout.clear();
    }
    #[cfg(target_os = "linux")]
    let desired = match change {
        Change::Install => {
            if crate::shell_keeper(&home.bin())
                .file_name()
                .is_some_and(|name| name == ".kuvo-start-keeper")
            {
                SAVED_START.to_vec()
            } else {
                START.to_vec()
            }
        }
        Change::Rescue => crate::rescue::cron_lines(),
        _ => Vec::new(),
    };
    #[cfg(not(target_os = "linux"))]
    let desired = Vec::new();
    let (found, kept) = rewrite(&listed.stdout, &change, &desired);
    if !matches!(change, Change::Check) && kept != listed.stdout {
        write_table(&mut task, kept, "update its lines in")?;
    }
    Ok(Some(found))
}

fn rewrite(table: &[u8], change: &Change, desired: &[u8]) -> (bool, Vec<u8>) {
    let mut kept = Vec::with_capacity(table.len());
    let mut found = false;
    let mut owned = Vec::new();
    for line in table.split_inclusive(|byte| *byte == b'\n') {
        // COMPAT(2027-03-11): Recognize the crontab entry of the old shell keeper. Goes when no supported upgrade or recovery starts from those installations.
        let legacy = line.windows(TAG.len()).any(|part| part == TAG);
        let rescue = line
            .windows(crate::rescue::CRON_TAG.len())
            .any(|part| part == crate::rescue::CRON_TAG);
        let remove = match change {
            Change::Check | Change::Remove => legacy || rescue,
            #[cfg(target_os = "linux")]
            Change::Install => legacy,
            #[cfg(any(target_os = "linux", test))]
            Change::Rescue => rescue,
        };
        if remove {
            owned.extend_from_slice(line);
            found = true;
        } else {
            kept.extend_from_slice(line);
        }
    }
    if matches!(change, Change::Check) || (found && owned == desired) {
        return (found, table.to_vec());
    }
    if !desired.is_empty() {
        end_line(&mut kept);
        kept.extend_from_slice(desired);
    }
    (found, kept)
}

fn end_line(table: &mut Vec<u8>) {
    if !table.is_empty() && !table.ends_with(b"\n") {
        table.push(b'\n');
    }
}

fn write_table(task: &mut Spawn, mut table: Vec<u8>, action: &str) -> io::Result<()> {
    end_line(&mut table);
    if !run(task, "-", Some(table))?.status.success() {
        return Err(io::Error::other(format!(
            "Kuvo couldn’t {action} the crontab."
        )));
    }
    Ok(())
}

fn run(task: &mut Spawn, arg: &str, input: Option<Vec<u8>>) -> io::Result<Output> {
    task.args = vec![arg.into()];
    task.stdin = if input.is_some() {
        Stdio::Pipe
    } else {
        Stdio::Null
    };
    let mut child = task.spawn()?;
    thread::scope(|scope| {
        let stdout = scope.spawn(reader(child.stdout.take().expect("stdout pipe")));
        let stderr = scope.spawn(reader(child.stderr.take().expect("stderr pipe")));
        let writer = input
            .zip(child.stdin.take())
            .map(|(input, mut pipe)| scope.spawn(move || pipe.write_all(&input)));
        let deadline = Instant::now() + Duration::from_secs(15);
        let status = loop {
            match child.has_exited() {
                Ok(true) => break child.wait(),
                Ok(false) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20));
                }
                result => {
                    let _ = child.stop(Duration::from_secs(1), |_| {});
                    break result.and(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Kuvo’s crontab command took too long.",
                    )));
                }
            }
        }?;
        let failed = |_| io::Error::other("Kuvo couldn’t read the crontab command's reply.");
        if let Some(writer) = writer {
            writer.join().map_err(failed)??;
        }
        Ok(Output {
            status,
            stdout: stdout.join().map_err(failed)??,
            stderr: stderr.join().map_err(failed)??,
        })
    })
}

fn reader(pipe: impl Read) -> impl FnOnce() -> io::Result<Vec<u8>> {
    move || {
        let mut bytes = Vec::new();
        pipe.take(MAX_TABLE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_TABLE {
            return Err(io::Error::other("The account's crontab is too large."));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod rescue_tests {
    use super::*;

    /// The system's own `crontab`, only read. It runs as root (on some Linuxes with its group's rights), as
    /// no stand-in does. Many times: how much of it can be seen changes just as it starts.
    #[test]
    fn the_systems_own_crontab_can_be_read() {
        let Some(crontab) = CRONTABS.into_iter().find(|file| std::path::Path::new(file).is_file()) else {
            assert!(!cfg!(target_os = "macos"), "every Mac has one");
            return eprintln!("skipped: this computer has no crontab");
        };
        let mode = std::os::unix::fs::MetadataExt::mode(&fs::metadata(crontab).unwrap());
        assert_ne!(mode & 0o6000, 0, "{crontab} has no rights of its own here, so this shows nothing");
        let env = Environment::from([("LC_ALL".into(), "C".into())]);
        let failed: Vec<_> = (0..40)
            .filter_map(|_| {
                let mut task = Spawn::new(crontab, env.clone());
                (task.stdout, task.stderr) = (Stdio::Pipe, Stdio::Pipe);
                match run(&mut task, "-l", None) {
                    Ok(listed) if listed.status.success() || String::from_utf8_lossy(&listed.stderr).contains("no crontab") => None,
                    Ok(listed) => Some(format!("{}: {}", listed.status, String::from_utf8_lossy(&listed.stderr))),
                    Err(error) => Some(error.to_string()),
                }
            })
            .collect();
        assert!(failed.is_empty(), "{} of 40 failed: {}", failed.len(), failed[0]);
    }

    #[test]
    fn rescue_cron_is_repaired_without_duplicating_or_removing_other_jobs() {
        let old = b"0 1 * * * backup\n@reboot sh old # kuvo-code: starts its engine again after a restart\n*/1 * * * * outdated # kuvo-code: rescue keeper\n";
        let desired = crate::rescue::cron_lines();
        let (_, installed) = rewrite(old, &Change::Rescue, &desired);
        let expected = [b"0 1 * * * backup\n@reboot sh old # kuvo-code: starts its engine again after a restart\n".as_slice(), desired.as_slice()].concat();
        assert_eq!(installed, expected);
        assert_eq!(
            rewrite(&installed, &Change::Rescue, &desired),
            (true, installed.clone())
        );
        assert_eq!(
            rewrite(&installed, &Change::Check, &[]),
            (true, installed.clone())
        );
        assert_eq!(
            rewrite(&installed, &Change::Remove, &[]),
            (true, b"0 1 * * * backup\n".to_vec())
        );
    }
}
