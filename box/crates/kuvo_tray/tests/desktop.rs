//! On a signed-in Windows desktop or an isolated Linux session bus, follow
//! the same menu and visibility changes as a running resident.
#![cfg(any(windows, target_os = "linux"))]
use kuvo_tray::{Mark, Menu, Question, Row, Target};
use std::time::Duration;
use tokio::sync::watch;

fn sample() -> Menu {
    Menu {
        mark: Mark::Waiting,
        tooltip: "Kuvo · Needs you".into(),
        rows: vec![
            Row::Header("Needs you".into()),
            Row::Entry(
                "Approve sign-in  ·  Studio".into(),
                Target::Session {
                    computer: "studio".into(),
                    session: "ses_test".into(),
                },
            ),
            Row::Separator,
            Row::Entry("Open Kuvo".into(), Target::App),
            Row::Ask(
                "Quit Kuvo".into(),
                Question {
                    title: "Quit Kuvo?".into(),
                    lines: vec!["A session is at work on this computer.".into()],
                    button: "Quit Anyway".into(),
                },
                Target::Quit,
            ),
        ],
    }
}

#[cfg(target_os = "linux")]
struct Watcher(tokio::sync::mpsc::Sender<String>);

#[cfg(target_os = "linux")]
#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(&self, service: String) {
        self.0.send(service).await.unwrap();
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "run under dbus-run-session without a tray watcher"]
async fn a_missing_host_can_arrive_later_and_open_the_waiting_session() {
    use zbus::{
        Proxy,
        zvariant::{OwnedValue, Value},
    };
    let (menus, source) = watch::channel(Some(sample()));
    let (status, mut reported) = watch::channel(None);
    let (actions, mut selected) = tokio::sync::mpsc::channel(8);
    let task = tokio::spawn(kuvo_tray::run(source, actions, status));
    tokio::time::timeout(Duration::from_secs(10), async {
        reported
            .wait_for(|value| *value == Some(false))
            .await
            .unwrap();
        let (registered, mut items) = tokio::sync::mpsc::channel(2);
        let bus = zbus::connection::Builder::session()
            .unwrap()
            .serve_at("/StatusNotifierWatcher", Watcher(registered))
            .unwrap()
            .name("org.kde.StatusNotifierWatcher")
            .unwrap()
            .build()
            .await
            .unwrap();
        for turn in 0..2 {
            if turn != 0 {
                menus.send(Some(sample())).unwrap();
            }
            let name = items.recv().await.unwrap();
            let item = Proxy::new(
                &bus,
                name.as_str(),
                "/StatusNotifierItem",
                "org.kde.StatusNotifierItem",
            )
            .await
            .unwrap();
            let icons: Vec<(i32, i32, Vec<u8>)> = item.get_property("IconPixmap").await.unwrap();
            assert!(
                icons
                    .iter()
                    .any(|(w, h, data)| *w == 22 && *h == 22 && data.len() == 22 * 22 * 4)
            );
            let menu = Proxy::new(&bus, name.as_str(), "/MenuBar", "com.canonical.dbusmenu")
                .await
                .unwrap();
            let label: OwnedValue = menu.call("GetProperty", &(2i32, "label")).await.unwrap();
            assert_eq!(
                String::try_from(label).unwrap(),
                "Approve sign-in  ·  Studio"
            );
            let _: () = menu
                .call("Event", &(2i32, "clicked", Value::new(0i32), 0u32))
                .await
                .unwrap();
            assert_eq!(
                selected.recv().await,
                Some(Target::Session {
                    computer: "studio".into(),
                    session: "ses_test".into()
                })
            );
            // Quit opens on what it asks (5: the row, 6: what stops, 7: a line, 8: the button).
            let label: OwnedValue = menu.call("GetProperty", &(6i32, "label")).await.unwrap();
            assert_eq!(String::try_from(label).unwrap(), "A session is at work on this computer.");
            let enabled: OwnedValue = menu.call("GetProperty", &(6i32, "enabled")).await.unwrap();
            assert!(!bool::try_from(enabled).unwrap());
            let _: () = menu
                .call("Event", &(8i32, "clicked", Value::new(0i32), 0u32))
                .await
                .unwrap();
            assert_eq!(selected.recv().await, Some(Target::Quit));
            let _: () = item.call("Activate", &(0i32, 0i32)).await.unwrap();
            assert_eq!(selected.recv().await, Some(Target::App));
            menus.send(None).unwrap();
            reported.wait_for(|value| value.is_none()).await.unwrap();
        }
        drop(menus);
        task.await.unwrap();
    })
    .await
    .unwrap();
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "needs Explorer on a signed-in desktop"]
async fn explorer_shows_the_icon_opens_the_question_and_hides_and_shows_again() {
    use std::ptr::null_mut;
    use windows_sys::{
        Win32::{
            Foundation::RECT,
            UI::{Shell::*, WindowsAndMessaging::*},
        },
        core::w,
    };
    let (menus, source) = watch::channel(Some(sample()));
    let (status, mut reported) = watch::channel(None);
    let (actions, mut selected) = tokio::sync::mpsc::channel(8);
    let task = tokio::spawn(kuvo_tray::run(source, actions, status));
    tokio::time::timeout(Duration::from_secs(12), async {
        for (turn, shown) in [true, false, true, false].into_iter().enumerate() {
            reported.changed().await.unwrap();
            assert_eq!(*reported.borrow(), shown.then_some(true));
            // SAFETY: look up our own window only, with a valid output buffer.
            let (window, thread, found) = unsafe {
                let mut hwnd = null_mut();
                let mut pid = 0;
                let thread = loop {
                    hwnd = FindWindowExW(null_mut(), hwnd, w!("KuvoTray"), std::ptr::null());
                    assert!(!hwnd.is_null());
                    let owner = GetWindowThreadProcessId(hwnd, &mut pid);
                    if pid == std::process::id() {
                        break owner;
                    }
                };
                let info = NOTIFYICONIDENTIFIER {
                    cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                    hWnd: hwnd,
                    uID: 1,
                    ..Default::default()
                };
                let found = Shell_NotifyIconGetRect(&info, &mut RECT::default()) >= 0;
                (hwnd, thread, found)
            };
            assert_eq!(found, shown);
            println!("Explorer reports visible = {found}");
            if shown {
                // SAFETY: only post to the test thread's own windows. No global input.
                unsafe {
                    PostMessageW(window, WM_APP + 1, 0, NIN_SELECT as isize);
                    PostMessageW(window, WM_APP + 1, 0, WM_CONTEXTMENU as isize);
                }
                assert_eq!(selected.recv().await, Some(Target::App));
                println!("Activation opens Kuvo");
                loop {
                    // SAFETY: only read the menu of this thread's popup and direct
                    // navigation to the window owning its modal tracking loop.
                    let ready = unsafe {
                        let mut popup = null_mut();
                        loop {
                            popup =
                                FindWindowExW(null_mut(), popup, w!("#32768"), std::ptr::null());
                            if popup.is_null() {
                                break false;
                            }
                            if GetWindowThreadProcessId(popup, null_mut()) != thread {
                                continue;
                            }
                            let menu = SendMessageW(popup, MN_GETHMENU, 0, 0) as HMENU;
                            if menu.is_null() {
                                break false;
                            }
                            assert_eq!(GetMenuItemCount(menu), 5);
                            assert_ne!(GetMenuState(menu, 0, MF_BYPOSITION) & MF_GRAYED, 0);
                            println!("Menu open with five rows, heading disabled");
                            // The first arrow may highlight the disabled heading. Use
                            // the unique initial of the question instead.
                            assert_ne!(PostMessageW(popup, WM_CHAR, 'a' as usize, 1), 0);
                            break true;
                        }
                    };
                    if ready {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                assert_eq!(
                    selected.recv().await,
                    Some(Target::Session {
                        computer: "studio".into(),
                        session: "ses_test".into()
                    })
                );
            }
            if shown {
                println!("Selected Studio question");
            }
            if turn < 3 {
                menus.send((!shown).then(sample)).unwrap();
            }
        }
        drop(menus);
        task.await.unwrap();
    })
    .await
    .unwrap();
}
