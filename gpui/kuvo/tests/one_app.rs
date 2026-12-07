//! One Kuvo app for each Kuvo home on Windows and Linux (#5081): opened again, or by a
//! `kuvo-code://` link, a launch hands its links to the app already open and ends, so the window
//! that's open comes to the front with the link. Real: the named pipe (Windows) or the socket and
//! its lock (Linux), in a scratch home's folder. macOS keeps one app itself, so not run there.
#![cfg(not(target_os = "macos"))]

use kuvo::one_app::{Claim, address, claim};

#[test]
fn a_second_launch_hands_its_link_to_the_app_already_open() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join(".kuvo-code").join("desktop");
    let Claim::First(handed) = claim(&folder, &[]) else { panic!("the first launch is the app") };

    let link = "kuvo-code://open?session=ses_abc123".to_owned();
    assert!(matches!(claim(&folder, std::slice::from_ref(&link)), Claim::Handed), "a second launch hands over and ends");
    assert_eq!(handed.recv_blocking().unwrap(), vec![link]);

    // Opened again with no link: handed over all the same, so the open window comes to the front.
    assert!(matches!(claim(&folder, &[]), Claim::Handed));
    assert_eq!(handed.recv_blocking().unwrap(), Vec::<String>::new());
    assert!(handed.is_empty(), "each launch handed over once");
}

#[test]
fn another_kuvo_homes_app_is_an_app_of_its_own() {
    let home = tempfile::tempdir().unwrap();
    let Claim::First(_mine) = claim(&home.path().join("a").join("desktop"), &[]) else { panic!("the first launch is the app") };
    assert!(matches!(claim(&home.path().join("b").join("desktop"), &[]), Claim::First(_)), "a test's home never hands over to the real app");
}

/// One that connects and says nothing is let go of, so the next launch still hands over instead of
/// opening a second app.
#[test]
fn a_launch_is_handed_over_though_another_connected_and_says_nothing() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("desktop");
    let Claim::First(handed) = claim(&folder, &[]) else { panic!("the first launch is the app") };
    #[cfg(unix)]
    let _silent = std::os::unix::net::UnixStream::connect(address(&folder)).unwrap();
    #[cfg(windows)]
    let _silent = std::fs::File::options().read(true).write(true).open(address(&folder)).unwrap();
    let link = "kuvo-code://open?session=ses_abc123".to_owned();
    assert!(matches!(claim(&folder, std::slice::from_ref(&link)), Claim::Handed));
    assert_eq!(handed.recv_blocking().unwrap(), vec![link]);
}

/// An app that's quitting takes nothing (it closes what it's handed, `main.rs`): the launch becomes
/// the app, with its link, and the next hands over to it, instead of both ending or two staying.
#[test]
fn a_launch_as_the_app_quits_becomes_the_app() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("desktop");
    let Claim::First(handed) = claim(&folder, &[]) else { panic!("the first launch is the app") };
    handed.close();
    let link = "kuvo-code://open?session=ses_abc123".to_owned();
    let Claim::First(next) = claim(&folder, std::slice::from_ref(&link)) else { panic!("the launch is the app now") };
    assert!(handed.recv_blocking().is_err(), "the app that quit took nothing");
    assert!(matches!(claim(&folder, std::slice::from_ref(&link)), Claim::Handed));
    assert_eq!(next.recv_blocking().unwrap(), vec![link]);
}
