//! The release's notes, for What's New: the newest section of the repository's CHANGELOG.md
//! (Unreleased until a release renames it to its version), kept in the program.

use std::{env, fs, path::PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let changelog = manifest.join("../../../CHANGELOG.md");
    println!("cargo:rerun-if-changed={}", changelog.display());
    // The commit a release is built from, for crash reports (the release pipeline sets it).
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    if let Ok(commit) = env::var("GITHUB_SHA")
        && commit.len() >= 12
        && commit.bytes().all(|b| b.is_ascii_hexdigit())
    {
        println!("cargo:rustc-env=KUVO_BUILD_COMMIT={}", &commit[..12]);
    }
    let notes = match fs::read_to_string(&changelog) {
        Ok(text) => newest_section(&text),
        Err(error) => {
            println!("cargo:warning=What's New has no notes: {} can't be read ({error}).", changelog.display());
            String::new()
        }
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    fs::write(out.join("release-notes.md"), notes).expect("the release notes are written");
}

/// The first `## ` section, its heading line included.
fn newest_section(text: &str) -> String {
    let mut lines = text.lines().skip_while(|line| !line.starts_with("## "));
    let Some(heading) = lines.next() else { return String::new() };
    let body = lines.take_while(|line| !line.starts_with("## "));
    std::iter::once(heading).chain(body).collect::<Vec<_>>().join("\n")
}
