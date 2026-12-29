//! What must hold of `vault.db` whatever happens: stopped or refused at any step, a full disk, a
//! Keychain that won't, a file that's lost, damaged or old, and the way there from the files.
use super::*;
use crate::vault::{copies::{Catalogue, Returned}, cut_at, helper::Launch};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kuvo_store::vault_rows::VaultRows;
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

fn given(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn login(name: &str, password: &str) -> Map<String, Value> {
    given(json!({"kind":"login","name":name,"sites":["fixture.test"],"values":{"password":password}}))
}

/// Everything the vault says it has: names, passwords, who may use what, how much was told.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    items: Vec<(String, String)>,
    grants: Vec<String>,
    paused: bool,
    told: usize,
}

fn seen(vault: &mut Vault) -> Seen {
    let items = vault.items().unwrap();
    assert!(!vault.signed.tampered());
    let named: BTreeMap<&str, &str> = items.iter().map(|item| (item.id.as_str(), item.name.as_str())).collect();
    let grants = vault.grants().unwrap().iter()
        .map(|grant| format!("{} {} {}", named[grant.item.as_str()], json!(grant.who), json!(grant.how))).collect();
    let paused = vault.paused_for(Some("bot_one"), None).unwrap().is_some();
    Seen {
        items: items.iter().map(|item| (item.name.clone(), vault.values(&item.id).unwrap()["password"].expose().to_owned())).collect(),
        grants,
        paused,
        told: std::fs::read_to_string(vault.home.join("box/vault/activity.jsonl")).unwrap_or_default().lines().count(),
    }
}

/// Each kind of change, on a vault that has “First” and “Second”.
type Act = fn(&mut Vault) -> Result<()>;
const ACTS: [(&str, Act); 8] = [
    ("add", |vault| vault.add_for(login("Third", "third-secret"), 5, Some("mac".into()), None).map(drop)),
    ("import", |vault| vault.add_many_for((0..9).map(|n| (login(&format!("Shop {n}"), &format!("shop-secret-{n}")), None)).collect(), 5, "mac").map(drop)),
    ("password", |vault| {
        let id = vault.named("First")?.unwrap().id;
        vault.change_logged(&id, given(json!({"name":"Changed","values":{"password":"changed-secret"}})), 5, Some("mac".into())).map(drop)
    }),
    ("rename", |vault| {
        let id = vault.named("First")?.unwrap().id;
        vault.change_logged(&id, given(json!({"name":"Renamed"})), 5, Some("mac".into())).map(drop)
    }),
    ("remove", |vault| {
        let id = vault.named("First")?.unwrap().id;
        vault.remove_logged(&id, Some("mac".into()), 5).map(drop)
    }),
    ("grant", |vault| {
        let id = vault.named("Second")?.unwrap().id;
        let entry = Entry::client(Action::Granted, None, Some("bot_one".into()), None, "mac".into(), 5)?;
        vault.set_grant(&id, Who::Bot { bot: "bot_one".into() }, Some(How::Ask), 5, vec![entry]).map(drop)
    }),
    ("pause", |vault| {
        let entry = Entry::client(Action::Paused, None, Some("bot_one".into()), None, "mac".into(), 5)?;
        vault.set_paused(true, Some("bot_one"), "Wait", entry)
    }),
    ("used", |vault| {
        let id = vault.named("Second")?.unwrap().id;
        let entry = Entry::client(Action::Used, None, None, None, "mac".into(), 5)?;
        vault.note_used(&id, 5, entry)
    }),
];

fn with_two(vault: &mut Vault) {
    for (name, password) in [("First", "first-secret"), ("Second", "second-secret")] {
        vault.add_for(login(name, password), 1, Some("mac".into()), None).unwrap();
    }
}

fn copy_of(home: &Path) -> tempfile::TempDir {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let to = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() { copy(&entry.path(), &to) } else { std::fs::copy(entry.path(), to).map(drop).unwrap() }
        }
    }
    let to = tempfile::tempdir().unwrap();
    copy(home, to.path());
    to
}

fn fixture(home: &Path) -> Vault {
    let mut vault = Vault::open_fixture(home);
    vault.prime().unwrap();
    vault
}

fn trial(home: &Path, on: bool) {
    let mark = home.join("run/previous");
    if on {
        std::fs::create_dir_all(&mark).unwrap();
    } else {
        std::fs::remove_dir(&mark).unwrap();
    }
}

fn marked(home: &Path) -> [bool; 2] {
    ["items.json", "grants.json"].map(|file| std::fs::read(home.join("box/vault").join(file)).is_ok_and(|bytes| bytes.starts_with(b"{\"v\":3,")))
}

/// Wherever a change is stopped, or a step of it fails and Kuvo goes on, the next look at the vault
/// has it whole or not at all, and no password is ever in neither place.
#[test]
fn a_change_stopped_at_any_step_is_whole_or_not_there() {
    let home = tempfile::tempdir().unwrap();
    let mut vault = fixture(home.path());
    vault.make().unwrap();
    with_two(&mut vault);
    let before = seen(&mut vault);
    drop(vault);
    let mut stopped = 0;
    for (name, act) in ACTS {
        let whole = copy_of(home.path());
        let mut vault = fixture(whole.path());
        let told = vault.changes.subscribe();
        act(&mut vault).unwrap();
        assert!(told.has_changed().unwrap(), "{name}: whoever shows the vault hears of it");
        let after = seen(&mut vault);
        assert_ne!(before, after, "{name}");
        assert!(vault.signed.rows.pending().unwrap().is_none(), "{name} leaves nothing under way");
        for step in ["intent kept", "pause", "first values", "values", "items", "grants", "value removed", "activity"] {
            for dies in [true, false] {
                let there = copy_of(home.path());
                let mut vault = fixture(there.path());
                cut_at(Some(step));
                let done = act(&mut vault);
                cut_at(None);
                let Err(error) = done else { continue };
                assert!(error.message.contains(step), "{name} at {step}: {error}");
                stopped += 1;
                if dies {
                    drop(vault);
                    vault = fixture(there.path());
                }
                assert_eq!(seen(&mut vault), after, "{name} at {step}, dies: {dies}");
                assert!(vault.signed.rows.pending().unwrap().is_none(), "{name} at {step}");
                drop(vault);
                assert_eq!(seen(&mut fixture(there.path())), after, "{name} at {step}, once more");
            }
        }
    }
    assert!(stopped >= 60, "{stopped}");
}

/// The Mac's Kuvo Helper, as far as the vault asks it: passwords, and the numbers it remembers.
#[derive(Default)]
struct Kept {
    values: BTreeMap<String, Value>,
    generations: BTreeMap<String, u64>,
    calls: usize,
    /// Which call it refuses from now on, and whether it did what was asked before it said no.
    refuses: Option<(usize, bool)>,
}

const HOST: &str = "fixture-host-password";
const PROOF: &str = "fixture-vault-secret";

fn helper(home: &Path) -> Arc<Mutex<Kept>> {
    let kept: Arc<Mutex<Kept>> = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::fs::create_dir_all(home.join("run")).unwrap();
    std::fs::write(home.join("run/host.json"), json!({"formatVersion":1,"url":format!("http://127.0.0.1:{port}"),"password":HOST}).to_string()).unwrap();
    let state = kept.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, state) = (stream.unwrap(), state.clone());
            stream.set_nodelay(true).unwrap();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let (mut line, mut length) = (String::new(), 0);
                    if reader.read_line(&mut line).unwrap_or(0) == 0 { return }
                    let route = line.split(' ').nth(1).unwrap().to_owned();
                    loop {
                        line.clear();
                        reader.read_line(&mut line).unwrap();
                        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") { length = value.trim().parse().unwrap(); }
                        if line == "\r\n" { break }
                    }
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).unwrap();
                    let (status, answer) = answer(&mut state.lock().unwrap(), &route, &serde_json::from_slice(&body).unwrap(), port);
                    let answer = answer.to_string();
                    let answer = format!("HTTP/1.1 {status} X\r\nx-kuvo-host-version: 1\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{answer}", answer.len());
                    stream.write_all(answer.as_bytes()).unwrap();
                }
            });
        }
    });
    kept
}

fn answer(kept: &mut Kept, route: &str, asked: &Value, port: u16) -> (u16, Value) {
    if route == "/hello" {
        let nonce = asked["nonce"].as_str().unwrap();
        let proof = |tag: &str, key: &str| hex::encode(*crypto::hmac(key.as_bytes(), &[format!("{tag}\0{nonce}\0127.0.0.1:{port}").as_bytes()]));
        return (200, json!({"proof": proof("kuvo-host-hello", HOST), "vaultProof": proof("kuvo-host-vault", PROOF)}));
    }
    let call = kept.calls;
    kept.calls += 1;
    let refused = kept.refuses.filter(|(from, _)| call >= *from);
    let no = (500, json!({"message":"The Keychain said no."}));
    if refused.is_some_and(|(from, did)| !did || call > from) { return no }
    let id = asked["id"].as_str().unwrap_or_default().to_owned();
    let answer = match route {
        "/vault/generations" => {
            if let Some(file) = asked["file"].as_str() { kept.generations.insert(file.into(), asked["generation"].as_u64().unwrap()); }
            json!({"generations": kept.generations, "adopt": false})
        }
        "/vault/set" => { kept.values.insert(id, asked["values"].clone()); json!({}) }
        "/vault/ids" => json!({"ids": kept.values.keys().collect::<Vec<_>>()}),
        "/vault/get" => json!({"values": kept.values.get(&id).cloned().unwrap_or_else(|| json!({}))}),
        "/vault/delete" => { kept.values.remove(&id); json!({}) }
        other => panic!("{other}"),
    };
    if refused.is_some() { no } else { (200, answer) }
}

fn on_mac(home: &Path) -> Vault {
    let launch = json!({"formatVersion":1,"password":"fixture","hostVaultSecret":PROOF,"vaultFileKey":URL_SAFE_NO_PAD.encode([7; 32])});
    let mut vault = Vault::open(home, true, Launch::read(format!("{launch}\n").as_bytes()).unwrap());
    vault.prime().unwrap();
    vault
}

/// The Keychain refuses at any of its calls, before or after it did what was asked, and Kuvo goes
/// on or dies there: nothing is lost, and once the Keychain answers the change is whole.
#[test]
fn a_keychain_that_refuses_at_any_call_loses_nothing() {
    let mut refused = 0;
    for (name, act) in ACTS {
        for (did, dies) in [(false, false), (false, true), (true, false), (true, true)] {
            for call in 0.. {
                let home = tempfile::tempdir().unwrap();
                let keychain = helper(home.path());
                let mut vault = on_mac(home.path());
                with_two(&mut vault);
                let before = seen(&mut vault);
                assert_eq!(keychain.lock().unwrap().generations["items"], 2);
                let at = keychain.lock().unwrap().calls;
                keychain.lock().unwrap().refuses = Some((at + call, did));
                let done = act(&mut vault);
                let passwords: String = keychain.lock().unwrap().values.values().map(Value::to_string).collect();
                let waits = vault.signed.rows.pending().unwrap();
                // (What isn't in the Keychain is sealed in the change that's under way.)
                if name != "remove" && name != "password" {
                    assert!(passwords.contains("first-secret"), "{name}: {call}");
                }
                if name == "add" && done.is_err() && !passwords.contains("third-secret") {
                    assert!(waits.is_some(), "{name}: {call}: the only copy of a password is gone");
                }
                if dies {
                    drop(vault);
                    keychain.lock().unwrap().refuses = None;
                    vault = on_mac(home.path());
                } else {
                    // (What it was asked while it refuses says why, and never that nothing is there.)
                    if done.is_err() && waits.is_some() {
                        assert!(vault.items().is_err(), "{name}: {call}");
                    }
                    keychain.lock().unwrap().refuses = None;
                    vault.unfinished = None;
                }
                let after = seen(&mut vault);
                assert!(vault.signed.rows.pending().unwrap().is_none(), "{name}: {call}");
                assert_eq!(keychain.lock().unwrap().values.len(), after.items.len(), "{name}: {call}: a password for each item, and no other");
                let done = match done {
                    Ok(()) => true,
                    Err(_) => { refused += 1; false }
                };
                if waits.is_some() || done {
                    assert_ne!(after, before, "{name}: {call}");
                } else {
                    assert_eq!(after, before, "{name}: {call}");
                }
                drop(vault);
                assert_eq!(seen(&mut on_mac(home.path())), after, "{name}: {call}, once more");
                if done { break }
            }
        }
    }
    assert!(refused >= 50, "{refused}");
}

/// Whoever hears that the vault changed reads it again, and a read tries what's still to do once
/// more: while the Keychain refuses, neither says anything new nor asks it again and again.
#[test]
fn a_change_that_cant_be_finished_is_tried_again_seldom_and_quietly() {
    let home = tempfile::tempdir().unwrap();
    let keychain = helper(home.path());
    let mut vault = on_mac(home.path());
    with_two(&mut vault);
    let calls = || keychain.lock().unwrap().calls;
    let from = calls();
    keychain.lock().unwrap().refuses = Some((from, false));
    let mut told = vault.changes.subscribe();
    assert!(vault.add_for(login("Third", "third-secret"), 5, Some("mac".into()), None).is_err());
    assert!(vault.under_way().unwrap() && !told.has_changed().unwrap(), "nothing of it is there yet");
    let mut last = calls();
    for wait in [2, 4, 8, 16, 32, 60, 60] {
        for read in 0..10 {
            assert_eq!(vault.items().err().unwrap().status, 503);
            assert!(vault.values("v_0000000000").is_err() && vault.check_fleet_health().is_err());
            assert_eq!(calls() - last, 1, "{wait}: {read}");
        }
        last = calls();
        assert!(!told.has_changed().unwrap(), "{wait}: news without anything new");
        let unfinished = vault.unfinished.as_mut().unwrap();
        assert_eq!(unfinished.wait, Duration::from_secs(wait));
        unfinished.since -= unfinished.wait;
    }
    // What the person does next is tried at once, with what waited, and so is a read in time.
    assert!(vault.items().is_err());
    keychain.lock().unwrap().refuses = None;
    assert!(vault.items().is_err(), "it isn't asked before its time");
    vault.add_for(login("Fourth", "fourth-secret"), 6, Some("mac".into()), None).unwrap();
    assert!(told.has_changed().unwrap() && vault.unfinished.is_none());
    told.mark_unchanged();
    assert_eq!(seen(&mut vault).items.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["First", "Second", "Third", "Fourth"]);

    // One whose rows are in, with only the Keychain's memory of them left, is news once.
    let id = vault.named("First").unwrap().unwrap().id;
    let from = calls();
    keychain.lock().unwrap().refuses = Some((from, false));
    assert!(vault.change_logged(&id, given(json!({"name":"Renamed"})), 7, Some("mac".into())).is_err());
    assert!(told.has_changed().unwrap());
    told.mark_unchanged();
    for _ in 0..10 { assert!(vault.items().is_err()); }
    assert!(!told.has_changed().unwrap());
    keychain.lock().unwrap().refuses = None;
    vault.unfinished.as_mut().unwrap().since -= Duration::from_secs(2);
    assert_eq!(vault.items().unwrap()[0].name, "Renamed");
    assert!(told.has_changed().unwrap(), "that it's finished is news");
}

/// A login of the setup's the main lost is given back from here, and one that isn't here is
/// another computer's to bring. Where that can't be told now, neither is said.
#[test]
fn a_login_to_give_back_isnt_given_up_while_the_vault_cant_say_what_it_has() {
    let home = tempfile::tempdir().unwrap();
    let keychain = helper(home.path());
    let mut vault = on_mac(home.path());
    let own = vault.add_for(login("Own", "own-secret"), 1, Some("mac".into()), None).unwrap();
    let mut item = own.clone();
    item.id = "v_0000000001".into();
    item.name = "Shared".into();
    item.fleet_setup = Some("setup".into());
    item.revision = Some("AAAAAAAAAAAAAAAAAAAAAA".into());
    let values = vault.values(&own.id).unwrap();
    vault.install_many(vec![(item.clone(), values)], &Catalogue::default(), Vec::new(), &BTreeSet::new(), "studio").unwrap();
    let gives = |vault: &mut Vault| gives_back(vault, &item, &["v_0000000001", "v_0000000002"]);
    let whole = (vec!["v_0000000001".to_owned()], vec!["v_0000000002".to_owned()]);
    assert_eq!(gives(&mut vault).unwrap(), whole);
    let from = keychain.lock().unwrap().calls;
    keychain.lock().unwrap().refuses = Some((from, false));
    assert_eq!(gives_back(&mut vault, &item, &["v_0000000001"]).err().unwrap().status, 503, "the Keychain refuses");
    assert_eq!(gives(&mut vault).unwrap(), (Vec::new(), vec!["v_0000000002".to_owned()]), "that says nothing of the one it has");
    keychain.lock().unwrap().refuses = None;
    assert_eq!(gives(&mut vault).unwrap(), whole);
    drop(vault);
    let file = home.path().join(vault_rows::FILE);
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, vec![b'x'; 9_000]).unwrap();
    assert_eq!(gives(&mut on_mac(home.path())).err().unwrap().status, 409, "the database is damaged");
    std::fs::write(&file, bytes).unwrap();
    assert_eq!(gives(&mut on_mac(home.path())).unwrap(), whole);
}

/// What it gives back to the main of these, all like `item`; and which it says aren't here.
fn gives_back(vault: &mut Vault, item: &Item, ids: &[&str]) -> Result<(Vec<String>, Vec<String>)> {
    let lost = ids.iter().map(|id| Returned { item: Item { id: (*id).into(), ..item.clone() }, grants: Vec::new(), paused: None, changed: None }).collect();
    vault.prepare_fleet_returns("setup", "lab", lost, None, None, 1 << 20).map(|(made, without)| (made.into_iter().map(|made| made.id).collect(), without))
}

/// The same with the passwords in files: one that can't be read now is still to be given back, and
/// holds up no other. Only one that isn't there, or isn't what was kept, isn't here.
#[cfg(unix)]
#[test]
fn a_password_file_that_cant_be_read_now_isnt_a_login_that_isnt_here() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let home = tempfile::tempdir().unwrap();
    let mut vault = fixture(home.path());
    vault.make().unwrap();
    let mut item = vault.add_for(login("Own", "own-secret"), 1, Some("mac".into()), None).unwrap();
    item.fleet_setup = Some("setup".into());
    item.revision = Some("AAAAAAAAAAAAAAAAAAAAAA".into());
    let ids = ["v_0000000001", "v_0000000002", "v_0000000003"];
    let copies = ids.map(|id| (Item { id: id.into(), name: id.into(), ..item.clone() }, vault.values(&item.id).unwrap()));
    vault.install_many(copies.into(), &Catalogue::default(), Vec::new(), &BTreeSet::new(), "studio").unwrap();
    let all: Vec<String> = ids.map(Into::into).into();
    assert_eq!(gives_back(&mut vault, &item, &ids).unwrap(), (all.clone(), vec![]));
    let file = |id: &str| home.path().join("box/vault/values").join(id);
    let mode = |mode| fs::set_permissions(file(ids[0]), fs::Permissions::from_mode(mode)).unwrap();
    mode(0o000);
    if fs::read(file(ids[0])).is_ok() { return } // (As root nothing is refused.)
    assert_eq!(gives_back(&mut vault, &item, &ids).unwrap(), (all[1..].to_vec(), vec![]), "neither given back nor given up");
    assert_eq!(gives_back(&mut vault, &item, &ids[..1]).err().unwrap().status, 503, "it's for later");
    mode(0o600);
    assert_eq!(gives_back(&mut vault, &item, &ids).unwrap(), (all.clone(), vec![]));
    fs::remove_file(file(ids[1])).unwrap();
    fs::write(file(ids[2]), "something else").unwrap();
    assert_eq!(gives_back(&mut vault, &item, &ids).unwrap(), (all[..1].to_vec(), all[1..].to_vec()));
}

/// Once a password is changed or an item removed, neither the sealed password there was nor the
/// item's name is in any of the database's files, wherever that was stopped.
#[test]
fn nothing_taken_away_stays_in_the_databases_files() {
    let kept = |home: &Path, what: &str| {
        ["", "-wal", "-shm"].iter().filter(|end| {
            let bytes = std::fs::read(home.join(format!("{}{end}", vault_rows::FILE))).unwrap_or_default();
            bytes.windows(what.len()).any(|bytes| bytes == what.as_bytes())
        }).count()
    };
    // (A middle piece: a long one is split over pages.)
    let sealed = |vault: &Vault| { let sealed = vault.signed.rows.pending().unwrap().unwrap(); sealed[100..160].to_owned() };
    for step in [None, Some("items"), Some("value removed"), Some("activity")] {
        let home = tempfile::tempdir().unwrap();
        let mut vault = fixture(home.path());
        vault.make().unwrap();
        with_two(&mut vault);
        cut_at(Some("intent kept"));
        assert!(vault.add_for(login("Quarterly Fixture Bank", &"first-secret".repeat(400)), 3, Some("mac".into()), None).is_err());
        let first = sealed(&vault);
        assert_eq!(kept(home.path(), &first), 1);
        let id = vault.named("Quarterly Fixture Bank").unwrap().unwrap().id;
        let password = |vault: &mut Vault, password: &str, at| vault.change_logged(&id, given(json!({"values":{"password":password}})), at, Some("mac".into()));
        cut_at(Some("intent kept"));
        assert!(password(&mut vault, "second-secret", 4).is_err());
        let second = sealed(&vault);
        vault.items().unwrap();
        assert_eq!(kept(home.path(), &first), 0, "the password before");
        password(&mut vault, "third-secret", 5).unwrap();
        assert_eq!(kept(home.path(), &second), 0, "the one after it");
        assert!(kept(home.path(), "Quarterly Fixture Bank") > 0);
        cut_at(step);
        let removed = vault.remove_logged(&id, Some("mac".into()), 6);
        cut_at(None);
        assert_eq!(removed.is_err(), step.is_some(), "{step:?}");
        if step.is_some() {
            drop(vault);
            vault = fixture(home.path());
            vault.items().unwrap();
        }
        assert_eq!(kept(home.path(), "Quarterly Fixture Bank"), 0, "{step:?}: its name");
        assert_eq!(kept(home.path(), &id), 0, "{step:?}: its ID");
        assert_eq!(vault.items().unwrap().len(), 2);
    }
}

/// The Keychain knows which number was the last: an older `vault.db` put back whole counts for
/// nothing, also after a restart, and neither does a missing one.
#[test]
fn on_a_mac_an_older_or_missing_database_is_told_by_the_keychain() {
    let home = tempfile::tempdir().unwrap();
    let _keychain = helper(home.path());
    let mut vault = on_mac(home.path());
    with_two(&mut vault);
    drop(vault);
    let file = home.path().join(vault_rows::FILE);
    let older = std::fs::read(&file).unwrap();
    let mut vault = on_mac(home.path());
    let id = vault.named("First").unwrap().unwrap().id;
    vault.set_grant(&id, Who::Bots { bots: true }, None, 6, Vec::new()).unwrap();
    vault.remove(&id).unwrap();
    drop(vault);
    let newest = std::fs::read(&file).unwrap();
    std::fs::write(&file, &older).unwrap();
    refuses(&mut on_mac(home.path()), "an older one");
    for stubs in [true, false] {
        std::fs::remove_file(&file).unwrap();
        if !stubs {
            for name in ["items.json", "grants.json"] { std::fs::remove_file(home.path().join("box/vault").join(name)).unwrap(); }
        }
        refuses(&mut on_mac(home.path()), "none");
        assert!(!file.exists(), "nor is a new one made in its place");
        std::fs::write(&file, &newest).unwrap();
    }
    assert_eq!(seen(&mut on_mac(home.path())).items, [("Second".into(), "second-secret".into())]);
}

/// Nothing of it is used or allowed, it says why, and nothing new is written over it.
fn refuses(vault: &mut Vault, what: &str) {
    if let Ok(items) = vault.items() {
        assert!(items.is_empty(), "{what}");
        assert!(vault.grants().unwrap_or_default().is_empty(), "{what}: nobody may use anything");
        assert!(vault.state(false).unwrap().tampered, "{what}: never shown as an empty vault");
    }
    let refused = vault.add_for(login("New", "new-secret"), 9, Some("mac".into()), None).err().unwrap_or_else(|| panic!("{what}: added to"));
    assert!(matches!(refused.status, 409 | 503), "{what}: {refused}");
    assert!(vault.add_many_for(vec![(login("New", "new-secret"), None)], 9, "mac").is_err(), "{what}");
    assert!(vault.make().is_err(), "{what}");
    let file = vault.home.join(vault_rows::FILE);
    let there = file.exists();
    for (target, bot) in [("all", None), ("a bot", Some("bot_one"))] {
        let entry = Entry::client(Action::Paused, None, bot.map(Into::into), None, "mac".into(), 9).unwrap();
        assert!(vault.set_paused(true, bot, "Wait", entry).is_err(), "{what}: paused {target}");
    }
    assert_eq!(file.exists(), there, "{what}: no new one is made in its place");
}

#[test]
fn a_missing_damaged_or_changed_database_is_refused_and_left_as_it_is() {
    let made = tempfile::tempdir().unwrap();
    let mut vault = fixture(made.path());
    vault.make().unwrap();
    with_two(&mut vault);
    let whole = seen(&mut vault);
    drop(vault);
    assert_eq!(marked(made.path()), [true; 2]);
    let sql = |home: &Path, sql: &str| {
        rusqlite::Connection::open(home.join(vault_rows::FILE)).unwrap().execute_batch(sql).unwrap();
    };
    type Harm = (&'static str, Box<dyn Fn(&Path)>);
    let on_disk = |change: fn(&Path)| Box::new(move |home: &Path| change(&home.join(vault_rows::FILE))) as Box<dyn Fn(&Path)>;
    let with = |text: &'static str| Box::new(move |home: &Path| sql(home, text)) as Box<dyn Fn(&Path)>;
    let harms: Vec<Harm> = vec![
        ("missing", on_disk(|file| std::fs::remove_file(file).unwrap())),
        ("empty", on_disk(|file| std::fs::write(file, b"").unwrap())),
        ("other bytes", on_disk(|file| std::fs::write(file, vec![b'x'; 9_000]).unwrap())),
        ("cut short", on_disk(|file| { let bytes = std::fs::read(file).unwrap(); std::fs::write(file, &bytes[..bytes.len() / 2]).unwrap(); })),
        ("a newer version's", with("PRAGMA user_version = 2")),
        ("a new one", on_disk(|file| {
            std::fs::remove_file(file).unwrap();
            VaultRows::of(file.ancestors().nth(3).unwrap()).commit(&[], None, |_, _, _| String::new()).unwrap();
        })),
        ("no items", with("DELETE FROM row WHERE kind = 1; DELETE FROM part WHERE kind = 1; DELETE FROM head WHERE kind = 1")),
        ("no rows", with("DELETE FROM row; DELETE FROM part")),
        ("no tables", with("DROP TABLE row; DROP TABLE part; DROP TABLE head; DROP TABLE pending")),
        ("a changed item", with("UPDATE row SET json = replace(json, 'First', 'Other') WHERE kind = 1")),
        ("another number", with("UPDATE head SET number = number + 1")),
        ("another's signature", with("UPDATE head SET signature = 'AAAA'")),
    ];
    for (what, harm) in &harms {
        let home = copy_of(made.path());
        harm(home.path());
        let file = home.path().join(vault_rows::FILE);
        let left = std::fs::read(&file).ok();
        refuses(&mut fixture(home.path()), what);
        assert_eq!(std::fs::read(&file).ok().map(|bytes| bytes.len()), left.as_ref().map(Vec::len), "{what}");
        assert_eq!(std::fs::read_dir(home.path().join("box/vault/values")).unwrap().count(), 2, "{what}: the passwords stay");
        // What was there before is all there again once the file is.
        for end in ["", "-wal", "-shm"] { let _ = std::fs::remove_file(home.path().join(format!("{}{end}", vault_rows::FILE))); }
        std::fs::copy(made.path().join(vault_rows::FILE), &file).unwrap();
        assert_eq!(seen(&mut fixture(home.path())), whole, "{what}");
    }
    // Permissions alone: the items are there, and nobody may use them.
    for (what, text) in [
        ("one put in", "INSERT INTO row SELECT 2, part, id || ' ', place + 1, replace(json, '\"bots\"', '\"everyone\"') FROM row WHERE kind = 2"),
        ("one taken away", "DELETE FROM row WHERE kind = 2 AND id = (SELECT min(id) FROM row WHERE kind = 2)"),
        ("all taken away", "DELETE FROM row WHERE kind = 2; DELETE FROM part WHERE kind = 2; DELETE FROM head WHERE kind = 2"),
    ] {
        let home = copy_of(made.path());
        sql(home.path(), text);
        let mut vault = fixture(home.path());
        assert_eq!(vault.items().unwrap().len(), 2, "{what}");
        assert!(vault.grants().unwrap().is_empty() && vault.state(false).unwrap().tampered, "{what}");
        let id = vault.items().unwrap()[0].id.clone();
        assert_eq!(vault.set_grant(&id, Who::Everyone { everyone: true }, Some(How::Own), 9, Vec::new()).err().unwrap().status, 409, "{what}");
        let entry = Entry::client(Action::Paused, None, Some("bot_one".into()), None, "mac".into(), 9).unwrap();
        vault.set_paused(true, Some("bot_one"), "Wait", entry).unwrap();
        assert!(vault.state(false).unwrap().paused_bots.contains_key("bot_one"), "{what}: the person can still pause");
        assert!(vault.grants().unwrap().is_empty() && vault.state(false).unwrap().tampered, "{what}: and it stays refused");
        // Nothing else is started that couldn't be finished then, or the Vault would stay at it for good.
        type Act = fn(&mut Vault, &str) -> Result<()>;
        let acts: [(&str, Act); 4] = [
            ("a password", |vault, id| vault.change_logged(id, given(json!({"values":{"password":"other-secret"}})), 9, Some("mac".into())).map(drop)),
            ("a name", |vault, id| vault.change_logged(id, given(json!({"name":"Other"})), 9, Some("mac".into())).map(drop)),
            ("a login for nobody", |vault, _| vault.add_for(login("New", "new-secret"), 9, Some("mac".into()), Some(&[])).map(drop)),
            ("a removal", |vault, id| vault.remove_logged(id, Some("mac".into()), 9).map(drop)),
        ];
        for (act, change) in acts {
            cut_at(Some("intent kept"));
            let refused = change(&mut vault, &id).err().unwrap();
            cut_at(None);
            assert_eq!(refused.status, 409, "{what}: {act}: {refused}");
            drop(vault);
            vault = fixture(home.path());
            assert_eq!(vault.items().unwrap().len(), 2, "{what}: {act}");
            assert!(vault.grants().unwrap().is_empty() && vault.state(false).unwrap().tampered, "{what}: {act}");
            let entry = Entry::client(Action::Paused, None, Some("bot_two".into()), None, "mac".into(), 9).unwrap();
            vault.set_paused(true, Some("bot_two"), "Wait", entry).unwrap();
        }
    }
    // Put back to what they were a change ago, while Kuvo runs.
    let home = copy_of(made.path());
    let mut vault = fixture(home.path());
    let id = vault.items().unwrap()[0].id.clone();
    sql(home.path(), "CREATE TABLE r AS SELECT * FROM row; CREATE TABLE p AS SELECT * FROM part; CREATE TABLE h AS SELECT * FROM head");
    vault.set_grant(&id, Who::Bots { bots: true }, None, 9, Vec::new()).unwrap();
    assert_eq!(vault.grants().unwrap().len(), 1);
    sql(home.path(), "DELETE FROM row; DELETE FROM part; DELETE FROM head; INSERT INTO row SELECT * FROM r; INSERT INTO part SELECT * FROM p; INSERT INTO head SELECT * FROM h");
    assert!(vault.grants().unwrap().is_empty() && vault.state(false).unwrap().tampered);
}

/// While an update is on trial the vault stays in the files the version before reads. Once it's
/// confirmed they're taken in, with the numbers they have, wherever that's stopped.
#[test]
fn the_files_are_taken_in_once_an_update_is_confirmed_and_not_before() {
    let home = tempfile::tempdir().unwrap();
    trial(home.path(), true);
    let mut vault = fixture(home.path());
    vault.make().unwrap();
    with_two(&mut vault);
    for (name, act) in ACTS {
        let there = copy_of(home.path());
        let mut vault = fixture(there.path());
        act(&mut vault).unwrap();
        let after = seen(&mut vault);
        assert_eq!((marked(there.path()), there.path().join(vault_rows::FILE).exists()), ([false; 2], false), "{name}: on trial it's only in the files");
        let numbers = vault.signed.generations();
        drop(vault);

        // Stopped in the middle of the next change by a version on trial, too.
        let mut vault = fixture(there.path());
        cut_at(Some("intent kept"));
        let id = vault.named("Second").unwrap().unwrap().id;
        assert!(vault.change(&id, given(json!({"values":{"password":"later-secret"}})), 7).is_err());
        drop(vault);
        trial(there.path(), false);
        let mut later = after.clone();
        later.items.iter_mut().find(|(name, _)| name == "Second").unwrap().1 = "later-secret".into();
        for step in [None, Some("records kept"), Some("items moved"), Some("grants moved")] {
            let there = copy_of(there.path());
            let mut vault = fixture(there.path());
            {
                let _writer = Writer::acquire(there.path()).unwrap();
                vault.recover_in_files().unwrap();
                cut_at(step);
                assert_eq!(vault.try_bring_into_rows().err().map(|error| error.message.contains(step.unwrap())), step.map(|_| true), "{name} at {step:?}");
                cut_at(None);
            }
            drop(vault);
            let mut vault = fixture(there.path());
            assert_eq!(seen(&mut vault), later, "{name} at {step:?}");
            assert_eq!(marked(there.path()), [true; 2], "{name} at {step:?}");
            assert_eq!(vault.signed.generations()["items"], numbers["items"] + 1, "{name}");
            assert_eq!(vault.signed.generations()["grants"], numbers["grants"], "{name}");
            // The next update's trial changes nothing: the version before it reads this, too.
            trial(there.path(), true);
            vault.add_for(login("On trial", "trial-secret"), 9, Some("mac".into()), None).unwrap();
            drop(vault);
            assert_eq!(seen(&mut fixture(there.path())).items.len(), later.items.len() + 1);
        }
    }
}

/// Where the way to `vault.db` can't be gone, everything goes on in the files.
#[test]
fn files_that_cant_be_taken_in_stay_what_counts() {
    let home = tempfile::tempdir().unwrap();
    trial(home.path(), true);
    let mut vault = fixture(home.path());
    vault.make().unwrap();
    with_two(&mut vault);
    trial(home.path(), false);
    // (Something is in the database's way.)
    let file = home.path().join(vault_rows::FILE);
    std::fs::create_dir(&file).unwrap();
    let id = vault.named("First").unwrap().unwrap().id;
    vault.change(&id, given(json!({"name":"Changed"})), 5).unwrap();
    assert_eq!((seen(&mut vault).items[0].0.as_str(), marked(home.path())), ("Changed", [false; 2]));
    std::fs::remove_dir(&file).unwrap();
    // A file somebody changed isn't taken in either, and stays as it is.
    let items = home.path().join("box/vault/items.json");
    let good = std::fs::read(&items).unwrap();
    let bad = String::from_utf8(good.clone()).unwrap().replace("Changed", "Another");
    std::fs::write(&items, &bad).unwrap();
    refuses(&mut fixture(home.path()), "a changed file");
    assert_eq!(std::fs::read_to_string(&items).unwrap(), bad);
    std::fs::write(&items, &good).unwrap();
    let mut vault = fixture(home.path());
    vault.change(&id, given(json!({"name":"Once more"})), 6).unwrap();
    assert_eq!((seen(&mut vault).items[0].0.as_str(), marked(home.path())), ("Once more", [true; 2]));
    drop(vault);
    // Its old file, put back after that.
    std::fs::write(&items, &good).unwrap();
    refuses(&mut fixture(home.path()), "the file from before");
}

/// What one change of a long list writes: its rows and its password, never the lists.
#[test]
fn a_change_of_a_long_list_leaves_the_rest_of_it_alone() {
    let home = tempfile::tempdir().unwrap();
    let mut vault = fixture(home.path());
    vault.make().unwrap();
    vault.add_many_for((0..2_000).map(|n| (login(&format!("Shop {n}"), "shop-secret"), None)).collect(), 1, "mac").unwrap();
    let log = home.path().join(format!("{}-wal", vault_rows::FILE));
    let id = vault.named("Shop 700").unwrap().unwrap().id;
    // (The log is folded into the file as it closes, and starts anew.)
    drop(vault);
    let mut vault = fixture(home.path());
    vault.items().unwrap();
    let before = std::fs::metadata(&log).map_or(0, |log| log.len());
    vault.change_logged(&id, given(json!({"name":"Renamed"})), 5, Some("mac".into())).unwrap();
    let written = std::fs::metadata(&log).unwrap().len() - before;
    assert!(written <= 12 * 4_120, "{written}");
    assert_eq!(vault.named("Renamed").unwrap().unwrap().id, id);
}

/// A real disk that's full at any point of a change, where `KUVO_TEST_SMALL_DISK` names a folder on
/// one of a few megabytes (`docs/testing.md`).
#[test]
fn a_full_disk_at_any_point_loses_nothing() {
    let Some(disk) = std::env::var_os("KUVO_TEST_SMALL_DISK").map(PathBuf::from) else { return };
    let filler = disk.join("filler");
    let fill = |leave: u64| {
        let mut file = std::fs::File::create(&filler).unwrap();
        let block = [1u8; 4096];
        while file.write_all(&block).is_ok() {}
        let size = file.metadata().unwrap().len();
        file.set_len(size.saturating_sub(leave)).unwrap();
    };
    let (mut refused, mut unread) = (0, 0);
    for trial_first in [false, true] {
        for (name, act) in ACTS {
            for leave in 0.. {
                let home = disk.join("home");
                let _ = std::fs::remove_dir_all(&home);
                std::fs::create_dir_all(&home).unwrap();
                if trial_first { trial(&home, true); }
                let mut vault = fixture(&home);
                vault.make().unwrap();
                with_two(&mut vault);
                let before = seen(&mut vault);
                if trial_first { trial(&home, false); }
                fill(leave * 4096);
                let done = act(&mut vault);
                // While it's full, what's there can be read, unless a change waits to be finished: then
                // it says so. It's never shown as nothing.
                match vault.items() {
                    Ok(items) => assert!(items.len() >= 2 || name == "remove" && items.len() == 1, "{name}: {leave}"),
                    Err(error) => {
                        assert!(vault.under_way().unwrap(), "{name}: {leave}: {error}");
                        unread += 1;
                    }
                }
                drop(vault);
                std::fs::remove_file(&filler).unwrap();
                let mut vault = fixture(&home);
                let after = seen(&mut vault);
                match done {
                    Ok(()) => assert_ne!(after, before, "{name}: {leave}"),
                    Err(_) => {
                        refused += 1;
                        let kept = |name: &str| after.items.iter().any(|(kept, _)| kept == name);
                        assert!(kept("Second") && (kept("First") || after != before), "{name}: {leave}");
                    }
                }
                // And it takes the change now, where it hadn't.
                if after == before {
                    act(&mut vault).unwrap();
                    assert_ne!(seen(&mut vault), before, "{name}: {leave}");
                }
                assert!(vault.signed.rows.pending().unwrap().is_none());
                if done.is_ok() && leave > 4 { break }
            }
        }
    }
    println!("refused {refused} times, unread {unread} times");
    assert!(refused >= 30, "{refused}");
}

#[test]
#[ignore = "a measurement"]
fn how_long_a_large_vault_takes() {
    for on_trial in [true, false] {
        let home = tempfile::tempdir().unwrap();
        if on_trial { trial(home.path(), true); }
        let mut vault = fixture(home.path());
        vault.make().unwrap();
        vault.add_many_for((0..5_000).map(|n| (login(&format!("Shop {n}"), "shop-secret"), None)).collect(), 1, "mac").unwrap();
        let id = vault.named("Shop 700").unwrap().unwrap().id;
        let time = |what: &str, act: &mut dyn FnMut()| {
            let since = std::time::Instant::now();
            (0..10).for_each(|_| act());
            println!("{} {what}: {:?} each", if on_trial { "files" } else { "rows" }, since.elapsed() / 10);
        };
        time("read", &mut || drop(vault.items().unwrap()));
        let mut n = 0;
        time("rename", &mut || { n += 1; vault.change_logged(&id, given(json!({"name":format!("Renamed {n}")})), 5, Some("mac".into())).unwrap(); });
    }
}

#[test]
fn a_rebuild_can_stop_and_resume_without_overwriting_the_damaged_file() {
    for step in ["replacement ready", "set aside", "replacement published"] {
        let home = tempfile::tempdir().unwrap();
        let mut vault = fixture(home.path());
        vault.make().unwrap();
        with_two(&mut vault);
        drop(vault);
        let file = home.path().join(vault_rows::FILE);
        std::fs::write(&file, b"damaged fixture").unwrap();
        let mut vault = fixture(home.path());
        vault.signed.remember(File::Items, 91);
        vault.signed.remember(File::Grants, 85);
        cut_at(Some(step));
        assert!(vault.rebuild_rows(&Catalogue::default(), "setup", "mac", true, true).is_err());
        cut_at(None);
        drop(vault);
        let mut vault = fixture(home.path());
        vault.signed.remember(File::Items, 91);
        vault.signed.remember(File::Grants, 85);
        vault.recover_if_pending().unwrap();
        if step != "replacement published" {
            vault.rebuild_rows(&Catalogue::default(), "setup", "mac", true, true).unwrap();
        }
        assert_eq!(std::fs::read(file.with_file_name("damaged").join("vault.db")).unwrap(), b"damaged fixture");
        assert_eq!(vault.signed.rows.head(Kind::Items).unwrap().unwrap().number, 92);
        assert_eq!(vault.signed.rows.head(Kind::Grants).unwrap().unwrap().number, 86);
        assert!(vault.rebuild_rows(&Catalogue::default(), "setup", "mac", true, true).is_err());
        with_two(&mut vault);
        assert_eq!(seen(&mut vault).items.len(), 2);
    }
}

#[test]
fn a_rebuild_can_stop_after_moving_the_only_proof_of_a_local_password() {
    let home = tempfile::tempdir().unwrap();
    let mut vault = fixture(home.path());
    vault.make().unwrap();
    with_two(&mut vault);
    let id = vault.named("First").unwrap().unwrap().id;
    vault.set_grant(&id, Who::Bots { bots: true }, Some(How::Own), 6, Vec::new()).unwrap();
    let before = seen(&mut vault);
    assert!(!before.grants.is_empty());
    drop(vault);
    rusqlite::Connection::open(home.path().join(vault_rows::FILE)).unwrap()
        .execute_batch("UPDATE head SET signature = 'damaged' WHERE kind = 2").unwrap();
    let mut vault = fixture(home.path());
    cut_at(Some("set aside"));
    assert!(vault.rebuild_rows(&Catalogue::default(), "setup", "mac", true, true).is_err());
    cut_at(None);
    drop(vault);
    let mut vault = fixture(home.path());
    vault.rebuild_rows(&Catalogue::default(), "setup", "mac", true, true).unwrap();
    assert_eq!(seen(&mut vault).items, before.items);
    assert!(vault.grants().unwrap().is_empty(), "no permissions without a signed list for the item");
}

#[test]
fn a_rebuild_can_stop_before_the_keychain_remembers_the_new_heads() {
    let home = tempfile::tempdir().unwrap();
    let helper = helper(home.path());
    let mut vault = on_mac(home.path());
    with_two(&mut vault);
    let id = vault.named("First").unwrap().unwrap().id;
    vault.set_grant(&id, Who::Bots { bots: true }, Some(How::Own), 6, Vec::new()).unwrap();
    drop(vault);
    let file = home.path().join(vault_rows::FILE);
    std::fs::write(&file, b"damaged fixture").unwrap();
    let mut vault = on_mac(home.path());
    let before = helper.lock().unwrap().generations.clone();
    cut_at(Some("replacement published"));
    assert!(vault.rebuild_rows(&Catalogue::default(), "setup", "mac", true, true).is_err());
    cut_at(None);
    drop(vault);
    assert_eq!(helper.lock().unwrap().generations, before);
    let mut vault = on_mac(home.path());
    vault.recover_if_pending().unwrap();
    let after = helper.lock().unwrap().generations.clone();
    for kind in [File::Items, File::Grants] {
        assert_eq!(after[kind.name()], before.get(kind.name()).copied().unwrap_or_default() + 1);
    }
    assert_eq!(helper.lock().unwrap().values.len(), 2);
    assert!(vault.items().unwrap().is_empty());
    assert!(!vault.state(false).unwrap().tampered);
}

#[test]
fn a_rebuild_matches_local_values_before_confirmation_and_counts_each_gap_once() {
    for mac in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let _helper = mac.then(|| helper(home.path()));
        let open = || if mac { on_mac(home.path()) } else { fixture(home.path()) };
        let mut vault = open();
        if !mac { vault.make().unwrap(); }
        with_two(&mut vault);
        let mut list = Catalogue { items: vault.items().unwrap(), ..Default::default() };
        for item in &mut list.items {
            item.fleet_setup = Some("setup".into());
            item.origin = Some("mac".into());
            item.revision = Some("current".into());
        }
        list.items.sort_by(|a, b| a.name.cmp(&b.name));
        let first = list.items[0].id.clone();
        let second = list.items[1].id.clone();
        list.items[0].only_on_computer = Some("mac".into());
        list.grants.push(Grant { item: first.clone(), who: Who::Bots { bots: true }, how: How::Ask, at: 8, computer: None });
        vault.add_for(login("Unlisted", "third-secret"), 2, Some("mac".into()), None).unwrap();
        let orphan = vault.named("Unlisted").unwrap().unwrap().id;
        drop(vault);
        let file = home.path().join(vault_rows::FILE);
        std::fs::write(&file, b"damaged fixture").unwrap();
        let mut vault = open();
        let preview = |vault: &mut Vault, list: &Catalogue, alone| vault.rebuild_rows(list, "setup", "mac", alone, false).unwrap();
        let count = |all, shared| Unavailable { all, shared };
        // On another computer's shared copy, only the original host can prove the revision.
        assert_eq!(preview(&mut vault, &list, false), count(2, 1));
        list.items[1].fields.push("unknown".into());
        assert_eq!(preview(&mut vault, &list, true), count(2, 0));
        list.items[1].fields.pop();
        list.items[1].ssh_public_key = Some("other key".into());
        assert_eq!(preview(&mut vault, &list, true), count(2, 0));
        list.items[1].ssh_public_key = None;
        assert_eq!(preview(&mut vault, &list, true), count(1, 0));
        assert_eq!(std::fs::read(&file).unwrap(), b"damaged fixture");
        assert!(!file.with_file_name("damaged").exists());
        assert_eq!(vault.rebuild_rows(&list, "setup", "mac", true, true).unwrap(), count(1, 0));
        vault.set_fleet_fence("setup", "mac", &Arc::new(list), None).unwrap();
        assert_eq!(vault.values(&first).unwrap()["password"].expose(), "first-secret");
        assert_eq!(vault.values(&second).unwrap()["password"].expose(), "second-secret");
        assert_eq!(vault.backend_values(&orphan).unwrap()["password"].expose(), "third-secret");
        assert!(vault.values(&orphan).is_err());
        let grants = vault.grants().unwrap();
        assert_eq!(grants.len(), 1);
        assert!(grants[0].how == How::Ask && grants[0].item == first);
    }
}

#[test]
fn a_rebuild_keeps_another_revision_to_give_back_without_the_lists_permissions() {
    use crate::vault::copies::Edit;
    let home = tempfile::tempdir().unwrap();
    let mut vault = fixture(home.path());
    vault.make().unwrap();
    let added = vault.prepare_fleet_edit("setup", "lab", &Catalogue::default(), "mac".into(),
        Edit::Add(login("Shop", "newer-fixture"), None)).unwrap();
    let current = added.item.clone().unwrap();
    let id = current.id.clone();
    let mut list = Catalogue {
        items: vec![current.clone()],
        grants: vec![Grant { item: id.clone(), who: Who::Bots { bots: true }, how: How::Own, at: 2, computer: None }],
        ..Default::default()
    };
    vault.keep_fleet_pending(&added).unwrap();
    vault.settle_fleet_pending(&added, &list, "lab").unwrap();
    drop(vault);
    // The main went back to an earlier list. Only the permissions here are damaged.
    list.items[0].revision = Some("earlier".into());
    let db = rusqlite::Connection::open(home.path().join(vault_rows::FILE)).unwrap();
    assert_eq!(db.execute("UPDATE head SET signature = 'damaged' WHERE kind = 2", []).unwrap(), 1);
    drop(db);
    let mut vault = fixture(home.path());
    assert_eq!(vault.rebuild_rows(&list, "setup", "lab", false, true).unwrap(), Unavailable { all: 1, shared: 1 });
    vault.reconcile_fleet_grants(&list).unwrap();
    let grants: Vec<Grant> = vault.read_for_change(File::Grants).unwrap().unwrap();
    assert!(grants.is_empty());
    let wanted = Returned { item: current, grants: Vec::new(), paused: None, changed: None };
    let (back, missing) = vault.prepare_fleet_returns("setup", "lab", vec![wanted], None, None, 1 << 20).unwrap();
    assert!(missing.is_empty());
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].id, id);
    assert_eq!(back[0].values.as_ref().unwrap()["password"].expose(), "newer-fixture");
}

#[cfg(unix)]
#[test]
fn a_failed_archive_check_does_not_stop_clearing_drafts() {
    let home = tempfile::tempdir().unwrap();
    let mut vault = fixture(home.path());
    vault.make().unwrap();
    with_two(&mut vault);
    let folder = home.path().join("box/vault");
    std::os::unix::fs::symlink("rebuilding.db", folder.join("rebuilding.db")).unwrap();
    let draft = folder.join("values/.kuvo-write-fixture");
    std::fs::write(&draft, "abandoned").unwrap();
    assert!(vault.signed.rows.retire_archives().is_err());
    assert!(vault.sweep_drafts().unwrap());
    assert!(!draft.exists());
}
