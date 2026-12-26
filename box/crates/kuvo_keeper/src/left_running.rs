//! A Mac's Kuvo whose folder was deleted by hand while it ran: its Helper, keeper and resident go on
//! from the deleted files and write in the folder again. They're stopped before Kuvo is set up there.

use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_os::process::{CommandLine, ProcessIdentity, process_table, stop_processes};
use kuvo_store::home::Home;

use crate::mac_helper::LaunchAgent;

/// Where Kuvo's own programs are in its folder. (A program anywhere else in it is a person's or a
/// project's.)
const PROGRAMS: [&str; 4] = ["bin", "versions", "rescue", "engine"];
const STOPS_WITHIN: Duration = Duration::from_secs(10);

/// Stop what still runs of a Kuvo that's no longer in `home`. A home that has its programs is left
/// alone: what runs there is its own.
pub fn stop(home: &Home, agent: Option<&LaunchAgent>) -> io::Result<()> {
    if ["kuvo-box", "kuvo-start"].iter().any(|name| home.bin().join(name).exists()) || left(home)?.is_empty() {
        return Ok(());
    }
    stop_all(home, agent)
}

/// Stop whatever runs of the Kuvo in `home`, whether its programs are there or not.
pub fn stop_all(home: &Home, agent: Option<&LaunchAgent>) -> io::Result<()> {
    if let Some(agent) = agent {
        agent.unload()?;
    }
    // (What one of them started as it was stopped is found by the next look.)
    for _ in 0..3 {
        let running = left(home)?;
        if running.is_empty() {
            return Ok(());
        }
        for process in &running {
            eprintln!("Stopping what still runs of the Kuvo in {}: {}", home.root().display(), process.pid);
        }
        if let Err(error) = stop_processes(&running, STOPS_WITHIN) {
            eprintln!("Stopping them: {error}");
        }
    }
    if left(home)?.is_empty() {
        return Ok(());
    }
    Err(io::Error::other("Part of the Kuvo that was on this Mac is still running and didn’t stop. Restart this Mac, then try again."))
}

fn left(home: &Home) -> io::Result<Vec<ProcessIdentity>> {
    let root = home.root();
    let mut roots = vec![root.to_owned()];
    if let (Some(Ok(parent)), Some(name)) = (root.parent().map(Path::canonicalize), root.file_name()) {
        roots.push(parent.join(name));
    }
    let table = process_table()?;
    let mut own = HashSet::new();
    let mut pid = std::process::id();
    while pid > 1 && own.insert(pid) {
        pid = table.iter().find(|row| row.pid == pid).map_or(0, |row| row.ppid);
    }
    Ok(table
        .into_iter()
        .filter(|row| !own.contains(&row.pid))
        // (One that can't be read is another's, or is ending.)
        .filter(|row| matches!(row.identity.command_line(), Ok(Some(line)) if is_kuvos(&line, &roots)))
        .map(|row| row.identity)
        .collect())
}

/// Whether it runs one of Kuvo's programs from one of these folders, itself or through a shell. A
/// removal's worker isn't one: it erases the folder, and ends by itself.
fn is_kuvos(line: &CommandLine, roots: &[PathBuf]) -> bool {
    let args = line.args();
    let shell = args.first().and_then(|program| Path::new(program).file_name()).is_some_and(|name| name == "sh" || name == "bash");
    let Some(program) = args.get(usize::from(shell)).map(Path::new) else { return false };
    !args.iter().any(|arg| arg == "remove-kuvo")
        && roots.iter().any(|root| program.strip_prefix(root).is_ok_and(|inside| PROGRAMS.iter().any(|name| inside.starts_with(name))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_kuvos_own_programs_count() {
        let roots = [PathBuf::from("/Users/a/.kuvo-code")];
        let runs = |args: &[&str]| is_kuvos(&CommandLine(args.iter().map(Into::into).collect()), &roots);
        for args in [
            &["/Users/a/.kuvo-code/bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper", "keep", "--home", "/Users/a/.kuvo-code"][..],
            &["/bin/sh", "/Users/a/.kuvo-code/bin/kuvo-start", "keep"],
            &["/Users/a/.kuvo-code/bin/kuvo-box", "serve"],
            &["/Users/a/.kuvo-code/versions/0.8.0-111111111111/bin/kuvo-box", "hold"],
        ] {
            assert!(runs(args), "{args:?}");
        }
        for args in [
            &["vim", "/Users/a/.kuvo-code/bin/kuvo-start"][..],
            &["/Users/a/.kuvo-code/workspace/app/server"],
            &["/bin/sh", "/Users/a/.kuvo-code/workspace/run.sh"],
            &["/Users/a/.kuvo-code-staging/bin/kuvo-box", "serve"],
            &["/Users/b/.kuvo-code/bin/kuvo-box", "serve"],
            &["/Users/a/.kuvo-code/bin/kuvo-box", "remove-kuvo"],
            &["/bin/sh"],
        ] {
            assert!(!runs(args), "{args:?}");
        }
    }
}
