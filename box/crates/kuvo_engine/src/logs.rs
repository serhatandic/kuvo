//! Kuvo's own log on this computer, in the few lines someone asks for: what looks like a secret,
//! the person's folder name and other conversations' addresses never leave it.

use std::{
    io::{self, ErrorKind, Read, Seek, SeekFrom},
    path::Path,
    sync::LazyLock,
};

use regex::Regex;

/// The logs, in `run/`. Never a name from a request.
pub const NAMES: [&str; 3] = ["serve.log", "keeper.log", "keeper-updates.log"];
/// How far back a line is looked for.
const LOOKS: u64 = 512 * 1024;
const LINE: usize = 300;
static EMAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+").expect("an email's pattern"));
/// What Kuvo writes all day long, which explains nothing.
const ROUTINE: [&str; 2] = ["Relay minute ", "Keeping letters: reading delivery state"];

/// The end of a log, `bytes` of it at most, and whether that's not all of it. None: there's none.
pub fn tail(run: &Path, name: &str, bytes: u64) -> io::Result<Option<(String, bool)>> {
    let mut file = match kuvo_os::files::open_payload_in(run, name) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let start = file.metadata()?.len().saturating_sub(bytes);
    file.seek(SeekFrom::Start(start))?;
    let mut read = Vec::new();
    file.take(bytes).read_to_end(&mut read)?;
    Ok(Some((String::from_utf8_lossy(&read).into_owned(), start != 0)))
}

/// `text` as it may be handed on: no key, token or password, no name of the person's own folder.
pub fn clean(text: &str) -> String {
    static FOLDER: LazyLock<Regex> = LazyLock::new(|| {
        // (A Windows name can hold spaces: it ends where its folder does.)
        Regex::new(r#"(?i:[a-z]:[\\/]+Users[\\/]+)[^\\/\r\n"']+|(?:/Users|/home)/[^/\s"']+"#).expect("a home folder's pattern")
    });
    static SESSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bses_[A-Za-z0-9]+").expect("an address's pattern"));
    let text = FOLDER.replace_all(text, "~");
    let text = SESSION.replace_all(&text, "ses_…");
    crate::mask::masked(&kuvo_store::credentials::redact(&text))
}

/// The last `most` lines that name `session`, oldest first.
pub fn about(run: &Path, session: &str, most: usize) -> Vec<String> {
    lines(run, most, |line| line.contains(session))
}

/// The last `most` lines that say something, oldest first.
pub fn latest(run: &Path, most: usize) -> Vec<String> {
    lines(run, most, |_| true)
}

fn lines(run: &Path, most: usize, wanted: impl Fn(&str) -> bool) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    // (The app's own log says most, so its lines come last and are the last to go.)
    for name in NAMES.iter().rev() {
        let Ok(Some((text, cut))) = tail(run, name, LOOKS) else { continue };
        // (The first line of a part is cut anywhere, even inside a secret.)
        for line in text.lines().skip(usize::from(cut)) {
            let line = line.trim();
            if line.is_empty() || ROUTINE.iter().any(|start| line.starts_with(start)) || !wanted(line) { continue; }
            let line = EMAIL.replace_all(&clean(line), "…@…").into_owned();
            let line = match line.char_indices().nth(LINE) {
                Some((at, _)) => format!("{}…", &line[..at]),
                None => line,
            };
            if found.last() != Some(&line) { found.push(line); }
        }
    }
    found.drain(..found.len().saturating_sub(most));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_leaves_the_log_without_secrets_or_the_persons_folder() {
        let run = tempfile::tempdir().unwrap();
        let secrets = [
            "sk-ant-REDACTED", "ghp_16C7e42F292c6912E7710c838347Ae178B4a", "hunter2-is-long",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.dozjgNryP4J3jVmNHl0w5N", "s3cr3tPass",
        ];
        std::fs::write(run.path().join("serve.log"), format!(
            "Relay minute (frames/bytes) ses_mine total=1\n\
             Kuvo could not start coding-agent session ses_mine: {} in /Users/ada/Projects/shop\n\
             Kuvo could not start coding-agent session ses_other: no\n\
             ses_mine: git said https://ada:{}@example.com/x.git with token={}\n\
             ses_mine: Authorization: Bearer {} password: \"{}\"\n",
            secrets[0], secrets[4], secrets[1], secrets[3], secrets[2],
        )).unwrap();
        std::fs::write(run.path().join("keeper.log"), "Started 0.8.0 for C:\\Users\\Ada Lovelace\\kuvo\n").unwrap();
        let about = about(run.path(), "ses_mine", 5);
        assert_eq!(about.len(), 3, "{about:?}");
        assert!(about[0].starts_with("Kuvo could not start coding-agent session ses_…: "), "{about:?}");
        let all = latest(run.path(), 20);
        assert_eq!(all.len(), 5, "{all:?}");
        assert_eq!(all[0], "Started 0.8.0 for ~\\kuvo");
        assert_eq!(latest(run.path(), 1).len(), 1);
        for line in about.iter().chain(&all) {
            for secret in secrets { assert!(!line.contains(secret), "{line}"); }
            assert!(!line.to_lowercase().contains("ada") && !line.contains("Lovelace"), "{line}");
        }
    }

    #[test]
    fn a_line_cut_at_the_start_of_what_is_read_is_left_out() {
        let run = tempfile::tempdir().unwrap();
        let long = "x".repeat(LOOKS as usize);
        std::fs::write(run.path().join("serve.log"), format!("password={long}\nses_a: the engine stopped\n")).unwrap();
        assert_eq!(latest(run.path(), 5), ["ses_…: the engine stopped"]);
    }
}
