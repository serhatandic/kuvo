//! This test binary stands in for Bun: it records how it was run and
//! installs (or fails) as the scenario's environment says.

use kuvo_agents::runtime_packages::{Installer, Package, RuntimePackages};
use kuvo_os::platform::Environment;
use std::{ffi::OsString, fs, path::Path};

#[test]
#[ignore = "run only as the stand-in installer of a scenario"]
fn stand_in_bun() {
    let folder = std::env::current_dir().unwrap();
    let args = std::env::args().collect::<Vec<_>>();
    let ours = args.iter().position(|arg| arg == "--").map_or(&args[..], |at| &args[at + 1..]);
    let record = serde_json::json!({
        "args": ours,
        "lock": fs::read_to_string(folder.join("bun.lock")).ok(),
        "beBun": std::env::var("BUN_BE_BUN").ok(),
        "install": std::env::var("BUN_INSTALL").ok(),
        "cache": std::env::var("BUN_INSTALL_CACHE_DIR").ok(),
        "kept": std::env::var("KEPT").ok(),
        "manifest": serde_json::from_slice::<serde_json::Value>(
            &fs::read(folder.join("package.json")).unwrap()).unwrap(),
    });
    let log = std::env::var("STAND_IN_LOG").unwrap();
    let mut runs: Vec<serde_json::Value> = fs::read(&log)
        .ok()
        .map(|bytes| serde_json::from_slice(&bytes).unwrap())
        .unwrap_or_default();
    runs.push(record);
    fs::write(&log, serde_json::to_vec(&runs).unwrap()).unwrap();
    let cache = std::env::var("BUN_INSTALL_CACHE_DIR").unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::write(Path::new(&cache).join("downloaded"), "").unwrap();
    if std::env::var("STAND_IN_STALL").is_ok() {
        // A download that never finishes.
        std::thread::sleep(std::time::Duration::from_secs(600));
    }
    if std::env::var("STAND_IN_SLOW").is_ok() {
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    if std::env::var("STAND_IN_FAIL").is_ok() {
        eprintln!("error: GET https://registry.npmjs.org/@cursor%2fsdk - 404");
        std::process::exit(1);
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(folder.join("package.json")).unwrap()).unwrap();
    for (name, version) in manifest["dependencies"].as_object().unwrap() {
        let package = folder.join("node_modules").join(name);
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("package.json"),
            serde_json::json!({ "name": name, "version": version }).to_string(),
        )
        .unwrap();
    }
}

fn packages(root: &Path, extra: &[(&str, &str)]) -> RuntimePackages {
    let mut env: Environment = std::env::vars_os()
        .filter(|(name, _)| {
            ["SystemRoot", "WINDIR", "PATH"]
                .iter()
                .any(|key| name.eq_ignore_ascii_case(key))
        })
        .collect();
    env.insert("KEPT".into(), "yes".into());
    env.insert("STAND_IN_LOG".into(), root.join("runs.json").into());
    for (name, value) in extra {
        env.insert((*name).into(), (*value).into());
    }
    RuntimePackages::new(
        root.join("runtime"),
        root.join("bun"),
        Installer {
            lock: kuvo_agents::cursor::SDK_LOCK,
            program: std::env::current_exe().unwrap(),
            leading: ["--ignored", "--exact", "--nocapture", "--quiet", "stand_in_bun", "--"]
                .map(OsString::from)
                .to_vec(),
            env,
        },
    )
}

fn sdk(version: &str) -> Vec<Package> {
    vec![Package {
        name: "@cursor/sdk".into(),
        version: version.into(),
    }]
}

fn runs(root: &Path) -> Vec<serde_json::Value> {
    serde_json::from_slice(&fs::read(root.join("runs.json")).unwrap()).unwrap()
}

#[tokio::test]
async fn an_earlier_install_still_runs_while_the_registry_is_unavailable() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let blocked = packages(root, &[("STAND_IN_FAIL", "1")]);
    let wanted = sdk(kuvo_agents::cursor::SDK_VERSION);
    let agent = "cursor-1.6.0";
    let folder = blocked.folder(agent);
    let sdk_dir = folder.join("node_modules/@cursor/sdk");
    fs::create_dir_all(&sdk_dir).unwrap();
    fs::write(sdk_dir.join("package.json"), serde_json::json!({"version":wanted[0].version}).to_string()).unwrap();
    fs::write(sdk_dir.join("index.js"), "// working copy").unwrap();
    assert_eq!(blocked.ensure(agent, &wanted, true).await.unwrap(), folder);
    assert!(sdk_dir.join("index.js").exists());
    assert!(!blocked.has(agent, &wanted));
    assert!(blocked.ensure(agent, &sdk("0.0.1"), true).await.is_err());
    let available = packages(root, &[]);
    available.ensure(agent, &wanted, true).await.unwrap();
    assert!(available.has(agent, &wanted));
    assert!(!sdk_dir.join("index.js").exists());
    assert_eq!(runs(root).len(), 3);
}

#[tokio::test]
async fn an_existing_sdk_is_pinned_once_even_without_a_version_change() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let runtime = packages(root, &[]);
    let wanted = sdk(kuvo_agents::cursor::SDK_VERSION);
    let folder = runtime.folder("cursor");
    let installed = folder.join("node_modules/@cursor/sdk");
    fs::create_dir_all(&installed).unwrap();
    fs::write(installed.join("package.json"), serde_json::json!({"version":wanted[0].version}).to_string()).unwrap();

    for _ in 0..2 {
        runtime.ensure("cursor", &wanted, true).await.unwrap();
    }
    let log = runs(root);
    assert_eq!(log.len(), 1);
    let lock = fs::read_to_string(folder.join("bun.lock")).unwrap();
    assert_eq!(log[0]["lock"], lock);
    let tree: serde_json::Value = serde_json::from_str(&lock).unwrap();
    assert_eq!(tree["workspaces"][""]["dependencies"]["@cursor/sdk"], wanted[0].version);
    assert_eq!(tree["packages"]["@cursor/sdk"][0], format!("@cursor/sdk@{}", wanted[0].version));
    for package in tree["packages"].as_object().unwrap().values() {
        assert!(package[3].as_str().unwrap().starts_with("sha512-"));
    }
    fs::write(folder.join("bun.lock"), "{}").unwrap();
    runtime.ensure("cursor", &wanted, true).await.unwrap();
    assert_eq!(runs(root).len(), 2, "the lock changed");
}

#[tokio::test]
async fn an_agents_packages_install_once_in_its_own_folder() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let packages = packages(root, &[]);
    assert!(!packages.has("cursor", &sdk("1.0.35")));
    let wanted = sdk("1.0.35");
    let (first, second) = tokio::join!(
        packages.ensure("cursor", &wanted, true),
        packages.ensure("cursor", &wanted, false),
    );
    let folder = first.unwrap();
    assert_eq!(second.unwrap(), folder);
    assert_eq!(folder, root.join("runtime/cursor"));
    assert!(packages.has("cursor", &sdk("1.0.35")));
    // Two callers at once: one install.
    let runs = runs(root);
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!(
        run["args"],
        serde_json::json!(["install", "--frozen-lockfile", "--no-progress", "--silent"])
    );
    assert_eq!(run["beBun"], "1");
    assert_eq!(run["kept"], "yes");
    assert_eq!(run["install"], root.join("bun").to_str().unwrap());
    assert_eq!(run["cache"], root.join("bun").join("install").to_str().unwrap());
    assert_eq!(
        run["manifest"],
        serde_json::json!({"name":"kuvo-agents-runtime","private":true,
            "dependencies":{"@cursor/sdk":"1.0.35"}})
    );
    assert_eq!(
        fs::read_to_string(folder.join("package.json")).unwrap(),
        "{\n  \"name\": \"kuvo-agents-runtime\",\n  \"private\": true,\n  \"dependencies\": {\n    \"@cursor/sdk\": \"1.0.35\"\n  }\n}"
    );
    // The download cache goes once it's installed.
    assert!(!root.join("bun/install").exists());
    // Only the agent's folder is left beside it.
    let names = fs::read_dir(root.join("runtime"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names, [OsString::from("cursor")]);

    // A new version replaces the folder; without optional packages it says so.
    packages
        .ensure("cursor", &sdk("1.0.36"), false)
        .await
        .unwrap();
    assert!(packages.has("cursor", &sdk("1.0.36")));
    assert_eq!(
        self::runs(root)[1]["args"],
        serde_json::json!(["install", "--frozen-lockfile", "--no-progress", "--silent", "--omit", "optional"])
    );
    packages.reset("cursor").unwrap();
    assert!(!root.join("runtime/cursor").exists());
    packages.reset("cursor").unwrap();
}

/// Each use of an agent makes its own `RuntimePackages`: they still install one at a time.
#[tokio::test]
async fn two_uses_of_an_agent_at_once_share_one_install() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let (one, two) = (packages(root, &[("STAND_IN_SLOW", "1")]), packages(root, &[("STAND_IN_SLOW", "1")]));
    let wanted = sdk("1.0.35");
    let (first, second) = tokio::join!(one.ensure("cursor", &wanted, true), async {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        two.ensure("cursor", &wanted, true).await
    });
    first.unwrap();
    second.unwrap();
    assert_eq!(runs(root).len(), 1);
}

#[tokio::test]
async fn a_failed_install_says_why_and_leaves_the_last_one() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    packages(root, &[])
        .ensure("cursor", &sdk("1.0.35"), true)
        .await
        .unwrap();
    // What an interrupted install left is cleared before the next.
    fs::create_dir_all(root.join("runtime/.cursor-installing-old/node_modules")).unwrap();
    let failing = packages(root, &[("STAND_IN_FAIL", "1")]);
    let error = failing
        .ensure("cursor", &sdk("1.0.36"), true)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Couldn't download what the agent needs (@cursor/sdk): error: GET https://registry.npmjs.org/@cursor%2fsdk - 404"
    );
    assert!(failing.has("cursor", &sdk("1.0.35")));
    // What it loaded so far stays for the next try, and goes once that's done.
    assert!(root.join("bun/install").exists());
    let names = fs::read_dir(root.join("runtime"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names, [OsString::from("cursor")]);
    packages(root, &[]).ensure("cursor", &sdk("1.0.36"), true).await.unwrap();
    assert!(!root.join("bun/install").exists());
}

#[tokio::test]
async fn an_install_that_stands_still_stops_and_the_next_one_runs() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    packages(root, &[])
        .ensure("cursor", &sdk("1.0.35"), true)
        .await
        .unwrap();
    let stalled = packages(root, &[("STAND_IN_STALL", "1")])
        .standing_still(std::time::Duration::from_secs(1));
    let error = stalled
        .ensure("cursor", &sdk("1.0.36"), true)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(
        error.to_string(),
        "Downloading what the agent needs (@cursor/sdk) stopped moving. Try again."
    );
    // The last install is still there, and the agent's turn is free for the next.
    assert!(stalled.has("cursor", &sdk("1.0.35")));
    packages(root, &[])
        .ensure("cursor", &sdk("1.0.36"), true)
        .await
        .unwrap();
    assert!(stalled.has("cursor", &sdk("1.0.36")));
}
