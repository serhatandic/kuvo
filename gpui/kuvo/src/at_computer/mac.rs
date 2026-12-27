//! macOS: the last real input (the keyboard's, mouse's and trackpad's own, not what a program in
//! your session sends), the screen's lock, and the notices of sleep and logging out, which macOS
//! waits on.

use std::ptr::NonNull;
use std::sync::mpsc::Sender;
use std::time::Duration;

use block2::RcBlock;
use core_foundation::base::{CFType, TCFType as _};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::msg_send;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSNotification, NSNotificationCenter, NSString};

use super::{Event, System, leaving};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

/// `kCGEventSourceStateHIDSystemState`.
const HARDWARE: i32 = 1;
/// `kCGAnyInputEventType`.
const ANY_INPUT: u32 = u32::MAX;

pub struct Mac;

impl Mac {
    /// Called on the main thread, where macOS says these.
    pub fn follow(tell: Sender<Event>) -> Mac {
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        let said = |to: &NSNotificationCenter, name: &str, then: Box<dyn Fn()>| {
            let block = RcBlock::new(move |_: NonNull<NSNotification>| then());
            // SAFETY: no object or queue is named, so the block runs where macOS posts it, and only
            // hands the news on.
            let observer = unsafe { to.addObserverForName_object_queue_usingBlock(Some(&NSString::from_str(name)), None, None, &block) };
            // (Kept for as long as the app runs.)
            std::mem::forget(observer);
        };
        let locked = |locked: bool| -> Box<dyn Fn()> {
            let tell = tell.clone();
            Box::new(move || drop(tell.send(Event::Locked(locked))))
        };
        let leaves = |ends: bool| -> Box<dyn Fn()> {
            let tell = tell.clone();
            Box::new(move || leaving(&tell, ends))
        };
        said(&workspace, "NSWorkspaceSessionDidResignActiveNotification", locked(true));
        said(&workspace, "NSWorkspaceSessionDidBecomeActiveNotification", locked(false));
        said(&workspace, "NSWorkspaceWillSleepNotification", leaves(false));
        said(&workspace, "NSWorkspaceWillPowerOffNotification", leaves(true));
        for (name, on) in [("NSWorkspaceScreensDidSleepNotification", false), ("NSWorkspaceScreensDidWakeNotification", true)] {
            let display = tell.clone();
            said(&workspace, name, Box::new(move || drop(display.send(Event::Display(on)))));
        }
        let woke = tell.clone();
        said(&workspace, "NSWorkspaceDidWakeNotification", Box::new(move || drop(woke.send(Event::Woke))));
        let distributed: Option<Retained<AnyObject>> = AnyClass::get(c"NSDistributedNotificationCenter").and_then(|class| unsafe { msg_send![class, defaultCenter] });
        // (It is a notification center, by its class.)
        if let Some(distributed) = distributed.and_then(|center| center.downcast::<NSNotificationCenter>().ok()) {
            said(&distributed, "com.apple.screenIsLocked", locked(true));
            said(&distributed, "com.apple.screenIsUnlocked", locked(false));
        }
        Mac
    }
}

impl System for Mac {
    fn idle(&self) -> Option<Duration> {
        // SAFETY: takes and gives plain numbers.
        let seconds = unsafe { CGEventSourceSecondsSinceLastEventType(HARDWARE, ANY_INPUT) };
        Duration::try_from_secs_f64(seconds).ok()
    }

    fn locked(&self) -> bool {
        // SAFETY: the dictionary is this caller's to release, null without a session on screen.
        let session = unsafe { CGSessionCopyCurrentDictionary() };
        if session.is_null() {
            return true;
        }
        let session: CFDictionary<CFString, CFType> = unsafe { CFDictionary::wrap_under_create_rule(session) };
        let says = |key: &'static str| {
            let value = session.find(CFString::from_static_string(key))?;
            value.downcast::<CFBoolean>().map(bool::from).or_else(|| Some(value.downcast::<CFNumber>()?.to_i32()? != 0))
        };
        says("CGSSessionScreenIsLocked") == Some(true) || says("kCGSSessionOnConsoleKey") == Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_costs_next_to_nothing() {
        let started = std::time::Instant::now();
        for _ in 0..200 {
            assert!(Mac.idle().is_some());
            Mac.locked();
        }
        // (Ten seconds apart while you're away; a hundredth of a second each would still be 0.1%.)
        assert!(started.elapsed() / 200 < Duration::from_millis(10), "{:?}", started.elapsed() / 200);
    }
}
