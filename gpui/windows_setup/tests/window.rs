//! The setup's window, as Windows draws it while it changes.
#![cfg(windows)]

use std::{cell::RefCell, thread, time::Duration};

use kuvo_windows_setup::window::{self, Answers, Follower, Shows};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{GetObjectW, HGDIOBJ, LOGBRUSH},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{CWPRETSTRUCT, CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, WH_CALLWNDPROCRET, WM_CTLCOLORSTATIC},
};

/// The window's own background, light and dark, as Windows' drawing has it (the same bytes both ways).
const OWN: [u32; 2] = [0xf3f3f3, 0x202020];

thread_local! {
    /// What was behind the window's words, each time they were drawn.
    static BEHIND: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn answered(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: what Windows gives this hook, alive until it returns, and the brush it was answered.
    unsafe {
        let said = &*(l.0 as *const CWPRETSTRUCT);
        if code >= 0 && said.message == WM_CTLCOLORSTATIC {
            let mut brush = LOGBRUSH::default();
            GetObjectW(HGDIOBJ(said.lResult.0 as _), size_of::<LOGBRUSH>() as i32, Some((&raw mut brush).cast()));
            BEHIND.with_borrow_mut(|behind| behind.push(brush.lbColor.0));
        }
        CallNextHookEx(None, code, w, l)
    }
}

struct Nobody;

impl Answers for Nobody {
    fn pressed(&mut self, _: u16) {}
}

/// Windows draws the window in the middle of what changes it (its bar moving, its words changing), and
/// it's drawn in its own colours then too: never black, with its words on grey.
#[test]
#[ignore = "needs a desktop to draw on, which SSH has none of: run it in a signed-in session, with --ignored"]
fn it_is_drawn_in_its_own_colours_while_it_changes() {
    // SAFETY: a hook on this thread alone, taken out below.
    let hook = unsafe { SetWindowsHookExW(WH_CALLWNDPROCRET, Some(answered), None, GetCurrentThreadId()) }.unwrap();
    let work = |title: &str| Shows::Work { title: title.into(), line: "Version 1.0.0".into(), done: false };
    let follower = Follower::new();
    // (Before there's a window, so it's the first thing it hears, and it was never drawn yet.)
    follower.at(0.1);
    let setup = thread::spawn({
        let follower = follower.clone();
        move || {
            for part in 2..100 {
                follower.at(f64::from(part) / 100.);
                if part % 20 == 0 {
                    follower.show(work(&format!("At {part}…")));
                }
                thread::sleep(Duration::from_millis(5));
            }
            follower.show(Shows::Gone);
        }
    });
    window::run(work("Installing Kuvo…"), follower, Box::new(Nobody)).unwrap();
    setup.join().unwrap();
    // SAFETY: the hook from above.
    unsafe { UnhookWindowsHookEx(hook) }.unwrap();
    let behind = BEHIND.take();
    assert!(!behind.is_empty(), "its words were never drawn");
    let wrong = behind.iter().filter(|colour| !OWN.contains(colour)).count();
    assert_eq!(wrong, 0, "times its words were drawn on another colour, of {}", behind.len());
}
