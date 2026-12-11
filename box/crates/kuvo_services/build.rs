//! Build the offline help corpus into the box, with the release it belongs to.
use std::{env, fs, path::PathBuf};

// (Inside this package: Cargo then tracks it against the checkout being built. Taken from
// outside, as box/help/map.rs, it was tracked by the absolute path of the checkout that built it
// first, so another checkout building in the same target folder ran that one's generator.)
#[path = "help_map.rs"]
mod map;

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for path in [
        "gpui/kuvo/src",
        "gpui/kuvo_ui/src",
        "box/crates/kuvo_services/src/settings",
        "box/crates/kuvo_protocol/src/settings_pages",
        "box/help",
        "box/crates/kuvo_services/src/marketplace",
        "box/crates/kuvo_agents/src/account_rows.rs",
        "box/crates/kuvo_work/src/queue/github/account_facts.rs",
        "box/crates/kuvo_engine/src/sessions.rs",
        "box/crates/kuvo_peers/src/manage.rs",
        "box/crates/kuvo_setup/src/preferences.rs",
        "box/crates/kuvo_setup/src/actor/instructions.rs",
    ] {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    println!("cargo:rerun-if-env-changed=KUVO_APP_VERSION");
    let version = env::var("KUVO_APP_VERSION").unwrap_or_else(|_| "dev".into());
    assert!(!version.trim().is_empty(), "empty KUVO_APP_VERSION");
    let map = map::generate(&root, &version);
    fs::write(out.join("app-map.json"), serde_json::to_vec(&map).unwrap()).unwrap();

    let mut docs = fs::read_dir(root.join("box/help/docs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect::<Vec<_>>();
    docs.sort();
    assert!(!docs.is_empty(), "no offline help documentation");
    let docs = docs
        .into_iter()
        .map(|path| {
            serde_json::json!({
                "page": path.file_stem().unwrap().to_str().unwrap(),
                "markdown": fs::read_to_string(&path).unwrap()
            })
        })
        .collect::<Vec<_>>();
    fs::write(
        out.join("help-docs.json"),
        serde_json::to_vec(&docs).unwrap(),
    )
    .unwrap();
}
