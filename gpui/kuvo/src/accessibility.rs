//! Platform announcements for changes that need to be heard without moving focus.
//! Call once per change from the visible view, never on each render.

#[cfg(target_os = "macos")]
pub(crate) fn announce(words: &str) {
    use objc2::{MainThreadMarker, runtime::AnyObject};
    use objc2_app_kit::{
        NSAccessibilityAnnouncementKey, NSAccessibilityAnnouncementRequestedNotification, NSAccessibilityPostNotificationWithUserInfo, NSApplication,
    };
    use objc2_foundation::{NSDictionary, NSString};
    let Some(main) = MainThreadMarker::new() else { return };
    let Some(window) = NSApplication::sharedApplication(main).keyWindow() else {
        return;
    };
    let words = NSString::from_str(words);
    // SAFETY: AppKit's announcement notification takes an NSString under
    // its announcement key, posted on the active window on the main thread.
    unsafe {
        let info = NSDictionary::<NSString, AnyObject>::from_slices(&[NSAccessibilityAnnouncementKey], &[&words]);
        NSAccessibilityPostNotificationWithUserInfo(&window, NSAccessibilityAnnouncementRequestedNotification, Some(&info));
    }
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn announce(_: &str) {}
