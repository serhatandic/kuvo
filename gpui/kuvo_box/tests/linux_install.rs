//! The Linux desktop runs the release installer beside its binary and reaches its local Kuvo.
//! The shell installer is a stand-in; the app's installer and discovery code are real.
#![cfg(target_os = "linux")]

use kuvo_box::install::{End, Installer, REAL_ROOT};
use kuvo_box::place::this_mac;
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn the_installed_linux_app_runs_its_local_release_then_finds_its_kuvo() {
    let scratch = tempfile::tempdir().unwrap();
    let app = scratch.path().join("app");
    let release = app.join("box-release");
    let home = scratch.path().join("home");
    fs::create_dir_all(&release).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(release.join("boxes.json"), "{}").unwrap();
    let program = release.join("kuvo-install");
    fs::write(&program, r#"#!/bin/sh
[ "$#" = 1 ] || exit 2
case "$1" in
 status) printf '%s\n' '{"verdict":"fresh","verb":"new"}' ;;
 new) printf '%s\n' '{"result":"done","verdict":"ours","started":true}' ;;
 *) exit 2 ;;
esac
"#).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let installer = Installer::for_app(&app.join("kuvo"), None, &home).unwrap();
    assert_eq!(installer.root(), REAL_ROOT);
    assert_eq!(installer.set_up(&mut |_| {}).end, End::Started);
    let own = home.join(REAL_ROOT);
    fs::create_dir_all(own.join("desktop")).unwrap();
    assert!(this_mac(&home).is_none());
    fs::create_dir_all(own.join("bin")).unwrap();
    fs::create_dir_all(own.join("box")).unwrap();
    fs::write(own.join("box/kind"), "machine").unwrap();
    assert_eq!(this_mac(&home).unwrap().folder, own);
}
