//! What a Linux system has, and the command that adds what it lacks, for what's said in a terminal.
//! Nothing here changes the system: a person runs the command.

use std::{
    collections::HashMap,
    fs, io,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// How a system adds software.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packages {
    Apt,
    Dnf,
    Pacman,
    Zypper,
}

impl Packages {
    /// This system's, where it's one Kuvo knows.
    pub fn here() -> Option<Self> {
        ["/etc/os-release", "/usr/lib/os-release"].iter().find_map(|file| fs::read_to_string(file).ok()).and_then(|text| Self::of(&text))
    }

    fn of(os_release: &str) -> Option<Self> {
        let facts: HashMap<_, _> = os_release.lines().filter_map(|line| line.split_once('=')).map(|(name, value)| (name.trim(), value.trim().trim_matches(['"', '\'']))).collect();
        let names = [facts.get("ID"), facts.get("ID_LIKE")].into_iter().flatten().flat_map(|names| names.split_whitespace());
        names.into_iter().find_map(|name| match name {
            "debian" | "ubuntu" => Some(Self::Apt),
            "fedora" | "rhel" | "centos" => Some(Self::Dnf),
            "arch" | "archlinux" => Some(Self::Pacman),
            "suse" | "opensuse" => Some(Self::Zypper),
            _ => None,
        })
    }

    /// The command that adds `packages`.
    pub fn add(self, packages: &[&str]) -> String {
        let add = match self {
            Self::Apt => "sudo apt install",
            Self::Dnf => "sudo dnf install",
            Self::Pacman => "sudo pacman -S",
            Self::Zypper => "sudo zypper install",
        };
        format!("{add} {}", packages.join(" "))
    }

    /// The package with a library the app uses.
    fn library(self, name: &str) -> Option<&'static str> {
        let column = match self {
            Self::Apt => 0,
            Self::Dnf => 1,
            Self::Pacman => 2,
            Self::Zypper => 3,
        };
        let row = match name {
            "libxcb.so.1" => ["libxcb1", "libxcb", "libxcb", "libxcb1"],
            "libxkbcommon.so.0" => ["libxkbcommon0", "libxkbcommon", "libxkbcommon", "libxkbcommon0"],
            "libxkbcommon-x11.so.0" => ["libxkbcommon-x11-0", "libxkbcommon-x11", "libxkbcommon-x11", "libxkbcommon-x11-0"],
            "libgcc_s.so.1" => ["libgcc-s1", "libgcc", "gcc-libs", "libgcc_s1"],
            VULKAN => ["libvulkan1", "vulkan-loader", "vulkan-icd-loader", "libvulkan1"],
            _ => return None,
        };
        Some(row[column])
    }
}

/// What draws the app's window; without it, OpenGL's does.
const VULKAN: &str = "libvulkan.so.1";
const EGL: &str = "libEGL.so.1";

/// Why the app can't run on this system as it is.
#[derive(Debug, PartialEq, Eq)]
pub enum Lacks {
    /// These libraries.
    Libraries(Vec<String>),
    /// A newer system.
    Newer,
    /// It's built for another kind of system, or another processor.
    Other,
}

/// How long a loader has to list what a program needs.
const LISTS: Duration = Duration::from_secs(90);

/// What `command` says, which is little; it's ended where it goes on for longer than `most`.
fn output_within(command: &mut Command, most: Duration) -> io::Result<std::process::Output> {
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let until = Instant::now() + most;
    while child.try_wait()?.is_none() {
        if Instant::now() > until {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output()
}

/// What the app's `program` lacks here, asked of the system's own loader, which lists what it would
/// load and starts nothing.
pub fn lacks(program: &Path) -> io::Result<Option<Lacks>> {
    // (Where a loader doesn't know that, the program only says its version and ends.)
    let mut command = Command::new(program);
    command.arg(kuvo_app_update::ASKED).env("LD_TRACE_LOADED_OBJECTS", "1").env("LC_ALL", "C").stdin(Stdio::null());
    for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("KUVO_")) {
        command.env_remove(name);
    }
    let asked = output_within(&mut command, LISTS);
    let said = match asked {
        Ok(said) => said,
        // (Its loader isn't here: another C library's system; or it's another processor's.)
        Err(error) if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(8) => return Ok(Some(Lacks::Other)),
        Err(error) => return Err(error),
    };
    let text = [said.stdout, said.stderr].map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).join("\n");
    let known = ["/sbin/ldconfig", "/usr/sbin/ldconfig", "/usr/bin/ldconfig"]
        .iter()
        .find_map(|tool| Command::new(tool).arg("-p").env("LC_ALL", "C").stdin(Stdio::null()).stderr(Stdio::null()).output().ok().filter(|said| said.status.success()))
        .map(|said| String::from_utf8_lossy(&said.stdout).into_owned());
    Ok(missing(&text, known.as_deref()))
}

/// `loaded`: what the loader said of the program. `known`: every library the system lists, where it
/// says; the window's drawing is looked for there, as it's loaded only once the app runs.
fn missing(loaded: &str, known: Option<&str>) -> Option<Lacks> {
    if loaded.contains("version `GLIBC_") {
        return Some(Lacks::Newer);
    }
    let mut libraries: Vec<String> = loaded.lines().filter_map(|line| line.trim().strip_suffix("=> not found")).map(|name| name.trim().to_owned()).collect();
    if known.is_some_and(|known| !known.contains(VULKAN) && !known.contains(EGL)) {
        libraries.push(VULKAN.to_owned());
    }
    (!libraries.is_empty()).then_some(Lacks::Libraries(libraries))
}

/// What's said of it: the libraries by name, and the command that adds them.
pub fn lacks_words(lacks: &Lacks, packages: Option<Packages>) -> String {
    match lacks {
        Lacks::Other => "Kuvo’s app doesn’t run on this kind of Linux. It needs one like Ubuntu 22.04, Debian 12, Fedora 36 or Arch, or newer.".into(),
        Lacks::Newer => "This Linux is too old for Kuvo’s app. It needs Ubuntu 22.04, Debian 12, Fedora 36, or newer.".into(),
        Lacks::Libraries(names) => {
            let list = names.iter().map(|name| format!("  {name}")).collect::<Vec<_>>().join("\n");
            let (few, them) = if names.len() == 1 { ("a library", "it") } else { ("some libraries", "them") };
            let add = packages.and_then(|packages| names.iter().map(|name| packages.library(name)).collect::<Option<Vec<_>>>().map(|all| packages.add(&all)));
            let how = add.map_or_else(|| format!("Add {them} with your system’s software manager, then run this again."), |add| format!("Add {them}, then run this again:\n  {add}"));
            format!("Kuvo’s app needs {few} this computer doesn’t have:\n{list}\n{how}")
        }
    }
}

/// The same in a sentence, of a new version that isn't taken for it: for Settings, and for any computer
/// that reads this one's.
pub fn lacks_line(lacks: &Lacks, packages: Option<Packages>) -> String {
    let Lacks::Libraries(names) = lacks else {
        return "Kuvo’s new version needs a newer Linux than this one.".into();
    };
    let (some, them) = if names.len() == 1 { ("a library", "it") } else { ("libraries", "them") };
    let add = packages.and_then(|packages| names.iter().map(|name| packages.library(name)).collect::<Option<Vec<_>>>().map(|all| packages.add(&all)));
    let how = add.map_or_else(|| format!("Once you’ve added {them}, Kuvo goes on by itself."), |add| format!("To add {them}: {add}. Kuvo then goes on by itself."));
    format!("Kuvo’s new version needs {some} this computer doesn’t have: {}. {how}", names.join(", "))
}

/// What to do for Kuvo to start again after a restart, where this system's cron doesn't run to start
/// it; none where it does.
pub fn cron_words(here: &str) -> Option<(String, String)> {
    if kuvo_keeper::crontab::runs() {
        return None;
    }
    let command = match Packages::here() {
        Some(Packages::Apt) => "sudo apt install cron && sudo systemctl enable --now cron".to_owned(),
        Some(Packages::Dnf) => "sudo dnf install cronie && sudo systemctl enable --now crond".to_owned(),
        Some(Packages::Pacman) => "sudo pacman -S cronie && sudo systemctl enable --now cronie".to_owned(),
        Some(Packages::Zypper) => "sudo zypper install cronie && sudo systemctl enable --now cron".to_owned(),
        None => String::new(),
    };
    Some((format!("Kuvo won’t start by itself when {here} restarts: cron starts it, and isn’t running here. Turn it on, then run this again."), command))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_is_told_the_command_that_adds_what_it_lacks() {
        let lacks = missing("\tlibxkbcommon-x11.so.0 => not found\n\tlibxcb.so.1 => /lib/libxcb.so.1 (0x1)\n", Some("\tlibc.so.6 => /lib/libc.so.6\n")).unwrap();
        assert_eq!(lacks, Lacks::Libraries(vec!["libxkbcommon-x11.so.0".into(), "libvulkan.so.1".into()]));
        for (release, command) in [
            ("ID=ubuntu\nID_LIKE=debian\n", "sudo apt install libxkbcommon-x11-0 libvulkan1"),
            ("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n", "sudo apt install libxkbcommon-x11-0 libvulkan1"),
            ("ID=fedora\n", "sudo dnf install libxkbcommon-x11 vulkan-loader"),
            ("NAME=\"EndeavourOS\"\nID=endeavouros\nID_LIKE=arch\n", "sudo pacman -S libxkbcommon-x11 vulkan-icd-loader"),
            ("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n", "sudo zypper install libxkbcommon-x11-0 libvulkan1"),
        ] {
            let words = lacks_words(&lacks, Packages::of(release));
            assert!(words.ends_with(command) && words.contains("  libxkbcommon-x11.so.0\n"), "{words}");
        }
        assert!(lacks_words(&lacks, Packages::of("ID=gentoo\n")).contains("software manager"));
        assert_eq!(
            lacks_line(&lacks, Packages::of("ID=debian\n")),
            "Kuvo’s new version needs libraries this computer doesn’t have: libxkbcommon-x11.so.0, libvulkan.so.1. To add them: sudo apt install libxkbcommon-x11-0 libvulkan1. Kuvo then goes on by itself."
        );
        assert!(lacks_line(&Lacks::Newer, None).contains("newer Linux"));
        // (A library Kuvo has no package for: never half a command.)
        let other = Lacks::Libraries(vec!["libxcb.so.1".into(), "libelse.so.3".into()]);
        assert!(!lacks_words(&other, Some(Packages::Apt)).contains("sudo"));
    }

    #[test]
    fn a_system_that_has_it_all_lacks_nothing_and_an_old_one_is_said_so() {
        let all = "\tlinux-vdso.so.1 (0x1)\n\tlibxcb.so.1 => /lib/libxcb.so.1 (0x1)\n";
        assert_eq!(missing(all, None), None);
        assert_eq!(missing(all, Some("libEGL.so.1 (libc6,x86-64) => /lib/libEGL.so.1")), None, "OpenGL draws it");
        assert_eq!(missing("kuvo: /lib/libc.so.6: version `GLIBC_2.35' not found (required by kuvo)\n", None), Some(Lacks::Newer));
    }
}
