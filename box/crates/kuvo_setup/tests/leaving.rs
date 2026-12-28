// Remove Kuvo from a computer (#5111): what each choice removes and what stays, in a scratch
// account of its own. Real: the removal, git, the files. Stand-ins: `security`, `secret-tool`,
// `codex` and `defaults` in the scratch's tools folder, which note how they were asked (`codex`
// never is: Kuvo never signs an agent out); the real
// Keychain, keyring, crontab and LaunchAgents are never reached (`Places::scratch` refuses the
// account's real home). The startup entries' removal is the keeper's, each system's own; here it's
// a stand-in that notes it was asked, so the order (nothing runs, then startup, then files) shows.

#![cfg(unix)]

#[path = "../../../test/program.rs"]
mod test_program;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use kuvo_os::platform::{Account, Platform};
use kuvo_setup::leaving::{self, Choice, Places};

struct Scratch {
    _root: tempfile::TempDir,
    account: PathBuf,
}

impl Scratch {
    /// An account with Kuvo in it: sessions and settings, sign-ins Kuvo holds in its folder, two
    /// accounts Kuvo added (Claude Code's and Codex's), and the stand-in tools.
    fn new() -> Scratch {
        let root = tempfile::tempdir().unwrap();
        let account = root.path().canonicalize().unwrap().join("sam");
        let home = account.join(".kuvo-code");
        for (file, text) in [
            ("run/serve.needed", ""),
            ("bots/bot_a/bot.json", "{}"),
            ("box/settings.json", "{}"),
            ("data/opencode/auth.json", "{\"anthropic\":{}}"),
            ("agents/claude/accounts/a1b2c3d4/.credentials.json", "{}"),
            ("agents/claude/tokens/a1b2c3d4.json", "{}"),
            ("agents/codex/accounts/c3d4e5f6/auth.json", "{}"),
            ("agents/antigravity/profile/oauth_creds.json", "{}"),
            ("keys/KUVO_KEY_GITHUB", "secret"),
            ("integrations/linear.json", "{}"),
            ("box/vault/key.json", "{}"),
        ] {
            write(&home.join(file), text);
        }
        let tools = account.join("tools");
        fs::create_dir_all(&tools).unwrap();
        for tool in ["security", "secret-tool", "codex", "defaults"] {
            // (Each notes how it was asked; `security` finds nothing more to delete.)
            let exit = if tool == "security" { 44 } else { 0 };
            let script = format!(
                "#!/bin/sh\necho \"{tool} $* CODEX_HOME=${{CODEX_HOME:-}}\" >> \"{}\"\nexit {exit}\n",
                account.join("tools.log").display()
            );
            let path = tools.join(tool);
            test_program::write(&path, script).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // (Not Kuvo's: the agents' own sign-ins and a project.)
        write(&account.join(".claude/.credentials.json"), "{}");
        write(&account.join(".codex/auth.json"), "{}");
        Scratch { _root: root, account }
    }

    fn home(&self) -> PathBuf {
        self.account.join(".kuvo-code")
    }

    fn places(&self, platform: Platform) -> Places {
        Places::scratch(&self.account, platform).unwrap()
    }

    fn asked(&self) -> String {
        fs::read_to_string(self.account.join("tools.log")).unwrap_or_default()
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn git(folder: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The Keychain or keyring item Codex keeps a sign-in in, for its folder (as Codex names it).
fn codex_item(folder: &Path) -> String {
    use sha2::Digest;
    let real = folder.canonicalize().unwrap_or_else(|_| folder.to_owned());
    format!("cli|{}", &hex::encode(sha2::Sha256::digest(real.as_os_str().as_encoded_bytes()))[..16])
}

fn startup_noted(noted: &std::cell::Cell<bool>) -> impl FnMut() -> std::io::Result<()> + '_ {
    move || {
        noted.set(true);
        Ok(())
    }
}

#[test]
fn a_test_removal_refuses_the_real_home_folder() {
    let real = Account::current().unwrap().home;
    let refused = Places::scratch(&real, Platform::current()).unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
    // (Nor any folder the real home is in.)
    assert!(Places::scratch(Path::new("/"), Platform::current()).is_err());
}

#[test]
fn keep_data_signs_out_and_keeps_the_folder_for_a_reinstall() {
    let scratch = Scratch::new();
    let home = scratch.home();
    fs::write(home.join("run/set-up-on.json"), "{}").unwrap();
    let databases = ["data/opencode/opencode.db", "data/opencode-migration/private.db", "data/opencode-migration/kept.db"].map(|file| home.join(file));
    fs::create_dir_all(home.join("data/opencode-migration")).unwrap();
    for database in &databases {
        rusqlite::Connection::open(database).unwrap().execute_batch("CREATE TABLE credential(value TEXT); INSERT INTO credential VALUES('made up'); CREATE TABLE account(access_token TEXT); INSERT INTO account VALUES('made up')").unwrap();
    }
    let startup = std::cell::Cell::new(false);
    let report = leaving::finish(&scratch.places(Platform::Mac), Choice::Keep, None, &mut startup_noted(&startup)).unwrap();

    assert!(startup.get(), "its startup entries are removed");
    assert!(home.join("run/off").is_file(), "nothing starts it again");
    // What stays: sessions, bots, settings, the vault; the folder itself.
    for kept in ["bots/bot_a/bot.json", "box/settings.json", "box/vault/key.json"] {
        assert!(home.join(kept).is_file(), "{kept} stays");
    }
    // Which machine it was set up on goes: a reinstall notes it anew.
    assert!(!home.join("run/set-up-on.json").exists());
    // The sign-ins Kuvo holds in its folder go.
    for gone in [
        "data/opencode/auth.json",
        "agents/claude/accounts/a1b2c3d4/.credentials.json",
        "agents/claude/tokens",
        "agents/codex/accounts/c3d4e5f6/auth.json",
        "agents/antigravity/profile",
        "keys",
        "integrations",
    ] {
        assert!(!home.join(gone).exists(), "{gone} is signed out");
    }
    for database in &databases {
        let left: i64 = rusqlite::Connection::open(database).unwrap().query_row("SELECT (SELECT count(*) FROM credential) + (SELECT count(*) FROM account)", [], |row| row.get(0)).unwrap();
        assert_eq!(left, 0, "{}", database.display());
    }
    // Outside it: the Keychain's item for the Claude Code account Kuvo added (named after its
    // folder in Kuvo's), never the one Claude Code shares with the terminal; no agent's sign-out
    // is run. The vault's key and Kuvo Helper's keys stay with the vault.
    let asked = scratch.asked();
    let managed = home.join("agents/claude/accounts/a1b2c3d4");
    let digest = {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(managed.as_os_str().as_encoded_bytes()))
    };
    assert!(asked.contains(&format!("security delete-generic-password -s Claude Code-credentials-{}", &digest[..8])), "{asked}");
    assert!(!asked.contains("-s Claude Code-credentials CODEX_HOME"), "the terminal's own sign-in stays: {asked}");
    // Codex's item for the account Kuvo added, as Codex names it; never your own Codex's.
    assert!(asked.contains(&format!("security delete-generic-password -s Codex Auth -a {}", codex_item(&home.join("agents/codex/accounts/c3d4e5f6")))), "{asked}");
    assert!(!asked.contains(&codex_item(&scratch.account.join(".codex"))), "{asked}");
    assert!(!asked.lines().any(|line| line.starts_with("codex ")), "Kuvo never signs an agent out: {asked}");
    assert!(!asked.contains("kuvo-vault-"), "{asked}");
    assert!(asked.contains("-s run.kuvo.code.box.integrations"), "integration keys are sign-ins too: {asked}");
    assert!(!asked.contains("run.kuvo.code.box.vault") && !asked.contains("phone-link"), "{asked}");
    // The agents' own sign-ins are never touched.
    assert!(scratch.account.join(".claude/.credentials.json").is_file());
    assert!(scratch.account.join(".codex/auth.json").is_file());
    // What it did is noted in the folder it kept.
    let noted: serde_json::Value = serde_json::from_slice(&fs::read(home.join(leaving::KEPT)).unwrap()).unwrap();
    assert_eq!(noted["choice"], "keep");
    assert_eq!(report.signed_out, vec!["Claude Code account a1b2c3d4".to_owned(), "Codex account c3d4e5f6".to_owned(), "Integration keys".to_owned()]);
}

#[test]
fn all_data_erases_the_folder_and_what_kuvo_keeps_beside_it_on_a_mac() {
    let scratch = Scratch::new();
    let account = &scratch.account;
    let home = scratch.home();
    // The app's folders in ~/Library, and what Kuvo keeps beside its folder.
    let library = [
        "Library/Caches/run.kuvo.code/cache.db",
        "Library/Logs/Kuvo Code/app.log",
        "Library/WebKit/run.kuvo.code/data",
        "Library/HTTPStorages/run.kuvo.code/store",
        "Library/Preferences/run.kuvo.code.plist",
        "Library/Application Support/run.kuvo.code/old.json",
    ];
    let beside = [".kuvo-ssh/agent.sock", ".kuvo-ssh-ctl/c1", ".kuvo-code-adding", ".kuvo-code-adding.lock", ".kuvo-code-wipe.lock", ".kuvo-code-removal-receipts/last-setup-wipe"];
    for file in library.iter().chain(&beside) {
        write(&account.join(file), "x");
    }
    // Not Kuvo's: another app's cache, a project and its worktree in Kuvo's folder.
    write(&account.join("Library/Caches/com.other.app/cache.db"), "x");
    let project = account.join("projects/app");
    write(&project.join("README.md"), "hi");
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["-c", "user.name=t", "-c", "user.email=t@t", "add", "."]);
    git(&project, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one"]);
    let tree = home.join("data/opencode/worktree/a51f30/gentle-otter-2");
    fs::create_dir_all(tree.parent().unwrap()).unwrap();
    git(&project, &["worktree", "add", "-q", "-b", "kuvo/gentle-otter-2", tree.to_str().unwrap()]);

    let startup = std::cell::Cell::new(false);
    let report = leaving::finish(&scratch.places(Platform::Mac), Choice::All, None, &mut startup_noted(&startup)).unwrap();

    assert!(startup.get());
    assert!(!home.exists(), "Kuvo's folder is erased");
    for gone in library.iter().chain(&beside) {
        assert!(!account.join(gone).exists(), "{gone} goes");
    }
    assert!(!account.join(".kuvo-code-removal-receipts").exists(), "the receipts go once the erase is confirmed");
    assert!(report.removed.contains(&home));
    // Never touched: another app's folder, the project and its branch; git forgets the worktree.
    assert!(account.join("Library/Caches/com.other.app/cache.db").is_file());
    assert!(project.join("README.md").is_file());
    assert!(account.join(".claude/.credentials.json").is_file());
    assert!(git(&project, &["branch", "--list", "kuvo/gentle-otter-2"]).contains("kuvo/gentle-otter-2"));
    assert!(!git(&project, &["worktree", "list"]).contains("gentle-otter-2"));
    // The sign-ins outside the folder, signed out first: the vault's key, Kuvo Helper's keys.
    let asked = scratch.asked();
    assert!(asked.contains("security delete-generic-password -s kuvo-vault-"), "{asked}");
    for item in ["phone-link -a key", "phone-link -a secret", "phone-link -a sign", "vault ", "integrations "] {
        assert!(asked.contains(&format!("-s run.kuvo.code.box.{item}")), "{item}: {asked}");
    }
    assert!(asked.contains("defaults delete run.kuvo.code"), "{asked}");
}

#[test]
fn all_data_on_linux_clears_the_vault_key_in_the_keyring_and_leaves_library_alone() {
    let scratch = Scratch::new();
    let account = &scratch.account;
    write(&account.join("Library/Caches/run.kuvo.code/cache.db"), "x");
    write(&account.join(".kuvo-ssh-ctl/c1"), "x");
    leaving::finish(&scratch.places(Platform::Linux), Choice::All, None, &mut || Ok(())).unwrap();

    assert!(!scratch.home().exists());
    assert!(!account.join(".kuvo-ssh-ctl").exists());
    assert!(account.join("Library/Caches/run.kuvo.code/cache.db").is_file(), "a Mac's folders are a Mac's alone");
    let asked = scratch.asked();
    assert!(asked.contains("secret-tool clear service kuvo-vault vault kuvo-vault-"), "{asked}");
    assert!(!asked.contains("security"), "{asked}");
    assert!(asked.contains("secret-tool clear application rust-keyring service Codex Auth username cli|"), "the Codex account Kuvo added: {asked}");
    assert!(!asked.lines().any(|line| line.starts_with("codex ")), "{asked}");
}

/// The app as it's installed on Linux, with its key in the keyring: a stand-in that notes how it was
/// asked to forget it. (Installed as the box installs it, `kuvo_installed_app`.)
fn with_the_app(scratch: &Scratch) -> kuvo_installed_app::App {
    use kuvo_installed_app::linux::{Entries, put};
    let release = scratch.account.join("unpacked");
    for (file, text) in [
        ("kuvo", "#!/bin/sh\necho \"app $* HOME=$HOME\" >> \"$HOME/tools.log\"\n[ ! -e \"$HOME/locked\" ]\n"),
        ("launcher", "#!/bin/sh\n"),
        ("kuvo.png", "picture"),
        ("box-release/boxes.json", "{}"),
    ] {
        write(&release.join(file), text);
        fs::set_permissions(release.join(file), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let app = kuvo_installed_app::App::in_home(&scratch.account);
    put(&app, &Entries::new(&scratch.account, None), &release, "0.8.0", None, false, &std::sync::atomic::AtomicBool::new(false)).unwrap();
    write(&scratch.home().join("desktop/identity-keyring"), "secret-service");
    app
}

/// As on Windows, the app goes with Kuvo on either choice; what isn't Kuvo's stays.
#[test]
fn on_linux_the_app_goes_with_kuvo_and_nothing_else_does() {
    for choice in [Choice::Keep, Choice::All] {
        let scratch = Scratch::new();
        let account = &scratch.account;
        let app = with_the_app(&scratch);
        write(&account.join("projects/site/index.html"), "mine");
        write(&account.join(".local/bin/claude"), "an agent’s own program");
        write(&account.join(".local/share/applications/other.desktop"), "another app’s");
        let places = scratch.places(Platform::Linux);
        assert!(places.app_goes());
        let report = leaving::finish(&places, choice, None, &mut || Ok(())).unwrap();

        assert!(report.problems.is_empty() && report.removed.contains(&app.folder().to_owned()), "{report:?}");
        for gone in [".local/share/kuvo", ".local/share/applications/run.kuvo.code.desktop", ".local/share/icons/hicolor/512x512/apps/run.kuvo.code.png"] {
            assert!(!account.join(gone).exists(), "{gone}");
        }
        assert!(fs::symlink_metadata(account.join(".local/bin/kuvo")).is_err());
        assert!(scratch.asked().contains(&format!("app --forget-key HOME={}", account.display())), "{}", scratch.asked());
        for stays in ["projects/site/index.html", ".local/bin/claude", ".local/share/applications/other.desktop", ".claude/.credentials.json", ".codex/auth.json"] {
            assert!(account.join(stays).is_file(), "{stays}");
        }
        assert_eq!(scratch.home().join("bots/bot_a/bot.json").is_file(), choice == Choice::Keep);
        // (A Mac that was set up without the app has none to take away.)
        assert!(!scratch.places(Platform::Mac).app_goes());
    }
}

/// A removal that can't be done leaves the app too, to remove it from.
#[test]
fn on_linux_the_app_stays_where_the_removal_didnt_go_through() {
    let scratch = Scratch::new();
    let app = with_the_app(&scratch);
    assert!(leaving::finish(&scratch.places(Platform::Linux), Choice::All, None, &mut || Err(std::io::Error::other("the crontab can't be read"))).is_err());
    assert!(app.installed() && app.opens().is_some());
    assert!(!scratch.asked().contains("--forget-key"));
}

/// An app whose Kuvo was never set up goes alone, with its settings; one that has a Kuvo doesn't.
#[test]
fn on_linux_an_app_with_no_kuvo_behind_it_is_removed_alone() {
    let scratch = Scratch::new();
    let app = with_the_app(&scratch);
    let places = scratch.places(Platform::Linux);
    assert!(places.remove_app_alone(Choice::All).is_err() && app.installed(), "it's removed with its Kuvo");
    for entry in fs::read_dir(scratch.home()).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() != "desktop" {
            fs::remove_dir_all(entry.path()).unwrap();
        }
    }
    assert!(places.remove_app_alone(Choice::Keep).unwrap().problems.is_empty());
    assert!(!app.folder().exists() && scratch.home().join("desktop").is_dir(), "its settings are kept where that’s asked");
    with_the_app(&scratch);
    let report = places.remove_app_alone(Choice::All).unwrap();
    assert!(report.problems.is_empty(), "{report:?}");
    assert!(!app.folder().exists() && !scratch.home().exists());
}

#[test]
fn an_old_database_that_cant_be_cleared_doesnt_keep_the_rest_signed_in() {
    let scratch = Scratch::new();
    let home = scratch.home();
    write(&home.join("data/opencode-migration/private.db"), "not a database, whatever its name says");
    let _ = leaving::finish(&scratch.places(Platform::Mac), Choice::Keep, None, &mut startup_noted(&std::cell::Cell::new(false)));
    for gone in ["data/opencode/auth.json", "agents/claude/tokens", "agents/antigravity/profile", "keys", "integrations"] {
        assert!(!home.join(gone).exists(), "{gone} is signed out");
    }
}

/// What a removal couldn't take away is heard by who waits for it, on either choice, and the note of it
/// goes; meanwhile nothing else changes the app.
#[test]
fn on_linux_what_couldnt_be_removed_is_told_to_who_waits() {
    for choice in [Choice::Keep, Choice::All] {
        let scratch = Scratch::new();
        let app = with_the_app(&scratch);
        write(&scratch.account.join("locked"), "the keyring");
        let places = scratch.places(Platform::Linux);
        let removing = places.changing().unwrap();
        assert!(app.lock(std::time::Duration::ZERO).unwrap().is_none(), "an install waits");
        leaving::finish(&places, choice, None, &mut || Ok(())).unwrap();
        assert!(places.wait_ended(choice, std::time::Duration::ZERO).is_err(), "it isn’t over while its worker is at it");
        drop(removing);
        let left = places.wait_ended(choice, std::time::Duration::from_secs(5)).unwrap();
        assert!(matches!(&left[..], [one] if one.contains("app’s key")), "{left:?}");
        assert!(!scratch.account.join(".kuvo-code-removal-receipts").exists());
    }
}

/// A Mac's app in the account's own Applications, as it said it opens there; with what was opened of it before.
#[cfg(target_os = "macos")]
fn with_the_macs_app(scratch: &Scratch) -> PathBuf {
    let copy = |folder: &str| {
        let bundle = scratch.account.join(folder).join("Kuvo.app");
        write(&bundle.join("Contents/MacOS/Kuvo"), "the app");
        write(&bundle.join("Contents/Info.plist"), "<plist><dict><key>CFBundleIdentifier</key><string>run.kuvo.test.leaving</string><key>CFBundleShortVersionString</key><string>0.9.0</string><key>CFBundleExecutable</key><string>Kuvo</string></dict></plist>");
        bundle
    };
    copy("Downloads");
    let bundle = copy("Applications");
    kuvo_installed_app::App::mac(scratch.home().join("app")).note_bundle(&bundle).unwrap();
    bundle
}

/// On a Mac the app goes to the Trash on either choice, as the very last step, and only the copy that set
/// this Mac up; who waits for it hears that nothing is left.
#[cfg(target_os = "macos")]
#[test]
fn on_a_mac_the_app_goes_to_the_trash_last() {
    for choice in [Choice::Keep, Choice::All] {
        let scratch = Scratch::new();
        let app = with_the_macs_app(&scratch);
        let places = scratch.places(Platform::Mac);
        assert!(places.app_goes());
        let removing = places.changing().unwrap();
        let report = leaving::finish(&places, choice, None, &mut || {
            assert!(app.exists(), "it goes after everything else");
            Ok(())
        })
        .unwrap();
        assert!(report.problems.is_empty(), "{report:?}");
        assert!(!app.exists() && scratch.account.join(".Trash/Kuvo.app/Contents/MacOS/Kuvo").is_file());
        assert!(scratch.account.join("Downloads/Kuvo.app").exists(), "another copy isn't this one's");
        assert_eq!(scratch.home().join("bots/bot_a/bot.json").is_file(), choice == Choice::Keep);
        assert!(places.wait_ended(choice, std::time::Duration::ZERO).is_err(), "it isn’t over while its worker is at it, however long that takes");
        assert!(leaving::changing_on_a_mac(&scratch.home(), std::time::Duration::ZERO).unwrap().is_none(), "an install waits");
        drop(removing);
        assert_eq!(places.wait_ended(choice, std::time::Duration::from_secs(5)).unwrap(), Vec::<String>::new());
        // (What the app that was still open wrote meanwhile.)
        write(&scratch.home().join("desktop/window.json"), "{}");
        places.after_the_mac_app(choice).unwrap();
        assert_eq!(scratch.home().exists(), choice == Choice::Keep);
        // (Installed again meanwhile, somewhere else: what's there is the new one's.)
        write(&scratch.home().join("desktop/window.json"), "{}");
        kuvo_installed_app::App::mac(scratch.home().join("app")).note_bundle(&scratch.account.join("Downloads/Kuvo.app")).unwrap();
        places.after_the_mac_app(choice).unwrap();
        assert!(scratch.home().join("desktop/window.json").exists());
    }
}

/// One that can't be moved there stays, and that's said to who waits, with where it is.
#[cfg(target_os = "macos")]
#[test]
fn on_a_mac_an_app_that_cant_go_to_the_trash_is_said_to_stay() {
    for choice in [Choice::Keep, Choice::All] {
        let scratch = Scratch::new();
        let app = with_the_macs_app(&scratch);
        write(&scratch.account.join(".Trash"), "not a folder");
        let places = scratch.places(Platform::Mac);
        leaving::finish(&places, choice, None, &mut || Ok(())).unwrap();
        assert!(app.join("Contents/MacOS/Kuvo").is_file());
        assert_eq!(scratch.home().join("bots").exists(), choice == Choice::Keep, "all else went");
        let left = places.wait_ended(choice, std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(left, ["The app couldn’t be moved to the Trash: drag it there from your Applications folder to finish."]);
        assert!(!scratch.account.join(".kuvo-code-removal-receipts").exists());
    }
}

/// A removal that can't be done leaves the app where it is, to ask it from again.
#[cfg(target_os = "macos")]
#[test]
fn on_a_mac_the_app_stays_where_the_removal_didnt_go_through() {
    let scratch = Scratch::new();
    let app = with_the_macs_app(&scratch);
    assert!(leaving::finish(&scratch.places(Platform::Mac), Choice::All, None, &mut || Err(std::io::Error::other("launchd says no"))).is_err());
    assert!(app.exists() && scratch.home().join("bots").exists() && !scratch.account.join(".Trash").exists());
}

/// A server's account whose `~/.local/share` is root's: no app can be there, and Kuvo is removed.
#[test]
fn on_linux_kuvo_is_removed_where_the_apps_place_cant_be_written() {
    if kuvo_os::platform::effective_user_id() == Some(0) {
        return;
    }
    let scratch = Scratch::new();
    let share = scratch.account.join(".local/share");
    fs::create_dir_all(&share).unwrap();
    fs::set_permissions(&share, fs::Permissions::from_mode(0o500)).unwrap();
    let places = scratch.places(Platform::Linux);
    let removing = places.changing().unwrap();
    leaving::finish(&places, Choice::All, None, &mut || Ok(())).unwrap();
    drop(removing);
    assert!(places.wait_ended(Choice::All, std::time::Duration::from_secs(5)).unwrap().is_empty());
    fs::set_permissions(&share, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!scratch.home().exists());
}

/// Whether a kept Kuvo is added again with a code, and which: one whose adding wasn't finished needs the
/// code it had, however its link reads.
#[test]
fn a_kept_kuvo_is_added_again_until_thats_finished() {
    use leaving::Kept;
    let scratch = Scratch::new();
    let home = scratch.home();
    let link = |claim: serde_json::Value| write(&home.join("run/link.json"), &serde_json::json!({"installerClaim": claim, "joinWork": {}}).to_string());
    let note = |joining: bool| write(&home.join("run/removed.json"), &serde_json::json!({"choice": "keep", "removed": [], "signedOut": [], "kept": [], "problems": [], "joining": joining}).to_string());
    link(serde_json::json!({"adopted": true, "activationPending": true}));
    note(false);
    assert_eq!(leaving::kept(&home), Kept::Alone, "what its link says is from before it was removed");
    note(true);
    assert_eq!(leaving::kept(&home), Kept::Joining);
    link(serde_json::json!({"adopted": true, "credentialsPending": true}));
    assert_eq!(leaving::kept(&home), Kept::Joining);
    link(serde_json::json!({"adopted": false}));
    assert_eq!(leaving::kept(&home), Kept::Alone);
    assert!(kuvo_setup::installer::unfinished(&home, false), "its first code still counts once its time is over");
    link(serde_json::json!({"adopted": true}));
    assert!(!kuvo_setup::installer::unfinished(&home, false));
}

/// An All Data that stopped with Kuvo's folder set aside is finished from outside it, with the keys it
/// hadn't got to.
#[test]
fn on_linux_an_erase_that_was_cut_short_is_finished_with_its_keys() {
    let scratch = Scratch::new();
    let app = with_the_app(&scratch);
    let aside = scratch.account.join(".kuvo-code-removal-receipts/erase-removal-1");
    fs::create_dir_all(aside.parent().unwrap()).unwrap();
    fs::rename(scratch.home(), &aside).unwrap();
    let places = scratch.places(Platform::Linux);
    assert!(places.remove_app_alone(Choice::All).unwrap().problems.is_empty());
    assert!(!app.folder().exists() && !aside.parent().unwrap().exists());
    let asked = scratch.asked();
    assert!(asked.contains("secret-tool clear service kuvo-vault vault kuvo-vault-") && asked.contains("app --forget-key"), "{asked}");
}

#[test]
fn nothing_is_removed_while_kuvo_still_runs_here() {
    let scratch = Scratch::new();
    let home = scratch.home();
    // (A process of this test's own, recorded as Kuvo's keeper; stopped by its PID after.)
    let mut keeper = Command::new("sleep").arg("30").spawn().unwrap();
    write(&home.join("run/box.pid"), &keeper.id().to_string());
    // (The worker tells the keeper to stop for good first.)
    write(&home.join("run/off"), "");
    let startup = std::cell::Cell::new(false);
    let refused = leaving::finish(&scratch.places(Platform::Mac), Choice::All, None, &mut startup_noted(&startup));
    keeper.kill().unwrap();
    keeper.wait().unwrap();

    let error = refused.unwrap_err().to_string();
    assert!(error.contains("still running"), "{error}");
    assert!(!startup.get(), "its startup entries stay");
    assert!(home.join("data/opencode/auth.json").is_file(), "nothing was removed");
    assert!(scratch.asked().is_empty(), "nothing was signed out");
    assert!(!home.join("run/off").exists(), "Kuvo can start again and say why");
}

/// A crontab that can't be read, say: Kuvo is still there whole, so it can start again and say why.
#[test]
fn a_removal_whose_startup_entries_stay_leaves_kuvo_able_to_start() {
    let scratch = Scratch::new();
    let home = scratch.home();
    write(&home.join("run/off"), "");
    let refused = leaving::finish(&scratch.places(Platform::Linux), Choice::All, None, &mut || {
        assert!(home.join("run/off").is_file(), "nothing starts it while its entries are removed");
        Err(std::io::Error::other("the crontab can't be read"))
    });

    let error = refused.unwrap_err().to_string();
    assert_eq!(error, "Kuvo’s startup entries couldn’t be removed: the crontab can't be read. Nothing was deleted.");
    assert!(!home.join("run/off").exists(), "Kuvo can start again and say why");
    assert!(home.join("data/opencode/auth.json").is_file(), "nothing was removed");
    assert!(scratch.asked().is_empty(), "nothing was signed out");
}

/// The system names its errors by a code. That's never what a person is told.
#[test]
fn a_removal_the_system_stops_says_so_in_words() {
    for choice in [Choice::Keep, Choice::All] {
        let scratch = Scratch::new();
        let refused = leaving::finish(&scratch.places(Platform::Linux), choice, None, &mut || Err(std::io::Error::from_raw_os_error(1)));
        assert_eq!(refused.unwrap_err().to_string(), "Kuvo’s startup entries couldn’t be removed. Nothing was deleted.");
    }
    let scratch = Scratch::new();
    let job = leaving::Job { choice: Choice::All, after: 1, backup: None, left_setup: true, format_version: 1 };
    for code in [1, 13, 28, 5] {
        let error = std::io::Error::from_raw_os_error(code);
        for error in [std::io::Error::new(error.kind(), format!("run/off: {error}")), error] {
            assert!(leaving::give_up(&scratch.home(), &job, &error));
            let said = leaving::failed(&scratch.home()).unwrap();
            assert!(!said.contains("os error") && !said.contains("run/off") && said.ends_with(". This computer has left your setup already."), "{said}");
        }
    }
    // (What Kuvo says of one itself is what to do: that's told, whatever its kind and what's around it.)
    let job = leaving::Job { left_setup: false, ..job };
    for (kind, words) in [
        (std::io::ErrorKind::PermissionDenied, "Another program has something in Kuvo’s folder open. Close the terminals, then try again."),
        (std::io::ErrorKind::WouldBlock, "Kuvo is being installed or removed here already. Wait until that’s done, then try again."),
    ] {
        assert!(leaving::give_up(&scratch.home(), &job, &std::io::Error::other(std::io::Error::new(kind, words))));
        assert_eq!(leaving::failed(&scratch.home()).unwrap(), words);
    }
    assert!(leaving::told(&std::io::Error::other(std::io::Error::from_raw_os_error(13))).contains("Check that you own"), "the kind within counts");
}

/// An old daily-backup configuration cannot block a new removal.
#[test]
fn retired_daily_configuration_does_not_block_removal() {
    let scratch = Scratch::new();
    let config = scratch.home().join("backup/configuration.json");
    write(&config, r#"{"enabled":true}"#);
    let startup = std::cell::Cell::new(false);
    let result = leaving::finish(&scratch.places(Platform::Linux), Choice::All, None, &mut startup_noted(&startup));
    assert!(result.is_ok());
    assert!(startup.get());
}

/// An already journaled point remains a binding verification requirement.
#[test]
fn retired_daily_configuration_does_not_bypass_an_existing_removal_proof() {
    let scratch = Scratch::new();
    let point = serde_json::json!({
        "source":"b_AAAAAAAAAAAAAAAAAAAAAA","id":"2026-02-02T024000.000Z-wipe-0123456789abcdef","at":1_770_000_000_000_i64
    });
    let config = scratch.home().join("backup/configuration.json");
    write(&config, r#"{"enabled":true}"#);
    let startup = std::cell::Cell::new(false);
    let result = leaving::finish(&scratch.places(Platform::Linux), Choice::All, Some(&point), &mut startup_noted(&startup));
    assert!(result.is_err());
    assert!(!startup.get());
    assert!(scratch.home().join("data/opencode/auth.json").is_file());
    assert!(config.is_file());
}

/// Kuvo keeps what its coding agents' ended holders leave (their last output, their log, the record
/// of one that was killed): a computer that has ever run an agent can be removed all the same. Only
/// a holder that still runs stops it.
#[test]
fn only_a_live_agents_holder_stops_a_removal() {
    let scratch = Scratch::new();
    let hold = scratch.home().join("run/agents/hold");
    write(&hold.join("lifecycle.log"), "ended");
    write(&hold.join("evidence/0123456789ab.journal"), "its last output");
    let mut agent = Command::new("sleep").arg("30").spawn().unwrap();
    let process = kuvo_os::process::ProcessIdentity::read(agent.id()).unwrap().unwrap();
    let record = serde_json::json!({"proto": "hold/1", "id": "0123456789ac", "pid": agent.id(), "process": process});
    write(&hold.join("0123456789ac.json"), &record.to_string());
    let running = scratch.places(Platform::Linux).still_running().unwrap();
    agent.kill().unwrap();
    agent.wait().unwrap();

    assert_eq!(running, ["coding agents' processes"]);
    assert!(scratch.places(Platform::Linux).still_running().unwrap().is_empty(), "it was killed: its record is all that's left");
    // (One just starting has its journal before its record.)
    write(&hold.join("0123456789ad.journal"), "");
    assert_eq!(scratch.places(Platform::Linux).still_running().unwrap(), ["coding agents' processes"]);
}

/// A shell keeper waits until the removal is over: it isn't Kuvo still running.
#[test]
fn a_keeper_that_waits_doesnt_stop_a_removal() {
    let scratch = Scratch::new();
    write(&scratch.home().join("run/box.pid"), &std::os::unix::process::parent_id().to_string());
    let mut places = scratch.places(Platform::Linux);
    assert_eq!(places.still_running().unwrap(), ["keeper"]);
    places.keeper_waits = true;
    assert!(places.still_running().unwrap().is_empty());
}

/// A removal its worker gives up on isn't asked any more: the next sheet says why, Kuvo can start.
#[test]
fn a_removal_given_up_on_says_why_and_is_over() {
    let scratch = Scratch::new();
    let home = scratch.home();
    let job = leaving::Job { choice: Choice::All, after: 1, backup: None, left_setup: false, format_version: 1 };
    job.write(&home).unwrap();
    leaving::note_asked(&home, Some(Choice::All)).unwrap();
    write(&home.join("run/off"), "");
    assert!(leaving::give_up(&home, &job, &std::io::Error::other("the crontab can't be read")), "its folder is there to start");
    assert_eq!(leaving::failed(&home).as_deref(), Some("the crontab can't be read."));
    assert!(!leaving::asked(&home) && leaving::Job::read(&home).unwrap().is_none());
    assert!(!home.join("run/off").exists());

    fs::remove_dir_all(&home).unwrap();
    assert!(!leaving::give_up(&home, &job, &std::io::Error::other("erased")), "nothing to start, and nothing is written back");
    assert!(!home.exists());
}

#[test]
fn all_data_says_its_size() {
    let scratch = Scratch::new();
    write(&scratch.account.join(".kuvo-ssh-ctl/c1"), &"x".repeat(5_000));
    let facts = leaving::facts(&scratch.places(Platform::Mac), Some(1_400_000_000));
    assert_eq!(facts.bytes, 1_400_005_000);
    assert_eq!(leaving::size_words(facts.bytes), "1.4 GB");
    assert_eq!(leaving::size_words(820_000_000), "820 MB");
}

/// All Data whose erase can't happen (here, the receipts' place is taken by a file) leaves
/// everything that can't be undone alone: the vault's key and Kuvo Helper's keys.
#[test]
fn all_data_that_cant_erase_keeps_the_vault_key() {
    let scratch = Scratch::new();
    let account = &scratch.account;
    write(&account.join(".kuvo-code-removal-receipts"), "in the way");
    let refused = leaving::finish(&scratch.places(Platform::Mac), Choice::All, None, &mut || Ok(()));

    assert!(refused.is_err(), "the erase can't go ahead");
    assert!(scratch.home().join("box/vault/key.json").is_file(), "the vault stays");
    let asked = scratch.asked();
    assert!(!asked.contains("kuvo-vault-") && !asked.contains("run.kuvo.code.box.vault") && !asked.contains("phone-link"), "{asked}");
}

/// What works without Kuvo stays (#5626): an agent's program on the computer's PATH, even one
/// Kuvo's Install put there (noted so by an older Kuvo), and the agent's own sign-in, which
/// the terminal shares, survive All Data on a Mac and on Linux; no agent is signed out.
#[test]
fn an_agents_program_on_path_and_its_own_sign_in_survive_all_data() {
    for platform in [Platform::Mac, Platform::Linux] {
        let scratch = Scratch::new();
        let account = &scratch.account;
        let codex = account.join(".local/bin/codex");
        let claude = account.join(".local/bin/claude");
        write(&codex, "#!/bin/sh");
        write(&claude, "#!/bin/sh");
        write(&scratch.home().join("agents/installs.json"), &serde_json::json!({ "codex": codex, "claude": claude }).to_string());
        let report = leaving::finish(&scratch.places(platform), Choice::All, None, &mut || Ok(())).unwrap();

        assert!(!scratch.home().exists(), "Kuvo's folder is erased");
        assert!(codex.is_file() && claude.is_file(), "{platform:?}: the programs on PATH stay");
        assert!(account.join(".codex/auth.json").is_file() && account.join(".claude/.credentials.json").is_file(), "{platform:?}: their own sign-ins stay");
        assert!(!report.removed.iter().any(|path| path.starts_with(account.join(".local")) || path.starts_with(account.join(".codex")) || path.starts_with(account.join(".claude"))), "{report:?}");
        let asked = scratch.asked();
        assert!(!asked.lines().any(|line| line.starts_with("codex ")) && !asked.contains("-s Claude Code-credentials CODEX_HOME"), "{platform:?}: {asked}");
        assert!(!asked.contains(&codex_item(&account.join(".codex"))), "{platform:?}: your own Codex's item stays: {asked}");
    }
}

// MARK: Nothing stops an All Data half way

/// A project with a worktree in Kuvo's folder, a conversation, and one of the app's folders.
fn with_a_worktree(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let project = scratch.account.join("projects/app");
    write(&project.join("README.md"), "hi");
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["-c", "user.name=t", "-c", "user.email=t@t", "add", "."]);
    git(&project, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one"]);
    let tree = scratch.home().join("data/opencode/worktree/a51f30/gentle-otter-2");
    fs::create_dir_all(tree.parent().unwrap()).unwrap();
    git(&project, &["worktree", "add", "-q", "-b", "kuvo/gentle-otter-2", tree.to_str().unwrap()]);
    write(&scratch.home().join("agents/sessions/ses_a/messages-v1.sqlite"), "a conversation");
    write(&scratch.account.join("Library/Caches/run.kuvo.code/cache.db"), "x");
    (project, tree)
}

fn receipts(scratch: &Scratch) -> PathBuf {
    scratch.account.join(".kuvo-code-removal-receipts")
}

/// Every file under `folder`.
fn files_in(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().unwrap().is_dir() {
            found.extend(files_in(&entry.path()));
        } else {
            found.push(entry.path());
        }
    }
    found
}

/// A program at `program` that runs until it's ended: this one, as a Mac doesn't run a copy of its own
/// `sleep`. It runs once it has said so.
fn sleeps(program: &Path) -> std::process::Child {
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    test_program::copy(std::env::current_exe().unwrap(), program).unwrap();
    let mut child = Command::new(program).args(["--exact", "a_program_that_runs", "--ignored", "--nocapture"]).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut said = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    while !line.contains("runs now") {
        line.clear();
        assert_ne!(std::io::BufRead::read_line(&mut said, &mut line).unwrap(), 0, "it ended by itself");
    }
    child
}

#[test]
#[ignore = "what `sleeps` runs"]
fn a_program_that_runs() {
    println!("\nruns now");
    std::thread::sleep(std::time::Duration::from_secs(120));
}

/// Nothing Kuvo kept is left, in its folder or outside it; what isn't Kuvo's is as it was.
fn assert_all_gone(scratch: &Scratch, project: &Path, platform: Platform) {
    assert!(!scratch.home().exists());
    assert_eq!(files_in(&receipts(scratch)), Vec::<PathBuf>::new());
    assert!(!receipts(scratch).exists());
    assert_signed_out(scratch, platform);
    assert!(!git(project, &["worktree", "list"]).contains("gentle-otter-2"));
    assert!(git(project, &["branch", "--list", "kuvo/gentle-otter-2"]).contains("kuvo/gentle-otter-2"));
    assert!(project.join("README.md").is_file() && scratch.account.join(".claude/.credentials.json").is_file());
}

/// The keys outside the folder were asked to go.
fn assert_signed_out(scratch: &Scratch, platform: Platform) {
    let asked = scratch.asked();
    if platform == Platform::Mac {
        assert!(asked.contains("security delete-generic-password -s kuvo-vault-"), "{asked}");
        assert!(asked.contains("-s Claude Code-credentials-"), "{asked}");
        assert!(!scratch.account.join("Library/Caches/run.kuvo.code/cache.db").exists());
    } else {
        assert!(asked.contains("secret-tool clear service kuvo-vault vault kuvo-vault-"), "{asked}");
    }
    assert!(asked.contains(&codex_item(&scratch.home().join("agents/codex/accounts/c3d4e5f6"))), "{asked}");
}

/// A cache no one may write to (Go's, Bazel's, files unpacked read-only) is Kuvo's to delete all the
/// same; a link in it leads out, and what's there keeps its rights.
#[test]
fn all_data_takes_a_write_protected_folder_too() {
    for platform in [Platform::Mac, Platform::Linux] {
        let scratch = Scratch::new();
        let (project, tree) = with_a_worktree(&scratch);
        let outside = scratch.account.join("projects/locked");
        write(&outside.join("mine.txt"), "mine");
        for (folder, mode) in [("vendor/pkg/mod", 0o555), ("vendor/closed", 0o000)] {
            write(&tree.join(folder).join("lib.go"), "package lib");
            std::os::unix::fs::symlink(&outside, tree.join(folder).join("out")).unwrap();
            fs::set_permissions(tree.join(folder), fs::Permissions::from_mode(mode)).unwrap();
        }
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o555)).unwrap();
        let report = leaving::finish(&scratch.places(platform), Choice::All, None, &mut || Ok(())).unwrap();
        assert!(report.problems.is_empty(), "{report:?}");
        assert_all_gone(&scratch, &project, platform);
        assert_eq!(fs::metadata(&outside).unwrap().permissions().mode() & 0o777, 0o555, "a link is never followed");
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(outside.join("mine.txt").is_file());
    }
}

/// A person's program that still writes in a worktree as it goes (a dev server left running).
#[test]
fn all_data_outlasts_a_program_that_writes_in_a_worktree() {
    for pause in ["sleep 0.2", ":"] {
        let scratch = Scratch::new();
        let (project, tree) = with_a_worktree(&scratch);
        for at in 0..3_000 {
            write(&tree.join(format!("dist/{}/{at}.js", at % 30)), "x");
        }
        let script = format!("i=0; while :; do i=$((i+1)); mkdir -p dist/live; echo x > dist/live/$i.js; {pause}; done 2>/dev/null");
        let mut writer = Command::new("sh").args(["-c", &script]).current_dir(&tree).spawn().unwrap();
        let report = leaving::finish(&scratch.places(Platform::Mac), Choice::All, None, &mut || Ok(()));
        writer.kill().unwrap();
        writer.wait().unwrap();
        let report = report.unwrap();
        assert!(report.problems.is_empty(), "{pause}: {report:?}");
        assert_all_gone(&scratch, &project, Platform::Mac);
    }
}

/// What really can't be deleted (here by a rule of its own, as a Mac's administrator sets one): that
/// folder is named, everything else is gone, and the next install takes it once it can.
#[cfg(target_os = "macos")]
#[test]
fn what_cant_be_deleted_is_named_and_stops_nothing_else() {
    let rule = |args: &[&str], folder: &Path| assert!(Command::new("/bin/chmod").args(args).arg(folder).status().unwrap().success());
    let scratch = Scratch::new();
    let (project, tree) = with_a_worktree(&scratch);
    write(&tree.join("dist/kept.js"), "x");
    write(&tree.join("dist/beside/more.js"), "x");
    rule(&["+a", "everyone deny delete_child"], &tree.join("dist"));
    let mut places = scratch.places(Platform::Mac);
    places.held = std::time::Duration::from_secs(1);
    let report = leaving::finish(&places, Choice::All, None, &mut || Ok(())).unwrap();

    let aside = receipts(&scratch).join(format!("erase-removal-{}", std::process::id()));
    let kept = aside.join("data/opencode/worktree/a51f30/gentle-otter-2/dist");
    assert_eq!(report.problems.len(), 1, "{report:?}");
    assert_eq!(report.problems[0], format!("{} stays. You can delete it yourself.", kept.display()));
    let note = receipts(&scratch).join("removal-going.json");
    let mut left = files_in(&receipts(&scratch));
    left.retain(|file| !file.starts_with(&kept));
    left.sort();
    assert_eq!(left, [note.clone(), receipts(&scratch).join("removal-left.json")], "only its notes besides");
    assert!(kept.join("kept.js").is_file() && !kept.join("beside/more.js").exists());
    let noted = fs::read_to_string(note).unwrap();
    assert!(!noted.contains("secret") && !noted.contains("anthropic"), "names and paths only: {noted}");
    assert_signed_out(&scratch, Platform::Mac);
    assert!(!git(&project, &["worktree", "list"]).contains("gentle-otter-2"));

    rule(&["-N"], &kept);
    assert!(places.finish_left().unwrap().problems.is_empty());
    assert_all_gone(&scratch, &project, Platform::Mac);
}

/// The power went, or Kuvo was ended, with the folder just moved aside by another process. Whatever
/// comes next finishes it: the next install, or Kuvo itself where it's set up again already.
#[test]
fn a_removal_cut_short_is_finished_by_what_comes_next() {
    for platform in [Platform::Mac, Platform::Linux] {
        for set_up_again in [false, true] {
            let scratch = Scratch::new();
            let (project, tree) = with_a_worktree(&scratch);
            write(&tree.join("vendor/lib.go"), "package lib");
            fs::set_permissions(tree.join("vendor"), fs::Permissions::from_mode(0o555)).unwrap();
            fs::create_dir_all(receipts(&scratch)).unwrap();
            fs::rename(scratch.home(), receipts(&scratch).join("erase-removal-1")).unwrap();
            if set_up_again {
                write(&scratch.home().join("bots/bot_b/bot.json"), "{}");
                write(&scratch.home().join("box/vault/key.json"), "{}");
                write(&scratch.home().join("agents/claude/accounts/e5f6a7b8/.credentials.json"), "{}");
            }
            let mut engine = set_up_again.then(|| sleeps(&scratch.home().join("engine/bin/opencode")));
            let places = scratch.places(platform);
            assert!(places.unfinished().unwrap());
            let report = places.finish_left().unwrap();
            if let Some(engine) = &mut engine {
                let runs = engine.try_wait().unwrap().is_none();
                engine.kill().unwrap();
                engine.wait().unwrap();
                assert!(runs, "the new Kuvo's engine runs on");
            }
            assert!(report.problems.is_empty(), "{report:?}");
            assert!(!places.unfinished().unwrap());
            assert_eq!(files_in(&receipts(&scratch)), Vec::<PathBuf>::new());
            assert!(!git(&project, &["worktree", "list"]).contains("gentle-otter-2"));
            let asked = scratch.asked();
            // (The Vault's key is named after the folder's path: the new Kuvo's has the same name.)
            assert_eq!(asked.contains("kuvo-vault-"), !set_up_again, "{asked}");
            assert!(!asked.contains("phone-link") || !set_up_again, "{asked}");
            assert!(asked.contains(&codex_item(&scratch.home().join("agents/codex/accounts/c3d4e5f6"))), "{asked}");
            if set_up_again {
                for kept in ["bots/bot_b/bot.json", "box/vault/key.json", "agents/claude/accounts/e5f6a7b8/.credentials.json"] {
                    assert!(scratch.home().join(kept).is_file(), "{kept} is the new Kuvo's");
                }
                leaving::finish(&places, Choice::All, None, &mut || Ok(())).unwrap();
            }
            assert!(scratch.asked().contains("kuvo-vault-"));
            assert!(!scratch.home().exists() && !receipts(&scratch).exists());
        }
    }
}

/// Cut short later: only the removal's own note still names the repository and the accounts, whose
/// folders are gone.
#[test]
fn a_removal_cut_short_near_its_end_still_knows_what_it_named() {
    let scratch = Scratch::new();
    let (project, tree) = with_a_worktree(&scratch);
    let going = serde_json::json!({
        "formatVersion": 1,
        "claude": [["a1b2c3d4", ["Claude Code-credentials-0a1b2c3d"]]],
        "codex": [["c3d4e5f6", "cli|0123456789abcdef"]],
        "repositories": [project],
        "appKey": false,
    });
    write(&receipts(&scratch).join("removal-going.json"), &going.to_string());
    let aside = receipts(&scratch).join("erase-removal-1");
    fs::rename(scratch.home(), &aside).unwrap();
    for gone in [aside.join(tree.strip_prefix(scratch.home()).unwrap()), aside.join("agents")] {
        fs::remove_dir_all(gone).unwrap();
    }
    scratch.places(Platform::Mac).finish_left().unwrap();
    assert!(!git(&project, &["worktree", "list"]).contains("gentle-otter-2"));
    let asked = scratch.asked();
    assert!(asked.contains("-s Claude Code-credentials-0a1b2c3d") && asked.contains("-s Codex Auth -a cli|0123456789abcdef"), "{asked}");
    assert!(!receipts(&scratch).exists());
}

/// A program of Kuvo's own that outlived it is ended; a person's, in a worktree, isn't.
#[test]
fn all_data_ends_kuvos_own_programs_and_no_one_elses() {
    let scratch = Scratch::new();
    let (project, tree) = with_a_worktree(&scratch);
    let mut own = sleeps(&scratch.home().join("engine/bin/opencode"));
    let mut persons = sleeps(&tree.join("target/debug/server"));
    leaving::finish(&scratch.places(Platform::Linux), Choice::All, None, &mut || Ok(())).unwrap();
    let persons_runs = persons.try_wait().unwrap().is_none();
    persons.kill().unwrap();
    persons.wait().unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let own_ended = loop {
        match own.try_wait().unwrap() {
            Some(_) => break true,
            None if std::time::Instant::now() >= until => break false,
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    };
    let _ = own.kill();
    assert!(own_ended && persons_runs, "Kuvo's ended: {own_ended}, the person's runs on: {persons_runs}");
    assert_all_gone(&scratch, &project, Platform::Linux);
}

/// A person's program that knows Kuvo's folder by name writes there again as it goes (here while the
/// first key is asked to go): the vault's key goes all the same, and so does what was written.
#[test]
fn all_data_takes_what_is_written_again_meanwhile() {
    let scratch = Scratch::new();
    let (project, _) = with_a_worktree(&scratch);
    let tool = scratch.account.join("tools/security");
    let again = scratch.home().join("agents/claude/accounts/a1b2c3d4");
    let script = format!("#!/bin/sh\nmkdir -p \"{0}\" && echo {{}} > \"{0}/.credentials.json\"\n", again.display());
    test_program::write(&tool, fs::read_to_string(&tool).unwrap().replacen("#!/bin/sh\n", &script, 1)).unwrap();
    let report = leaving::finish(&scratch.places(Platform::Mac), Choice::All, None, &mut || Ok(())).unwrap();
    assert!(report.problems.is_empty(), "{report:?}");
    assert_all_gone(&scratch, &project, Platform::Mac);
}

/// Who waits hears what stays as soon as the removal has ended, not once its time is up.
#[test]
fn what_stays_is_told_to_who_waits_without_waiting_longer() {
    let scratch = Scratch::new();
    with_the_app(&scratch);
    let places = scratch.places(Platform::Linux);
    let words = "somewhere stays: Permission denied";
    fs::remove_dir_all(scratch.home()).unwrap();
    write(&receipts(&scratch).join("erase-removal-1/data/kept"), "x");
    write(&receipts(&scratch).join("removal-left.json"), &serde_json::json!({"choice": "all", "removed": [], "signedOut": [], "kept": [], "problems": [words]}).to_string());
    assert_eq!(places.wait_ended(Choice::All, std::time::Duration::ZERO).unwrap(), [words]);
    assert!(places.unfinished().unwrap(), "the rest is still to be finished");
}

/// Keep Data signs out whatever it can: a sign-in it can't clear doesn't keep the others.
#[test]
fn keep_data_goes_on_past_a_sign_in_it_cant_clear() {
    let scratch = Scratch::new();
    let home = scratch.home();
    write(&home.join("data/opencode/opencode.db"), "not a database, whatever its name says");
    std::os::unix::fs::symlink(scratch.account.join(".codex"), home.join("agents/grok")).unwrap();
    let report = leaving::finish(&scratch.places(Platform::Mac), Choice::Keep, None, &mut || Ok(())).unwrap();
    assert!(report.problems.iter().any(|problem| problem.starts_with("Some sign-ins in Kuvo’s folder stay")), "{report:?}");
    for gone in ["data/opencode/auth.json", "agents/claude/tokens", "agents/codex/accounts/c3d4e5f6/auth.json", "agents/antigravity/profile", "keys", "integrations"] {
        assert!(!home.join(gone).exists(), "{gone} is signed out");
    }
    assert!(scratch.account.join(".codex/auth.json").is_file(), "never through a link");
}
