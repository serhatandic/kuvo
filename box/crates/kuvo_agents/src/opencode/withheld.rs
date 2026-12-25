//! What Kuvo gives its own OpenCode server and nothing that server starts may have.
//!
//! The settings have the key to Kuvo's tools, and the password opens the server. OpenCode reads
//! them once, as it starts, but passes its whole environment on to every program: commands, MCP
//! servers, formatters. Its hook for a command's environment (`shell.create.before`) covers
//! commands alone, and only once that folder's plugins run. So a small plugin of Kuvo's, named in
//! those settings, takes them out of the server's own environment, for all of it at once. The
//! server isn't used until that has run (`Inner::withhold`).

use std::{io, path::Path};

use serde_json::Value;

const NAMES: [&str; 5] = [
    "OPENCODE_CONFIG_CONTENT",
    "OPENCODE_PASSWORD",
    "OPENCODE_SERVER_PASSWORD",
    "OPENCODE_USERNAME",
    "OPENCODE_SERVER_USERNAME",
];

const ID: &str = "kuvo-code.withheld";
const PLACE: &str = "run/agents/opencode-plugin";

/// Writes the plugin, and gives its name for the server's settings (OpenCode takes a folder).
pub(super) fn plugin(home: &Path) -> io::Result<String> {
    let folder = home.join(PLACE);
    kuvo_store::files::create_private_dirs(&folder)?;
    let names = serde_json::to_string(&NAMES)?;
    for (name, text) in [
        ("package.json", r#"{"name":"kuvo-code-withheld","type":"module","main":"./index.js","exports":{".":"./index.js","./server":"./index.js"}}"#.to_owned()),
        ("index.js", format!("// Kuvo writes this: changes here don't last.\nexport default {{\n  id: \"{ID}\",\n  setup: async () => {{\n    for (const name of {names}) delete process.env[name]\n  }},\n}}\n")),
    ] {
        let file = folder.join(name);
        // (A running server watches it: only what changed is written.)
        if std::fs::read(&file).ok().as_deref() != Some(text.as_bytes()) {
            kuvo_store::files::write_atomic(&file, text.as_bytes())?;
        }
    }
    reqwest::Url::from_file_path(&folder).map(String::from)
        .map_err(|()| io::Error::other("The folder of Kuvo's plugin has no address."))
}

/// Whether it has run, from the server's list of plugins: none while it's still loading.
pub(super) fn ran(plugins: &Value) -> Option<Result<(), String>> {
    let status = |plugin: &Value| plugin["state"]["status"].as_str().map(str::to_owned);
    plugins["data"].as_array()?.iter().find_map(|plugin| {
        if plugin["id"] == ID && status(plugin).as_deref() == Some("active") {
            return Some(Ok(()));
        }
        let ours = plugin["id"] == ID
            || plugin["source"]["path"].as_str().is_some_and(|path| path.replace('\\', "/").contains(PLACE));
        (ours && status(plugin).as_deref() == Some("failed"))
            .then(|| Err(plugin["state"]["error"].to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn its_plugin_is_named_by_its_folder_and_known_once_it_ran() {
        let home = tempfile::Builder::new().prefix("a home").tempdir().unwrap();
        let named = plugin(home.path()).unwrap();
        assert_eq!(reqwest::Url::parse(&named).unwrap().to_file_path().unwrap(), home.path().join(PLACE));
        let text = std::fs::read_to_string(home.path().join(PLACE).join("index.js")).unwrap();
        assert!(NAMES.iter().all(|name| text.contains(name)));
        let list = |own: Value| json!({"data": [{"id": "opencode.agent", "source": "builtin", "state": {"status": "active"}}, own]});
        assert_eq!(ran(&list(json!({"id": "persons", "source": {"path": "/x"}, "state": {"status": "failed"}}))), None);
        assert_eq!(ran(&list(json!({"id": ID, "state": {"status": "active"}}))), Some(Ok(())));
        let failed = json!({"source": {"path": home.path().join(PLACE).join("index.js")}, "state": {"status": "failed", "error": "no"}});
        assert_eq!(ran(&list(failed)), Some(Err("\"no\"".into())));
    }
}
