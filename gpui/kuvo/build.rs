//! Every system: the commit the app is built from. Windows: the app's own icon and version, in its
//! program (its manifest comes with GPUI). Windows shows them for `kuvo.exe` in the taskbar, Task
//! Manager and its links.

fn main() {
    println!("cargo::rerun-if-env-changed=KUVO_APP_VERSION");
    // The commit a release is built from, its first 12 digits (scripts/release.sh checks the app carries it).
    println!("cargo::rerun-if-env-changed=GITHUB_SHA");
    let commit = std::env::var("GITHUB_SHA").ok().filter(|commit| commit.len() >= 12 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()));
    println!("cargo::rustc-env=KUVO_BUILD_COMMIT={}", commit.as_deref().map_or("development", |commit| &commit[..12]));
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = std::env::var("KUVO_APP_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into());
    // (A file's version is four numbers: 0.8.0-beta.61 is 0.8.0.61, and its words are said whole.)
    let mut numbers = version.split(['.', '-']).filter_map(|part| part.parse::<u16>().ok()).map(|number| number.to_string()).collect::<Vec<_>>();
    numbers.resize(4, "0".into());
    let from = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../windows_setup/resources");
    let script = std::fs::read_to_string(from.join("program.rc")).unwrap();
    let script = script.lines().filter(|line| !line.contains("program.manifest")).collect::<Vec<_>>().join("\n");
    let script = script.replace("@NUMBERS@", &numbers.join(",")).replace("@VERSION@", &version).replace("@SAYS@", "Kuvo");
    let file = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("kuvo.rc");
    std::fs::write(&file, script).unwrap();
    embed_resource::compile_for(&file, ["kuvo"], embed_resource::ParamsIncludeDirs([&from])).manifest_optional().unwrap();
    println!("cargo::rerun-if-changed={}", from.display());
}
