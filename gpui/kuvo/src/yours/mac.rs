//! What macOS does for your settings that GPUI doesn't: the Dock's count, the alert sound, which
//! editors are on this Mac, and this app's identifier.

use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::runtime::Bool;
use objc2_app_kit::{NSApplication, NSWorkspace};
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotificationRequest,
    UNNotificationSettings, UNNotificationSound, UNUserNotificationCenter,
};

use crate::notifications::{Delivery, Permission};

/// The count on the Dock icon; none at 0. Only from the main thread (where the app's views run);
/// elsewhere it's left as it is.
pub fn set_dock_count(count: usize) {
    let Some(main) = MainThreadMarker::new() else { return };
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    NSApplication::sharedApplication(main).dockTile().setBadgeLabel(label.as_deref());
}

/// Whether Kuvo is the active app (only known on the main thread; elsewhere taken as not).
pub fn app_active() -> bool {
    MainThreadMarker::new().is_some_and(|main| NSApplication::sharedApplication(main).isActive())
}

/// The system's permission for this app's notifications now.
fn permission(center: &UNUserNotificationCenter) -> Permission {
    let (tx, rx) = mpsc::channel();
    let answered = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
        // SAFETY: macOS hands a live settings object to the completion block.
        let status = unsafe { settings.as_ref() }.authorizationStatus();
        let _ = tx.send(status);
    });
    center.getNotificationSettingsWithCompletionHandler(&answered);
    let status = rx.recv_timeout(Duration::from_secs(2)).unwrap_or(UNAuthorizationStatus::NotDetermined);
    match status {
        UNAuthorizationStatus::Authorized
        | UNAuthorizationStatus::Provisional
        | UNAuthorizationStatus::Ephemeral => Permission::Allowed,
        UNAuthorizationStatus::Denied => Permission::Denied,
        UNAuthorizationStatus::NotDetermined => Permission::Unknown,
        _ => Permission::Unknown,
    }
}

/// Asks macOS's permission (the first time it asks you), returning whether it was allowed.
fn request(center: &UNUserNotificationCenter) -> bool {
    let (tx, rx) = mpsc::channel();
    let answered = RcBlock::new(move |granted: Bool, _: *mut NSError| {
        let _ = tx.send(granted.as_bool());
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &answered,
    );
    rx.recv_timeout(Duration::from_secs(10)).unwrap_or(false)
}

/// Posts a notification: `sound`, macOS's notification sound, which Focus and your choices in
/// System Settings › Notifications silence with the banner. Nothing outside an app bundle (the
/// framework stops a program that isn't one). It may wait on macOS: call it off the UI's thread.
pub fn post(tag: &str, title: &str, body: &str, sound: bool) -> Delivery {
    if bundle_id().is_none() {
        return Delivery { permission: Permission::Unavailable, shown: false };
    }
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let permission = match permission(&center) {
        Permission::Denied => return Delivery { permission: Permission::Denied, shown: false },
        Permission::Unknown => {
            let granted = request(&center);
            let permission = if granted { Permission::Allowed } else { Permission::Denied };
            if !granted {
                return Delivery { permission, shown: false };
            }
            permission
        }
        permission => permission,
    };
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    if sound {
        content.setSound(Some(&UNNotificationSound::defaultSound()));
    }
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(tag), &content, None);
    let (tx, rx) = mpsc::channel();
    let answered = RcBlock::new(move |error: *mut NSError| {
        let _ = tx.send(error.is_null());
    });
    center.addNotificationRequest_withCompletionHandler(&request, Some(&answered));
    let shown = rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false);
    Delivery { permission, shown }
}

/// Where the app with this bundle identifier is, where it's on this Mac.
pub fn app_with_id(id: &str) -> Option<PathBuf> {
    let url = NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(&NSString::from_str(id))?;
    url.path().map(|path| PathBuf::from(path.to_string()))
}

/// This app's bundle identifier (none for a build run outside a bundle).
pub fn bundle_id() -> Option<String> {
    NSBundle::mainBundle().bundleIdentifier().map(|id| id.to_string())
}
