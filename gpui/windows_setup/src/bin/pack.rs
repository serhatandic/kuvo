//! `kuvo-setup-pack <version> <folder> <file>`: packs a version of the app for the setup to carry
//! (`scripts/desktop-pc/build.ps1` runs it; it isn't shipped).

use std::{env, fs, io, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let words: Vec<String> = env::args().skip(1).collect();
    let [version, folder, file] = words.as_slice() else {
        eprintln!("usage: kuvo-setup-pack <version> <folder> <file>");
        return ExitCode::from(2);
    };
    let packed = fs::File::create(file).and_then(|to| kuvo_windows_setup::payload::pack(version, Path::new(folder), io::BufWriter::new(to)));
    if let Err(error) = packed {
        eprintln!("kuvo-setup-pack: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
