//! Every program and library of the box that prints, and the desktop app, takes in `kuvo_log`'s macros: the standard ones
//! end the task where the line can't be written, as on a full disk.

use std::{
    fs,
    path::{Path, PathBuf},
};

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|kind| kind == "rs") {
            found.push(path);
        }
    }
}

fn code(file: &Path) -> String {
    let text = fs::read_to_string(file).unwrap();
    text.lines().filter(|line| !line.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n")
}

fn prints(code: &str) -> bool {
    ["println!", "print!", "dbg!"].iter().any(|name| code.contains(name))
}

#[test]
fn whatever_prints_carries_on_where_it_cannot_be_written() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let (mut roots, mut wrong) = (0, Vec::new());
    let app = crates.join("../../gpui/kuvo");
    for folder in fs::read_dir(crates).unwrap().map(|entry| entry.unwrap().path()).chain([app.clone()]) {
        let src = folder.join("src");
        if folder.ends_with("kuvo_log") || !src.is_dir() {
            continue;
        }
        let mut all = Vec::new();
        sources(&src, &mut all);
        let (mut programs, modules): (Vec<_>, Vec<_>) = all.into_iter().partition(|file| file.starts_with(src.join("bin")));
        if folder == app {
            // (Those beside the app only draw and measure it for us.)
            programs.clear();
        }
        for file in programs.iter().chain(&modules) {
            let code = code(file);
            // (`print!` and `dbg!` have no counterpart: nothing needs them.)
            for name in ["std::eprintln!", "std::println!", " print!", " eprint!", "dbg!"] {
                if code.contains(name) {
                    wrong.push(format!("{} uses {}", file.display(), name.trim()));
                }
            }
        }
        // A program in `src/bin` is a crate of its own; the modules belong to the library and the program beside them.
        let mut needed: Vec<_> = programs.into_iter().filter(|file| prints(&code(file))).collect();
        if modules.iter().any(|file| prints(&code(file))) {
            needed.extend(["lib.rs", "main.rs"].map(|name| src.join(name)).into_iter().filter(|root| root.is_file()));
        }
        for root in needed {
            roots += 1;
            if !code(&root).contains("#[macro_use]\nextern crate kuvo_log;") {
                wrong.push(format!("{} needs `#[macro_use] extern crate kuvo_log;` on two lines", root.display()));
            }
        }
    }
    assert!(roots > 10, "the crates' roots were found");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
