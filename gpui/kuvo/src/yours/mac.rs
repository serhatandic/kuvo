//! What macOS does for your settings that GPUI doesn't: the Dock's count, the alert sound, which
//! editors are on this Mac, and this app's identifier.

use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use gpui::{App, AppContext as _};
use objc2::MainThreadMarker;
use objc2::runtime::Bool;
use objc2_app_kit::{NSApplication, NSWorkspace};
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotificationRequest,
    UNNotificationSettings, UNNotificationSound, UNUserNotificationCenter,
};

use crate::notifications::{Delivery, Permission, Post, PostDone};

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

/// Whether you told macOS not to show this app's notifications (none asked outside an app bundle).
pub fn notifications_refused() -> bool {
    bundle_id().is_some() && permission(&UNUserNotificationCenter::currentNotificationCenter()) == Permission::Denied
}

/// A first-time prompt can stay open as long as the person needs. Let macOS keep the block
/// and suspend just this post until it answers or releases it.
fn request(
    start: impl FnOnce(&block2::DynBlock<dyn Fn(Bool, *mut NSError)>),
) -> impl Future<Output = Permission> {
    let (tx, rx) = async_channel::bounded(1);
    let answered = RcBlock::new(move |granted: Bool, error: *mut NSError| {
        let permission = if !error.is_null() {
            Permission::Unknown
        } else if granted.as_bool() {
            Permission::Allowed
        } else {
            Permission::Denied
        };
        let _ = tx.try_send(permission);
    });
    start(&answered);
    async move { rx.recv().await.unwrap_or(Permission::Unknown) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[gpui::test]
    fn notification_prompt_waits_for_the_choice(cx: &mut gpui::TestAppContext) {
        for (choice, expected) in [(Bool::YES, Permission::Allowed), (Bool::NO, Permission::Denied)] {
            let (tx, prompt) = mpsc::channel();
            let mut result = Box::pin(request(move |callback| tx.send(callback.copy()).unwrap()));
            assert_eq!(result.as_mut().now_or_never(), None);
            cx.executor().advance_clock(Duration::from_secs(30));
            assert_eq!(result.as_mut().now_or_never(), None);
            prompt.try_recv().unwrap().call((choice, std::ptr::null_mut()));
            assert_eq!(result.now_or_never(), Some(expected));
        }
        assert_eq!(request(|_| {}).now_or_never(), Some(Permission::Unknown));
    }

    /// Only the Mac's settings, prompt and system banners are stand-ins.
    #[gpui::test]
    fn notification_prompt_only_releases_the_first_banner(cx: &mut gpui::TestAppContext) {
        let (allow, choices) = async_channel::bounded::<()>(1);
        let (shown, banners) = mpsc::channel();
        let (reported, deliveries) = mpsc::channel();
        let post = |id, current| {
            let (choices, shown, reported) = (choices.clone(), shown.clone(), reported.clone());
            cx.update(|cx| post_with(
                cx,
                move || current,
                async move { let _ = choices.recv().await; Permission::Allowed },
                move || { shown.send(id).unwrap(); Some(true) },
                Box::new(move |result| reported.send((id, result)).unwrap()),
            ));
        };
        // Two posts arrive together while checking settings, then more during the prompt.
        post(1, Permission::Unknown);
        post(2, Permission::Unknown);
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(7_200));
        for id in 3..=6 {
            post(id, Permission::Unknown);
            cx.run_until_parked();
        }
        assert!(banners.try_recv().is_err() && deliveries.try_recv().is_err());
        // A single choice wakes every request the Mac received.
        allow.close();
        cx.run_until_parked();
        assert_eq!(banners.try_iter().collect::<Vec<_>>(), [1]);
        assert_eq!(deliveries.try_iter().collect::<Vec<_>>(), [
            (1, Delivery { permission: Permission::Allowed, shown: Some(true) }),
        ]);

        // With permission already granted, simultaneous posts still get their own banners.
        post(7, Permission::Allowed);
        post(8, Permission::Allowed);
        cx.run_until_parked();
        let mut shown = banners.try_iter().collect::<Vec<_>>();
        shown.sort_unstable();
        assert_eq!(shown, [7, 8]);
    }
}

/// Nothing outside an app bundle (the framework stops a program that isn't one).
pub fn post(post: Post, done: PostDone, cx: &mut App) {
    post_with(cx, || {
        if bundle_id().is_none() {
            return Permission::Unavailable;
        }
        permission(&UNUserNotificationCenter::currentNotificationCenter())
    }, async {
        request(|answered| {
            let center = UNUserNotificationCenter::currentNotificationCenter();
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound | UNAuthorizationOptions::Badge,
                answered,
            );
        }).await
    }, move || show(post), done);
}

/// One settings lookup per app at a time. Preserve concurrent posts when permission is
/// already granted. If a prompt is needed, only the post that started the lookup waits.
enum PendingPermission {
    Checking(Vec<Box<dyn FnOnce(Permission) + Send>>),
    Asking,
}

impl gpui::Global for PendingPermission {}

fn post_with(
    cx: &mut App,
    check: impl FnOnce() -> Permission + Send + 'static,
    ask: impl Future<Output = Permission> + Send + 'static,
    show: impl FnOnce() -> Option<bool> + Send + 'static,
    done: PostDone,
) {
    let deliver = move |permission| {
        let shown = if permission == Permission::Allowed { show() } else { Some(false) };
        done(Delivery { permission, shown });
    };
    if cx.has_global::<PendingPermission>() {
        if let PendingPermission::Checking(others) = cx.global_mut::<PendingPermission>() {
            others.push(Box::new(deliver));
        }
        // During the prompt, leave the bell alone and drop the banner and its receipt.
        return;
    }
    cx.set_global(PendingPermission::Checking(Vec::new()));
    cx.spawn(async move |cx| {
        let mut permission = cx.background_spawn(async move { check() }).await;
        if permission == Permission::Unknown {
            // Release the other posts before waiting, however long the choice takes.
            cx.update(|cx| cx.set_global(PendingPermission::Asking));
            permission = cx.background_spawn(ask).await;
        }
        let pending = cx.update(|cx| cx.remove_global::<PendingPermission>());
        cx.background_spawn(async move { deliver(permission) }).detach();
        if let PendingPermission::Checking(others) = pending {
            for deliver in others {
                cx.background_spawn(async move { deliver(permission) }).detach();
            }
        }
    }).detach();
}

/// The notification sound plays only where Focus and System Settings allow it.
fn show(Post { tag, title, body, sound }: Post) -> Option<bool> {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&title));
    content.setBody(&NSString::from_str(&body));
    if sound {
        content.setSound(Some(&UNNotificationSound::defaultSound()));
    }
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&tag), &content, None);
    let (tx, rx) = mpsc::channel();
    let answered = RcBlock::new(move |error: *mut NSError| {
        let _ = tx.send(error.is_null());
    });
    let center = UNUserNotificationCenter::currentNotificationCenter();
    center.addNotificationRequest_withCompletionHandler(&request, Some(&answered));
    rx.recv_timeout(Duration::from_secs(5)).ok()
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
