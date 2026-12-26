use super::{CutoverStep, Plan, super::bounded::Working};
use crate::Error;
use kuvo_os::process::{Spawn, Stdio};
use serde::Deserialize;
use std::{
    ffi::OsString,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

pub(in crate::mac) const HELPER: &str = "bin/Kuvo Helper.app";
pub(in crate::mac) const HELPER_PROGRAM: &str = "Contents/MacOS/Kuvo Helper";
/// (Not counting how long macOS waits for the person.)
const COPY_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const FRESH_TIMEOUT: Duration = Duration::from_secs(60);
const SHORT_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Default, Deserialize)]
struct Reply {
    #[serde(default)]
    reason: String,
    error: Option<String>,
    #[serde(rename = "status")]
    os_status: Option<i32>,
    #[serde(skip)]
    exit: Option<i32>,
    #[serde(default)]
    unreadable: Vec<String>,
    /// What the helper set aside for an earlier box, and the dated name it went under.
    #[serde(default)]
    aside: String,
    #[serde(default, rename = "setAside")]
    set_aside: Vec<String>,
}

pub(super) fn copy(plan: &Plan, account: &Path, complete: &mut impl FnMut(CutoverStep)) -> Result<(), Error> {
    let Some(keys) = &plan.keys else {
        return Ok(());
    };
    uncopy(plan, account)?;
    let bundle = plan.release.join(HELPER);
    let helper = bundle.join(HELPER_PROGRAM);
    let arguments = [
        "copy".into(),
        "--home".into(),
        plan.to.as_os_str().to_owned(),
        "--helper".into(),
        bundle.into_os_string(),
    ];
    let (mut copied, mut reply) = call(keys, &arguments, account, COPY_TIMEOUT, Some(&mut |asks| complete(CutoverStep::Asked(asks))))?;
    if !copied && matches!(reply.reason.as_str(), "leftovers" | "journal") {
        let action = if reply.reason == "leftovers" {
            "clear"
        } else {
            "uncopy"
        };
        let (cleared, said) = helper_command(&helper, action, plan, account)?;
        if !said.set_aside.is_empty() {
            eprintln!(
                "Kuvo Helper set aside an earlier box's keys under {}: {}",
                said.aside,
                said.set_aside.join(", ")
            );
        }
        if cleared {
            (copied, reply) = call(keys, &arguments, account, COPY_TIMEOUT, Some(&mut |asks| complete(CutoverStep::Asked(asks))))?;
        }
    }
    if !copied {
        let reason = if reply.reason.is_empty() {
            reply
                .exit
                .map_or_else(|| "didn't finish".into(), |code| format!("exit {code}"))
        } else {
            reply.reason.clone()
        };
        let status = reply
            .os_status
            .map_or_else(String::new, |code| format!(" (OSStatus {code})"));
        eprintln!(
            "kuvo-keys copy: {reason}{status}: {}",
            reply.error.as_deref().unwrap_or("it said nothing")
        );
        return Err(super::invalid(match reply.reason.as_str() {
            "locked" => {
                "Your Keychain is locked, so Kuvo can't take this Mac's keys along. Unlock it (log out and back in, or open Keychain Access), then try again."
            }
            "not-allowed" => {
                "Kuvo needs your OK to take this Mac's keys along. Try again: macOS asks once for each key whether kuvo-keys may use it. Each time, enter your Mac's password and click Always Allow."
            }
            _ => "Kuvo couldn't take this Mac's keys along, so nothing was moved. Try again.",
        }));
    }
    complete(CutoverStep::KeyCopies);
    let (checked, reply) = helper_command(&helper, "check", plan, account)?;
    if !checked {
        let message = match reply.unreadable.len() {
            0 => {
                eprintln!(
                    "Kuvo Helper keys check: {}",
                    reply.error.as_deref().unwrap_or("it said nothing")
                );
                "Kuvo couldn't check this Mac's keys after copying them, so nothing was moved. Try again.".into()
            }
            1 => {
                "Kuvo couldn't read one of this Mac's keys back after copying it. Try again.".into()
            }
            len => format!(
                "Kuvo couldn't read {len} of this Mac's keys back after copying them. Try again."
            ),
        };
        return Err(super::invalid(&message));
    }
    Ok(())
}

pub(super) fn uncopy(plan: &Plan, account: &Path) -> Result<(), Error> {
    if plan.keys.is_none() || !plan.to.join("updates/rehome/keychain.json").is_file() {
        return Ok(());
    }
    let helper = plan.release.join(HELPER).join(HELPER_PROGRAM);
    if !helper_command(&helper, "uncopy", plan, account)?.0 {
        return Err(super::invalid(
            "Kuvo couldn't take back the failed move's Keychain copies. Try again.",
        ));
    }
    Ok(())
}

/// Kuvo Helper's `action` on this Mac's keys as Kuvo starts fresh, which never waits on how it ends:
/// a key left where it is keeps nothing from starting.
pub(in crate::mac) fn for_fresh(helper: &Path, action: &str, home: &Path, account: &Path) {
    if !helper.is_file() {
        return;
    }
    let arguments = ["keys".into(), action.into(), "--home".into(), home.as_os_str().to_owned()];
    match call(helper, &arguments, account, FRESH_TIMEOUT, None) {
        Ok((true, _)) => {}
        Ok((false, said)) => eprintln!("Starting fresh: Kuvo Helper keys {action}: {}", said.error.as_deref().unwrap_or("it said nothing")),
        Err(error) => eprintln!("Starting fresh: Kuvo Helper keys {action}: {error}"),
    }
}

pub(super) fn delete_originals(plan: &Plan, account: &Path) -> bool {
    let Some(keys) = &plan.keys else { return true };
    delete_at(keys, &plan.to, account)
}

pub(super) fn delete_at(keys: &Path, home: &Path, account: &Path) -> bool {
    call(
        keys,
        &[
            "delete-originals".into(),
            "--home".into(),
            home.as_os_str().to_owned(),
        ],
        account,
        SHORT_TIMEOUT,
        None,
    )
    .is_ok_and(|(success, _)| success)
}

fn helper_command(
    helper: &Path,
    action: &str,
    plan: &Plan,
    account: &Path,
) -> Result<(bool, Reply), Error> {
    call(
        helper,
        &[
            "keys".into(),
            action.into(),
            "--home".into(),
            plan.to.as_os_str().to_owned(),
        ],
        account,
        SHORT_TIMEOUT,
        None,
    )
}

/// Each signed tool is the immediate child of the process holding the
/// rehome lock. No secret bytes or tool stderr are written into move records.
fn call(
    executable: &Path,
    arguments: &[OsString],
    account: &Path,
    timeout: Duration,
    asking: Option<&mut dyn FnMut(bool)>,
) -> Result<(bool, Reply), Error> {
    let mut command = Spawn::new(
        PathBuf::from(executable),
        [
            ("HOME".into(), account.as_os_str().to_owned()),
            ("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()),
        ]
        .into_iter()
        .collect(),
    );
    command.args = arguments.into();
    command.stdout = Stdio::Pipe;
    let mut child = command.spawn()?;
    let output = child
        .stdout
        .take()
        .expect("short Keychain command has a stdout pipe");
    let reader = thread::spawn(move || {
        BufReader::new(output)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str::<Reply>(&line).ok())
            .last()
            .unwrap_or_default()
    });
    // (Only `kuvo-keys copy` ever has macOS ask the person, whose time isn't counted.)
    let started = Instant::now();
    let mut working = asking.map(|asking| Working::new(timeout, asking));
    while !child.has_exited()? {
        if working.as_mut().map_or_else(|| started.elapsed() >= timeout, Working::over) {
            child.stop(Duration::from_secs(1), |_| {})?;
            let _ = reader.join();
            return Err(super::invalid("Your Mac’s Keychain took too long to answer, so nothing was moved. Try again."));
        }
        thread::sleep(Duration::from_millis(25));
    }
    let status = child.wait()?;
    let mut reply = reader.join().unwrap_or_default();
    reply.exit = status.code();
    Ok((status.success(), reply))
}
