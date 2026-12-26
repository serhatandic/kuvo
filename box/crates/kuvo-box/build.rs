//! What's new, for the What's New page: the repository's CHANGELOG.md from its newest version down
//! to 0.8.0, kept in the program (0.7 and earlier are only on GitHub). And the main thread's stack
//! on Windows.

use std::{env, fs, path::PathBuf};

fn main() {
    // Kuvo's own work runs on the main thread. Windows gives it 1 MiB, which a debug build's start
    // goes past; this is what it has on a Mac and Linux.
    if env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let msvc = env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
        println!("cargo:rustc-link-arg-bins={}", if msvc { "/STACK:8388608" } else { "-Wl,--stack,8388608" });
    }
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let changelog = manifest.join("../../../CHANGELOG.md");
    println!("cargo:rerun-if-changed={}", changelog.display());
    let news = match fs::read_to_string(&changelog) {
        Ok(text) => text
            .lines()
            .skip_while(|line| !line.starts_with("## "))
            .take_while(|line| !line.starts_with("## 0.7."))
            .collect::<Vec<_>>()
            .join("\n"),
        Err(error) => {
            println!("cargo:warning=What's New is empty: {} can't be read ({error}).", changelog.display());
            String::new()
        }
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    fs::write(out.join("news.md"), news).expect("what's new is written");
}
