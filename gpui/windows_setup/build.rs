//! The setup's and the launcher's icon, version and manifest, and the app the setup carries:
//! `KUVO_SETUP_PAYLOAD`, a file `kuvo-setup-pack` made. Without it (a check, a test) the setup is
//! built carrying nothing, and says so when it's run.

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo::rustc-check-cfg=cfg(carries_the_app)");
    for name in ["KUVO_SETUP_PAYLOAD", "KUVO_APP_VERSION"] {
        println!("cargo::rerun-if-env-changed={name}");
    }
    if let Some(payload) = env::var_os("KUVO_SETUP_PAYLOAD") {
        println!("cargo::rerun-if-changed={}", PathBuf::from(payload).display());
        println!("cargo::rustc-cfg=carries_the_app");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = env::var("KUVO_APP_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into());
    // (A file's version is four numbers: 0.8.0-beta.61 is 0.8.0.61, and its words are said whole.)
    let mut numbers = version.split(['.', '-']).filter_map(|part| part.parse::<u16>().ok()).map(|number| number.to_string()).collect::<Vec<_>>();
    numbers.resize(4, "0".into());
    let numbers = numbers.join(",");
    let from = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("resources");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (program, says) in [("KuvoSetup", "Kuvo Setup"), ("kuvo-launcher", "Kuvo")] {
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo::rustc-link-arg-bin={program}=/DEPENDENTLOADFLAG:0x800");
        }
        let script = fs::read_to_string(from.join("program.rc")).unwrap().replace("@NUMBERS@", &numbers).replace("@VERSION@", &version).replace("@SAYS@", says);
        let file = out.join(format!("{program}.rc"));
        fs::write(&file, script).unwrap();
        embed_resource::compile_for(&file, [program], embed_resource::ParamsIncludeDirs([&from])).manifest_required().unwrap();
    }
    // (The tests open the setup's window, whose controls are Windows' newer ones only with its manifest.)
    embed_resource::compile_for_tests(out.join("KuvoSetup.rc"), embed_resource::ParamsIncludeDirs([&from])).manifest_required().unwrap();
    println!("cargo::rerun-if-changed=resources");
}
