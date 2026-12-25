//! The files long outputs are kept in (`run/agents/tool-results/<conversation>`): private to the
//! person, each conversation's apart, so it reads its own without asking and no other's.

use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

/// How long one stays: a conversation often goes on days later, and still names it.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// The most all of them take together; the oldest go first.
const ALL: u64 = 200 << 20;
/// The largest one kept.
const LARGEST: u64 = 32 << 20;
/// They're looked through again after this long, or once this much was saved.
const EVERY: Duration = Duration::from_secs(60 * 60);
const EVERY_BYTES: u64 = 20 << 20;

/// The folder of them all.
pub(crate) fn root(home: &Path) -> PathBuf {
    home.join("run/agents/tool-results")
}

/// Where the outputs of the conversation `session` are. None for a name that isn't one.
pub(crate) fn folder(root: &Path, session: &str) -> Option<PathBuf> {
    let named = !session.is_empty()
        && session.len() <= 128
        && session.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    named.then(|| root.join(session))
}

/// Saves one, in the conversation's folder where it's known whose it is. `kind` begins its name.
pub(crate) fn save(root: &Path, session: Option<&str>, kind: &str, data: &[u8], plain: bool) -> io::Result<PathBuf> {
    if data.len() as u64 > LARGEST {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let folder = session.and_then(|session| folder(root, session)).unwrap_or_else(|| root.to_owned());
    kuvo_store::files::private_folder(root)?;
    kuvo_store::files::private_folder(&folder)?;
    // (Its name is given once it's whole: a full disk leaves no half of one.)
    let mut draft = tempfile::Builder::new().prefix(".draft-").tempfile_in(&folder)?;
    draft.write_all(data)?;
    let mut name = [0; 12];
    getrandom::fill(&mut name).map_err(io::Error::other)?;
    let file = folder.join(format!("{kind}-{}.{}", hex::encode(name), if plain { "txt" } else { "json" }));
    draft.persist(&file).map_err(|error| error.error)?;
    if sweep_due(data.len() as u64) {
        sweep(root);
    }
    Ok(file)
}

fn sweep_due(saved: u64) -> bool {
    static LAST: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let since = last.map_or(0, |(_, bytes)| bytes) + saved;
    let due = since >= EVERY_BYTES || last.is_none_or(|(at, _)| at.elapsed() >= EVERY);
    *last = Some(if due { (Instant::now(), 0) } else { (last.map_or_else(Instant::now, |(at, _)| at), since) });
    due
}

/// Lets go of the old ones, and of the oldest where they take too much.
pub(crate) fn sweep(root: &Path) {
    sweep_to(root, SystemTime::now(), ALL);
}

fn sweep_to(root: &Path, now: SystemTime, most: u64) {
    // (Never through a link.)
    let list = |folder: &Path| {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.filter_map(|entry| Some((entry.path(), entry.path().symlink_metadata().ok()?))).collect::<Vec<_>>()
    };
    let (folders, mut files): (Vec<_>, Vec<_>) = list(root).into_iter().partition(|(_, meta)| meta.is_dir());
    files.extend(folders.iter().flat_map(|(folder, _)| list(folder)));
    let mut files = files
        .into_iter()
        .filter(|(_, meta)| meta.is_file())
        .map(|(path, meta)| (meta.modified().unwrap_or(now), meta.len(), path))
        .collect::<Vec<_>>();
    // The newest first: what's kept fits.
    files.sort_by_key(|file| std::cmp::Reverse(file.0));
    let mut kept = 0;
    for (at, size, path) in files {
        kept += size;
        if kept > most || now.duration_since(at).is_ok_and(|age| age >= KEPT) {
            let _ = fs::remove_file(path);
        }
    }
    for (folder, _) in folders {
        // (Only an empty one goes.)
        let _ = fs::remove_dir(folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_is_whole_private_and_in_its_conversations_folder() {
        let home = tempfile::tempdir().unwrap();
        let root = root(home.path());
        let files = std::thread::scope(|scope| {
            let saving = (0..8).map(|n| scope.spawn({
                let root = &root;
                move || save(root, Some("ses_one"), "output", format!("output {n}").as_bytes(), true).unwrap()
            })).collect::<Vec<_>>();
            saving.into_iter().map(|saved| saved.join().unwrap()).collect::<Vec<_>>()
        });
        for (n, file) in files.iter().enumerate() {
            assert_eq!(fs::read_to_string(file).unwrap(), format!("output {n}"));
            assert_eq!(file.parent(), folder(&root, "ses_one").as_deref());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
                assert_eq!(file.parent().unwrap().metadata().unwrap().permissions().mode() & 0o077, 0);
            }
        }
        for odd in ["", "..", "a/b", "a\\b"] {
            assert_eq!(folder(&root, odd), None, "{odd:?}");
        }
    }

    #[test]
    fn they_stay_a_week_and_the_oldest_go_first() {
        let home = tempfile::tempdir().unwrap();
        let root = root(home.path());
        let now = SystemTime::now();
        let days = |days: u64| now - Duration::from_secs(days * 24 * 60 * 60);
        let put = |session: &str, name: &str, at: SystemTime| {
            let folder = root.join(session);
            std::fs::create_dir_all(&folder).unwrap();
            let file = folder.join(name);
            std::fs::write(&file, [b'x'; 100]).unwrap();
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(at).unwrap();
            file
        };
        // (An earlier Kuvo kept answers beside the folders.)
        let [old, earlier] = [put("ses_old", "a", days(8)), put(".", "answer-x.txt", days(7))];
        let [third, second, first] = [put("ses_a", "3", days(3)), put("ses_b", "2", days(2)), put("ses_a", "1", days(1))];
        sweep_to(&root, now, 1_000);
        assert!(!old.exists() && !earlier.exists() && !old.parent().unwrap().exists());
        assert!(third.exists() && second.exists() && first.exists());
        sweep_to(&root, now, 250);
        assert!(!third.exists() && second.exists() && first.exists());
    }
}
