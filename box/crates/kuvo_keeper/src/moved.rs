//! A rental's disk may give a running program a new name. Only use the
//! launch path as evidence after checking the account, home, command and
//! the bytes the kernel is actually executing. A name under "retired" or a
//! command line alone never gives us authority to stop a process.
use kuvo_os::process::ProcessIdentity;
use std::path::{Path, PathBuf};

pub(crate) enum Role {
    Resident,
    Keeper,
    Staging,
    Selection,
}

#[cfg(target_os = "linux")]
pub(crate) fn program(home: &Path, id: &ProcessIdentity, role: Role) -> Option<PathBuf> {
    use crate::rescue::digest;
    use kuvo_os::process::ProcessState;

    if !kuvo_os::rental::rented(home) || !id.launched_for(home).ok()? {
        return None;
    }
    let line = id.command_line().ok()??;
    let (first, args) = line.args().split_first()?;
    let serves = matches!(args, [serve] if serve == "serve");
    let keeps = matches!(args, [keep, verb] if keep == "keep" && (verb == "updates" || verb == "rescue"))
        || matches!(args, [keep] if keep == "keep");
    let repairs = matches!(args, [repair, format, version]
        if repair == "repair" && format == "--format-version" && version == "1");
    let valid = match role {
        Role::Resident => serves,
        Role::Keeper => keeps,
        Role::Staging => serves || keeps || repairs,
        Role::Selection => serves || keeps,
    };
    if !valid {
        return None;
    }

    let path = Path::new(first);
    if !path.is_absolute() {
        return None;
    }
    let installed = path.canonicalize().ok()?;
    let root = home.canonicalize().ok()?;
    let name = installed.file_name()?;
    let folder = installed.parent()?;
    let in_release = folder
        .strip_prefix(&root)
        .ok()?
        .to_str()?
        .parse::<crate::Release>()
        .is_ok();
    let rescue = keeps && installed == root.join("rescue/kuvo-box");
    let allowed = in_release || folder == root.join("bin") || rescue;
    if !allowed || !(name == "kuvo-box" || (keeps && name == "kuvo-keeper")) || !installed.is_file()
    {
        return None;
    }
    let running = digest(&PathBuf::from(format!("/proc/{}/exe", id.pid))).ok()?;
    if running != digest(&installed).ok()? {
        // Rescue saves its own bytes just before publishing a new keeper.
        // The old process still holds its lease until the handover starts.
        let previous = root.join("rescue/kuvo-box-last-good");
        if !rescue
            || !previous.symlink_metadata().ok()?.is_file()
            || running != digest(&previous).ok()?
        {
            return None;
        }
    }
    (id.state() == ProcessState::Live).then_some(installed)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn program(_: &Path, _: &ProcessIdentity, _: Role) -> Option<PathBuf> {
    None
}
