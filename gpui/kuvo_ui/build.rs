// Embed the checked-in models.dev snapshot without keeping a second list of provider IDs.
use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    let folder = "../assets/marks/providers";
    println!("cargo:rerun-if-changed={folder}");
    let mut ids = Vec::new();
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name();
        if let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".svg")) {
            ids.push(id.to_owned());
        }
    }
    ids.sort();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("providers.rs"), format!("provider_marks!({ids:?})"))
}
