//! The setup may have more than one representation on disk. Box code must go
//! through kuvo_store::link even when it only wants one field of an older setup.
use std::{fs, path::Path};

#[test]
fn the_store_alone_names_the_link_file() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let owner = crates.join("kuvo_store/src/link.rs");
    let mut pending: Vec<_> = fs::read_dir(crates)
        .unwrap()
        .map(|entry| entry.unwrap().path().join("src"))
        .filter(|path| path.is_dir())
        .collect();
    let mut found = vec![];
    let name = regex::Regex::new(r#"(?:^|[^\w-])link\.json\b"#).unwrap();
    // A generic read through the old setup constant would also bypass the store.
    let direct = regex::Regex::new(
        r"(?:\.read|disk::read|read_json)(?:::[^()]*)?\((?:(?:crate::actor::)?LINK\b|[^;]*link::(?:PATH|NAME)\b)",
    ).unwrap();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                pending.push(path);
            } else if path != owner && !path.ends_with("declarations/kept/places.rs") && path.extension().is_some_and(|ext| ext == "rs") {
                for (i, line) in fs::read_to_string(&path).unwrap().lines().enumerate() {
                    if !line.trim_start().starts_with("//") && (name.is_match(line) || direct.is_match(line)) {
                        found.push(format!(
                            "{}:{}",
                            path.strip_prefix(crates).unwrap().display(),
                            i + 1
                        ));
                    }
                }
            }
        }
    }
    found.sort();
    assert!(
        found.is_empty(),
        "Use kuvo_store::link to read the setup:\n{}",
        found.join("\n")
    );
}
