use crate::{
    platform::Environment,
    process::{ChildGroup, Spawn, Stdio},
};
use std::{fs, io, path::Path, time::Duration};
use tokio::sync::mpsc;

/// The idle (not sleep) inhibitor leaves deliberate suspend/lid-close alone.
/// The command's stdin closes when this process exits; timeout also bounds it
/// when this process is frozen. Dropping ChildGroup ends and reaps its group.
pub fn prevent_idle_sleep(within: Duration) -> io::Result<ChildGroup> {
    let mut spawn = Spawn::new("/usr/bin/systemd-inhibit", Environment::new());
    spawn.args = [
        "--what=idle",
        "--mode=block",
        "--who=Kuvo",
        "--why=Sending messages",
        "--no-ask-password",
        "/usr/bin/timeout",
        &within.as_secs().to_string(),
        "/bin/cat",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    spawn.stdin = Stdio::Pipe;
    spawn.spawn()
}

pub fn suspended_time() -> Option<Duration> {
    // CLOCK_BOOTTIME includes suspended time; CLOCK_MONOTONIC excludes it.
    super::suspend_offset(
        || super::clock(libc::CLOCK_MONOTONIC),
        || super::clock(libc::CLOCK_BOOTTIME),
    )
}

// The kernel's two clocks detect system suspend even without logind (e.g. WSL).
pub fn subscribe(_: mpsc::Sender<()>) {}

pub fn sparing_battery() -> bool {
    sparing_battery_in(Path::new("/sys"))
}

/// The kernel's own words: the platform profile a desktop's power-saver choice sets, and a battery
/// that's being drained.
fn sparing_battery_in(sys: &Path) -> bool {
    let says = |path: &Path, word: &str| fs::read_to_string(path).is_ok_and(|said| said.trim() == word);
    says(&sys.join("firmware/acpi/platform_profile"), "low-power")
        && fs::read_dir(sys.join("class/power_supply")).into_iter().flatten().flatten().any(|supply| {
            // (A mouse's or a headset's says `Device`.)
            let supply = supply.path();
            says(&supply.join("type"), "Battery")
                && !says(&supply.join("scope"), "Device")
                && says(&supply.join("status"), "Discharging")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_battery_is_spared_only_while_it_drains_in_the_power_saver_profile() {
        let sys = tempfile::tempdir().unwrap();
        let put = |path: &str, word: &str| {
            let path = sys.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("{word}\n")).unwrap();
        };
        assert!(!sparing_battery_in(sys.path()));
        put("firmware/acpi/platform_profile", "low-power");
        put("class/power_supply/mouse/type", "Battery");
        put("class/power_supply/mouse/scope", "Device");
        put("class/power_supply/mouse/status", "Discharging");
        put("class/power_supply/BAT0/type", "Battery");
        put("class/power_supply/BAT0/status", "Charging");
        assert!(!sparing_battery_in(sys.path()));
        put("class/power_supply/BAT0/status", "Discharging");
        assert!(sparing_battery_in(sys.path()));
        put("firmware/acpi/platform_profile", "balanced");
        assert!(!sparing_battery_in(sys.path()));
    }
}

pub(super) fn laptop() -> bool {
    std::fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let read =
                |file: &str| std::fs::read_to_string(entry.path().join(file)).unwrap_or_default();
            read("type").trim() == "Battery"
                && read("scope").trim() == "System"
                && read("present").trim() == "1"
        })
}
