//! A home its shell keeper runs (`kuvo-start`: Linux, WSL 2 and a machine's home on a Mac). That
//! keeper only leaves when it's told Kuvo is off; the resident it started runs in a session of its
//! own, so a removal stops it here, and starts the keeper again where it can't go on.

use std::{ffi::OsStr, io, time::Duration};

use kuvo_os::{
    platform::Environment,
    process::{AdoptedProcess, Spawn},
};
use kuvo_server::ServeRecord;
use kuvo_store::{files, home::Home};

/// Whether this home's keeper is the shell one: not the native keeper's, nor a Mac's own, which
/// Kuvo Helper runs. Both stop their resident themselves.
fn here(home: &Home) -> bool {
    crate::shell_keeper(&home.bin()).is_file()
        && !home.root().join(crate::SELECTOR).exists()
        && files::text_of(&home.root().join("box/kind")).as_deref().map(str::trim) != Some("mac")
}

/// Stops the resident recorded here, if a shell keeper runs this home: that very process, which is
/// this home's own `kuvo-box` and holds its client lock. Marked off first, it stops its coding
/// agents with it.
pub fn stop_resident(home: &Home, grace: Duration) -> io::Result<()> {
    if !here(home) {
        return Ok(());
    }
    let Some(record) = files::read(&home.run().join("serve.json"))? else {
        return Ok(());
    };
    let pid = serde_json::from_slice::<ServeRecord>(&record)?.pid;
    let root = home.root().canonicalize()?;
    let owner = format!("owner-{pid}-");
    let resident = AdoptedProcess::open(
        pid,
        None,
        |program| {
            program.starts_with(&root)
                && program.file_name().is_some_and(|name| name.to_string_lossy().starts_with("kuvo-box"))
                && std::fs::read_dir(root.join("run/.client-owner"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy().starts_with(&owner))
        },
        None,
    )?;
    resident.map_or(Ok(()), |mut resident| resident.stop(grace))
}

/// Starts this home's shell keeper again, as it starts with the computer, and leaves it running.
pub async fn start(home: &Home) -> io::Result<()> {
    if !here(home) {
        return Ok(());
    }
    // (In WSL 2 the keeper is Windows' sign-in task's, which also keeps the distribution running.)
    #[cfg(target_os = "linux")]
    if home.run().join("wsl-task").exists()
        && let Some(task) = crate::wsl_task::WslTask::for_home(home).await?
    {
        return task.register(home).await;
    }
    let account = kuvo_os::files::parent(home.root())?;
    // (Nothing of the resident's own environment: only what the keeper has at a restart.)
    let mut env: Environment = std::env::vars_os()
        .filter(|(name, _)| name == OsStr::new("PATH") || name.to_string_lossy().starts_with("KUVO_TEST_"))
        .collect();
    env.insert("HOME".into(), account.as_os_str().into());
    let mut keeper = Spawn::new("/bin/sh", env);
    keeper.args = vec![crate::shell_keeper(&home.bin()).into_os_string(), "keep".into()];
    keeper.cwd = Some(home.root().to_owned());
    keeper.spawn()?.leave_running_on_drop();
    Ok(())
}
