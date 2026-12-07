//! Making sure it's you before what lets something use what's yours from now on (Always Allow, a
//! vault item given from now on, who can use it), and before a saved value is shown: Touch ID, an
//! Apple Watch or the Mac's password (LocalAuthentication's `deviceOwnerAuthentication`), or
//! Windows Hello. Every such step goes through [`ConfirmYou`] or [`SeeValues`], which tests stand
//! in for. Where the app can ask, it says so to each box with its settings requests
//! (`kuvo_box::client::set_confirms_you`), which offers those steps only then.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{App, Global};

/// What asks. `reason` completes macOS's "Kuvo is trying to …" ("let Scout use “GitHub” from now
/// on"); true once it's you. It waits for the answer: called off the main thread.
#[derive(Clone)]
pub struct ConfirmYou(pub Arc<dyn Fn(&str) -> bool + Send + Sync>);

impl Global for ConfirmYou {}

impl ConfirmYou {
    /// This computer's own check, where the app has one (macOS); none elsewhere yet.
    pub fn here() -> Option<ConfirmYou> {
        #[cfg(target_os = "macos")]
        {
            Some(ConfirmYou(Arc::new(|reason: &str| mac::ask(reason) == Answer::Yes)))
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// The app's, where it can ask.
    pub fn of(cx: &App) -> Option<ConfirmYou> {
        cx.try_global::<ConfirmYou>().cloned()
    }
}

/// What the system's check said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// It's you.
    Yes,
    /// Cancelled, or not you: nothing is shown, and nothing is said.
    No,
    /// This computer has no such check (no password on this Mac, Windows Hello not set up): the
    /// value is shown as it would be without one.
    NoCheck,
    /// It has one, but it couldn't ask now: one quiet line.
    CantAsk,
}

/// How long one approval to see saved values lasts in this app (#5588).
pub const APPROVAL_LASTS: Duration = Duration::from_secs(5 * 60);

/// What a saved value's Show asks first (#5588): the system's own check, once for every value
/// shown in the next [`APPROVAL_LASTS`] in this app. The approval ends when the screen locks
/// ([`SeeValues::forget`]) or the app quits (it's kept nowhere but here). Where there's none
/// (Linux, for now), values show without asking.
#[derive(Clone)]
pub struct SeeValues(Arc<Seeing>);

struct Seeing {
    ask: Box<dyn Fn(&str) -> Answer + Send + Sync>,
    now: Box<dyn Fn() -> Instant + Send + Sync>,
    approved: Mutex<Option<Instant>>,
    /// Held while the system asks: one ask at a time, and a second Show meanwhile takes its answer.
    asking: Mutex<()>,
}

impl Global for SeeValues {}

impl SeeValues {
    /// `ask`: the system's check (a stand-in in tests); `now`: the clock it's timed by.
    pub fn new(ask: impl Fn(&str) -> Answer + Send + Sync + 'static, now: impl Fn() -> Instant + Send + Sync + 'static) -> SeeValues {
        SeeValues(Arc::new(Seeing { ask: Box::new(ask), now: Box::new(now), approved: Mutex::new(None), asking: Mutex::new(()) }))
    }

    /// The app's, where it has a check.
    pub fn of(cx: &App) -> Option<SeeValues> {
        cx.try_global::<SeeValues>().cloned()
    }

    /// Whether a value may be shown now, for `reason` ("show the password for Stripe"): within
    /// [`APPROVAL_LASTS`] of the last approval at once, else asked. Waits for the answer: called
    /// off the main thread.
    pub fn check(&self, reason: &str) -> Answer {
        let fresh = |at: &Instant| (self.0.now)().saturating_duration_since(*at) < APPROVAL_LASTS;
        let approved = || self.0.approved.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref().is_some_and(fresh);
        if approved() {
            return Answer::Yes;
        }
        let _asking = self.0.asking.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if approved() {
            return Answer::Yes;
        }
        let answer = (self.0.ask)(reason);
        if answer == Answer::Yes {
            *self.0.approved.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((self.0.now)());
        }
        answer
    }

    /// The screen locked: the next value shown asks again.
    pub fn forget(&self) {
        *self.0.approved.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

/// Sets the app up to make sure it's you where it can, and says so to boxes.
pub fn init(cx: &mut App) {
    if let Some(confirm) = ConfirmYou::here() {
        cx.set_global(confirm);
        kuvo_box::client::set_confirms_you(true);
    }
    #[cfg(target_os = "macos")]
    {
        let seeing = SeeValues::new(mac::ask, Instant::now);
        let forget = seeing.clone();
        mac::when_the_screen_locks(move || forget.forget());
        cx.set_global(seeing);
    }
    #[cfg(windows)]
    {
        let seeing = SeeValues::new(hello::ask, Instant::now);
        let forget = seeing.clone();
        hello::when_the_screen_locks(move || forget.forget());
        cx.set_global(seeing);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::NSString;

    use super::Answer;

    #[link(name = "LocalAuthentication", kind = "framework")]
    unsafe extern "C" {}

    /// `LAPolicyDeviceOwnerAuthentication`: Touch ID, an Apple Watch, or the Mac's password.
    const DEVICE_OWNER: isize = 2;
    /// `LAErrorPasscodeNotSet`: this Mac has no password, so there's nothing to ask.
    const NO_PASSWORD: isize = -5;
    /// Cancelled by you, the app or the system, a failed try, or "Use Password…" turned away.
    const DECLINED: [isize; 5] = [-1, -2, -3, -4, -9];

    /// What LocalAuthentication's reply means: approved, or its error's code.
    pub(super) fn answer_of(ok: bool, code: Option<isize>) -> Answer {
        match (ok, code) {
            (true, _) => Answer::Yes,
            (false, Some(code)) if DECLINED.contains(&code) => Answer::No,
            (false, Some(NO_PASSWORD)) => Answer::NoCheck,
            (false, _) => Answer::CantAsk,
        }
    }

    fn code(error: *mut AnyObject) -> Option<isize> {
        (!error.is_null()).then(|| unsafe { msg_send![&*error, code] })
    }

    /// Asks, and waits for the answer (macOS answers on a queue of its own).
    pub fn ask(reason: &str) -> Answer {
        let Some(class) = AnyClass::get(c"LAContext") else { return Answer::CantAsk };
        let context: Option<Retained<AnyObject>> = unsafe { msg_send![class, new] };
        let Some(context) = context else { return Answer::CantAsk };
        let mut error: *mut AnyObject = std::ptr::null_mut();
        let can: Bool = unsafe { msg_send![&*context, canEvaluatePolicy: DEVICE_OWNER, error: &mut error] };
        if !can.as_bool() {
            return if code(error) == Some(NO_PASSWORD) { Answer::NoCheck } else { Answer::CantAsk };
        }
        let (tell, heard) = std::sync::mpsc::channel::<Answer>();
        let answered = RcBlock::new(move |ok: Bool, error: *mut AnyObject| {
            let _ = tell.send(answer_of(ok.as_bool(), code(error)));
        });
        let reason = NSString::from_str(reason);
        unsafe {
            let _: () = msg_send![&*context, evaluatePolicy: DEVICE_OWNER, localizedReason: &*reason, reply: &*answered];
        }
        heard.recv().unwrap_or(Answer::CantAsk)
    }

    /// Calls `then` each time the screen locks (`com.apple.screenIsLocked`), the Mac goes to sleep
    /// or its displays do, or you switch to another user, for as long as the app runs. (Rust's
    /// clock stops while a Mac sleeps, so sleeping ends an approval too.)
    pub fn when_the_screen_locks(then: impl Fn() + 'static) {
        let then = std::rc::Rc::new(then);
        let observe = |center: Option<Retained<AnyObject>>, name: &str| {
            let Some(center) = center else { return };
            let name = NSString::from_str(name);
            let then = then.clone();
            let block = RcBlock::new(move |_: std::ptr::NonNull<AnyObject>| then());
            let observer: Option<Retained<AnyObject>> = unsafe {
                msg_send![&*center, addObserverForName: &*name, object: std::ptr::null::<AnyObject>(), queue: std::ptr::null::<AnyObject>(), usingBlock: &*block]
            };
            // (Kept for the app's life: it's what's told.)
            std::mem::forget(observer);
        };
        if let Some(class) = AnyClass::get(c"NSDistributedNotificationCenter") {
            observe(unsafe { msg_send![class, defaultCenter] }, "com.apple.screenIsLocked");
        }
        if let Some(class) = AnyClass::get(c"NSWorkspace") {
            let workspace: Option<Retained<AnyObject>> = unsafe { msg_send![class, sharedWorkspace] };
            if let Some(workspace) = workspace {
                for name in ["NSWorkspaceWillSleepNotification", "NSWorkspaceScreensDidSleepNotification", "NSWorkspaceSessionDidResignActiveNotification"] {
                    observe(unsafe { msg_send![&*workspace, notificationCenter] }, name);
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn local_authentications_answers_mean_what_they_say() {
            assert_eq!(answer_of(true, None), Answer::Yes);
            // Cancelled by you, the app or the system; a failed try; "Use Password…" turned away.
            for code in [-1, -2, -3, -4, -9] {
                assert_eq!(answer_of(false, Some(code)), Answer::No, "{code}");
            }
            assert_eq!(answer_of(false, Some(-5)), Answer::NoCheck, "no password on this Mac");
            for code in [-1004, -10, -6] {
                assert_eq!(answer_of(false, Some(code)), Answer::CantAsk, "{code}");
            }
            assert_eq!(answer_of(false, None), Answer::CantAsk);
        }
    }
}

#[cfg(windows)]
mod hello {
    use windows::Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability};
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    use windows::core::{HSTRING, factory};
    use windows_future::IAsyncOperation;

    use super::Answer;

    /// Asks Windows Hello where it's set up, over the app's window, and waits for the answer.
    pub fn ask(reason: &str) -> Answer {
        match UserConsentVerifier::CheckAvailabilityAsync().and_then(|asked| asked.get()) {
            Ok(UserConsentVerifierAvailability::Available) => {}
            Ok(UserConsentVerifierAvailability::DeviceBusy) | Err(_) => return Answer::CantAsk,
            // Not set up for this account, no device, or turned off by policy.
            Ok(_) => return Answer::NoCheck,
        }
        let asked = factory::<UserConsentVerifier, IUserConsentVerifierInterop>().and_then(|interop| unsafe {
            interop.RequestVerificationForWindowAsync::<IAsyncOperation<UserConsentVerificationResult>>(GetForegroundWindow(), &HSTRING::from(reason))
        });
        match asked.and_then(|asked| asked.get()) {
            Ok(UserConsentVerificationResult::Verified) => Answer::Yes,
            Ok(UserConsentVerificationResult::Canceled | UserConsentVerificationResult::RetriesExhausted) => Answer::No,
            Ok(UserConsentVerificationResult::NotConfiguredForUser | UserConsentVerificationResult::DeviceNotPresent | UserConsentVerificationResult::DisabledByPolicy) => Answer::NoCheck,
            _ => Answer::CantAsk,
        }
    }

    /// Calls `then` when the screen locks: while it's locked the desktop you work on can't be
    /// opened, which a thread of its own looks at every two seconds, for as long as the app runs.
    pub fn when_the_screen_locks(then: impl Fn() + Send + 'static) {
        use windows::Win32::System::StationsAndDesktops::{CloseDesktop, DESKTOP_SWITCHDESKTOP, OpenInputDesktop, DESKTOP_CONTROL_FLAGS};
        let _ = std::thread::Builder::new().name("kuvo-screen-lock".into()).spawn(move || {
            let mut was_locked = false;
            loop {
                let locked = match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCHDESKTOP) } {
                    Ok(desktop) => {
                        let _ = unsafe { CloseDesktop(desktop) };
                        false
                    }
                    Err(_) => true,
                };
                if locked && !was_locked {
                    then();
                }
                was_locked = locked;
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        });
    }
}
