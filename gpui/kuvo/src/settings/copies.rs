//! What your other computers' own Settings pages last said, kept on this device: one that's asleep
//! or away shows its page from here, also after the app restarts or updates, without being woken or
//! asked. A box can't keep it: the app reads each computer's pages from that computer itself, so no
//! other box ever sees them.
//!
//! In the app's own folder, `settings-pages/<computer>/<tab>.json` and `sections.json`, as the box
//! answered them. A file is written only where the answer is another than the one kept (else only
//! its time moves on), is never above [`MOST`], and goes with its computer. One that can't be read,
//! or that a newer app wrote, is as if there were none. Only what a computer's tabs say is kept:
//! never the Vault, accounts or anything typed.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kuvo_box::BoxClient;
use kuvo_box::settings_pages::{Section, Tab};
use serde_json::{Value, json};

use super::layout;

/// The folder's name, in the app's own.
pub const FOLDER: &str = "settings-pages";
/// The most one tab's copy takes.
const MOST: usize = 256 * 1024;
const VERSION: u64 = 1;
const SECTIONS: &str = "sections";

/// Where the copies are (none: nothing is kept, as in most tests).
#[derive(Clone, Default)]
pub struct Copies {
    folder: Option<PathBuf>,
}

impl gpui::Global for Copies {}

/// What's kept of one computer.
pub(crate) struct Copy {
    pub sections: Vec<Section>,
    pub tabs: Vec<Tab>,
    /// When the oldest of them was last read (ms since 1970).
    pub read_at: f64,
}

/// Keeps the copies in `folder` from now on.
pub fn init(folder: Option<PathBuf>, cx: &mut gpui::App) {
    cx.set_global(Copies { folder });
}

/// Part of what a computer said is still being read there: not a page to show later.
fn unfinished(said: &Value) -> bool {
    match said {
        Value::Object(fields) => fields.iter().any(|(name, value)| match name.as_str() {
            "busy" => !matches!(value, Value::Null | Value::Bool(false)),
            "timedOut" | "measuring" => value == &Value::Bool(true),
            "state" => value == "going",
            _ => unfinished(value),
        }),
        Value::Array(values) => values.iter().any(unfinished),
        _ => false,
    }
}

impl Copies {
    pub(crate) fn of(cx: &gpui::App) -> Copies {
        cx.try_global::<Copies>().cloned().unwrap_or_default()
    }

    /// The folder of the computer `key` (none for what isn't a key: it would name another place).
    fn computer(&self, key: &str) -> Option<PathBuf> {
        let plain = !key.is_empty() && key.len() <= 128 && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
        self.folder.as_ref().filter(|_| plain).map(|folder| folder.join(key))
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        self.computer(key).is_some_and(|folder| folder.join(format!("{}.json", layout::FIRST_TAB)).exists())
    }

    pub(crate) fn keeps(&self) -> bool {
        self.folder.is_some()
    }

    pub(crate) fn keep_sections(&self, key: &str, sections: &[Section]) {
        self.keep(key, SECTIONS, json!(sections));
    }

    /// Whether it's a whole page, to be kept.
    pub(crate) fn keep_tab(&self, key: &str, tab: &Tab) -> bool {
        let whole = layout::tab_called(&tab.id).is_some() && !tab.raw().is_empty() && !tab.raw().iter().any(unfinished);
        if whole {
            self.keep(key, &tab.id, json!(tab.raw()));
        }
        whole
    }

    /// Reads the pages of the computer `key`, for one never opened here. (Not Storage: asking for
    /// it has its computer measure everything Kuvo takes there.)
    pub(crate) fn read_once(&self, key: &str, client: &BoxClient) -> kuvo_box::Result<()> {
        client.connect()?;
        self.keep_sections(key, &client.settings_sections()?);
        for tab in layout::TABS.iter().filter(|tab| tab.id != "storage") {
            // (Part of it may still be read there: a few tries, then as it's opened.)
            for _ in 0..4 {
                let said = client.settings_tab(tab.id)?;
                if self.keep_tab(key, &said) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(said.retry_after.unwrap_or(1000).min(2000)));
            }
        }
        Ok(())
    }

    fn keep(&self, key: &str, name: &str, said: Value) {
        let Some(folder) = self.computer(key) else { return };
        let path = folder.join(format!("{name}.json"));
        let bytes = json!({ "version": VERSION, "sections": said }).to_string().into_bytes();
        if bytes.len() > MOST {
            // (An older one would say what no longer holds.)
            let _ = std::fs::remove_file(path);
            return;
        }
        if std::fs::read(&path).is_ok_and(|kept| kept == bytes) {
            let _ = std::fs::File::options().write(true).open(&path).and_then(|file| file.set_modified(SystemTime::now()));
            return;
        }
        // (Whole or not at all: the app may stop as it writes.)
        let beside = path.with_extension("json.new");
        let written = kuvo_box::boxes::write_private(&beside, &bytes).and_then(|()| std::fs::rename(&beside, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(beside);
        }
    }

    /// What's kept of the computer `key`: none without its list of sections and a tab.
    pub(crate) fn read(&self, key: &str) -> Option<Copy> {
        let folder = self.computer(key)?;
        let (sections, _) = read_file(&folder.join(format!("{SECTIONS}.json")))?;
        let mut read_at = f64::MAX;
        let tabs: Vec<Tab> = layout::TABS.iter().filter_map(|tab| {
            let (said, at) = read_file(&folder.join(format!("{}.json", tab.id)))?;
            let tab = serde_json::from_value(json!({ "id": tab.id, "sections": said })).ok()?;
            read_at = read_at.min(at);
            Some(tab)
        }).collect();
        let sections = serde_json::from_value(sections).ok()?;
        (!tabs.is_empty()).then_some(Copy { sections, tabs, read_at })
    }

    /// Only the computers `keys` are yours now: what's kept of any other goes.
    pub(crate) fn keep_only<'a>(&self, keys: impl Iterator<Item = &'a str>) {
        let Some(folder) = &self.folder else { return };
        let Ok(kept) = std::fs::read_dir(folder) else { return };
        let keys: Vec<&str> = keys.collect();
        for entry in kept.flatten() {
            if entry.file_name().to_str().is_some_and(|name| !keys.contains(&name)) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// A copy's content and when it was last read, where this app can read it.
fn read_file(path: &Path) -> Option<(Value, f64)> {
    let facts = std::fs::metadata(path).ok().filter(|facts| facts.len() <= MOST as u64)?;
    let mut kept: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if kept["version"] != json!(VERSION) || !kept["sections"].is_array() {
        return None;
    }
    let at = facts.modified().ok()?.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_millis() as f64;
    Some((kept["sections"].take(), at))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(line: Value) -> Tab {
        serde_json::from_value(json!({ "id": "overview", "sections": [{ "id": "computer", "title": "Sandbox", "groups": [{ "id": "now", "title": "", "rows": [line] }] }] })).unwrap()
    }

    #[test]
    fn a_copy_is_written_only_when_it_changed_and_goes_with_its_computer() {
        let folder = tempfile::tempdir().unwrap();
        let copies = Copies { folder: Some(folder.path().join(FOLDER)) };
        let sections: Vec<Section> = serde_json::from_value(json!([{ "id": "computer", "title": "Sandbox", "tab": "overview" }])).unwrap();
        let storage = |words: &str| tab(json!({ "id": "storage", "title": "Storage", "line": words, "kind": "open", "section": "storage", "newer": 1 }));
        copies.keep_sections("key_a", &sections);
        assert!(copies.read("key_a").is_none(), "no page of it yet");
        copies.keep_tab("key_a", &storage("61 GB free"));
        let path = folder.path().join(FOLDER).join("key_a/overview.json");
        let first = std::fs::read(&path).unwrap();
        assert!(String::from_utf8_lossy(&first).contains("newer"), "as the box said it, also what this app doesn't know");
        #[cfg(unix)]
        let file = { use std::os::unix::fs::MetadataExt; move |path: &Path| std::fs::metadata(path).unwrap().ino() };
        #[cfg(unix)]
        let before = file(&path);
        copies.keep_tab("key_a", &storage("61 GB free"));
        #[cfg(unix)]
        assert_eq!(file(&path), before, "said again: not written again");
        // Still being read there, or too much: the page kept is never half a page.
        for (field, value) in [("busy", json!("Reading…")), ("measuring", json!(true)), ("state", json!("going"))] {
            let row = json!({ "id": "storage", "title": "Storage", "kind": "status", (field): value });
            assert!(!copies.keep_tab("key_a", &tab(row)), "{field}");
            assert_eq!(std::fs::read(&path).unwrap(), first);
        }
        let copy = copies.read("key_a").unwrap();
        assert_eq!((copy.sections, copy.tabs[0].sections.len()), (sections, 1));
        assert!(copy.read_at > 0.);
        // A newer app's, or a broken one, is as if there were none.
        std::fs::write(&path, r#"{"version":2,"sections":[]}"#).unwrap();
        assert!(copies.read("key_a").is_none());
        std::fs::write(&path, "{").unwrap();
        assert!(copies.read("key_a").is_none());
        copies.keep_tab("key_a", &storage("60 GB free"));
        assert!(copies.read("key_a").is_some());
        copies.keep_tab("key_a", &storage(&"x".repeat(MOST)));
        assert!(copies.read("key_a").is_none(), "never above its limit");
        copies.keep_tab("key_a", &storage("60 GB free"));
        copies.keep_tab("../key_b", &storage("60 GB free"));
        assert!(!folder.path().join("key_b").exists());
        copies.keep_only(["key_c"].into_iter());
        assert!(!path.exists());
    }
}
