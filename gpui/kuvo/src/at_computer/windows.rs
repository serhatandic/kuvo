//! Windows: its last input, and what it says of sleep, the lock and signing out, to a window of its
//! own that never shows.

use std::cell::RefCell;
use std::sync::mpsc::Sender;
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Power::RegisterSuspendResumeNotification;
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_SWITCHDESKTOP, OpenInputDesktop};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, RegisterClassW,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ENDSESSION, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT, WTS_REMOTE_CONNECT,
    WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::w;

use super::{Event, System, leaving};

thread_local! {
    static TELL: RefCell<Option<Sender<Event>>> = const { RefCell::new(None) };
}

pub struct Windows;

impl Windows {
    pub fn follow(tell: Sender<Event>) -> Windows {
        let _ = std::thread::Builder::new().name("kuvo sleep and lock".into()).spawn(move || {
            TELL.set(Some(tell));
            if let Err(error) = unsafe { listen() } {
                eprintln!("Windows won’t say when it sleeps or locks: {error}");
            }
        });
        Windows
    }
}

/// Makes the window and hears its messages, for as long as the app runs. (A top-level one: Windows
/// says the end of a session to no other kind.)
unsafe fn listen() -> windows::core::Result<()> {
    let class = WNDCLASSW { lpfnWndProc: Some(heard), lpszClassName: w!("KuvoSleepAndLock"), ..Default::default() };
    unsafe {
        RegisterClassW(&class);
        let window = CreateWindowExW(WINDOW_EX_STYLE(0), w!("KuvoSleepAndLock"), w!("Kuvo"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, None, None)?;
        WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION)?;
        RegisterSuspendResumeNotification(HANDLE(window.0), DEVICE_NOTIFY_WINDOW_HANDLE)?;
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

unsafe extern "system" fn heard(window: HWND, message: u32, word: WPARAM, long: LPARAM) -> LRESULT {
    TELL.with_borrow(|tell| {
        let Some(tell) = tell else { return };
        match (message, word.0 as u32) {
            (WM_POWERBROADCAST, PBT_APMSUSPEND) => leaving(tell, false),
            (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) => drop(tell.send(Event::Woke)),
            // (Zero: it was called off.)
            (WM_ENDSESSION, ends) if ends != 0 => leaving(tell, true),
            (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT) => drop(tell.send(Event::Locked(true))),
            (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => drop(tell.send(Event::Locked(false))),
            // (Back on a screen, it may still ask who you are: it's looked at again.)
            (WM_WTSSESSION_CHANGE, WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT) => drop(tell.send(Event::Woke)),
            _ => {}
        }
    });
    unsafe { DefWindowProcW(window, message, word, long) }
}

impl System for Windows {
    fn idle(&self) -> Option<Duration> {
        let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        // SAFETY: Windows writes only into `last`, whose size it's told.
        let ticks = unsafe { GetLastInputInfo(&mut last).as_bool().then(|| GetTickCount())? };
        // (Both turn over after 49 days.)
        Some(Duration::from_millis(ticks.wrapping_sub(last.dwTime).into()))
    }

    fn locked(&self) -> bool {
        // While it's locked, the desktop you work on can't be opened.
        match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCHDESKTOP) } {
            Ok(desktop) => {
                let _ = unsafe { CloseDesktop(desktop) };
                false
            }
            Err(_) => true,
        }
    }
}
