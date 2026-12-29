//! Sparkle, the updater 0.7 had, driven from Rust. The bundle carries it in
//! `Contents/Frameworks/Sparkle.framework` and names its feed and key in Info.plist
//! (`scripts/build-desktop-app.sh`); it's loaded as the app opens, never linked, so a build run
//! outside a bundle (`cargo run`, the tests) has none and says it doesn't update itself.
//!
//! Sparkle's own windows are the update prompt (what's new, the download, Install and Relaunch),
//! COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
//! as in 0.7. When it last looked is kept in the app's defaults, where 0.7 kept it under the same
//! bundle ID; so is whether it gets betas ([`super::BETAS_KEY`]), as chosen for every computer,
//! which this delegate turns into the feed's channels.

use std::cell::Cell;
use std::ffi::c_void;

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{NSBundle, NSDate, NSError, NSSet, NSString, NSURL, NSUserDefaults};
use kuvo_installed_app::releases::{RELEASES, SECOND_RELEASES, at_second};

use super::{AppStep, BETAS_KEY, Can, Facts, NOT_THIS_BUILD, Updater, version, wants_betas};

/// What Sparkle says changes, watched so the page and the menu follow it.
const WATCHED: &[&str] = &["canCheckForUpdates", "sessionInProgress", "lastUpdateCheckDate"];

/// Which of the releases' two addresses it reads. The second is looked at once, in the background, after a
/// check that couldn't reach the first or didn't find the file there (as Kuvo's updater does:
/// `kuvo_keeper::fetch`).
#[derive(Clone, Copy, PartialEq)]
enum Address {
    First,
    /// The first came to nothing: the second is next, once Sparkle is done with this check.
    Missed,
    Second,
}

pub struct Ivars {
    tell: async_channel::Sender<()>,
    address: Cell<Address>,
    /// The feed it reads at the first address.
    feed: fn() -> Option<String>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Delegate` doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KuvoUpdaterDelegate"]
    #[ivars = Ivars]
    /// Sparkle's delegate (`SPUUpdaterDelegate`, asked by `respondsToSelector:`), and the
    /// watcher of its updater's state.
    pub struct Delegate;

    impl Delegate {
        /// The feed's channels this copy reads: "beta" for those who get betas.
        #[unsafe(method_id(allowedChannelsForUpdater:))]
        fn allowed_channels(&self, _updater: &AnyObject) -> Retained<NSSet<NSString>> {
            let names: Vec<Retained<NSString>> = super::channels(gets_betas()).iter().map(|name| NSString::from_str(name)).collect();
            NSSet::from_retained_slice(&names)
        }

        /// The feed it reads: the live one this bundle names (`KuvoCurrentFeedURL`) only once Kuvo on this
        /// Mac says it runs 0.8.0 or later, confirmed and moved; else none, and Sparkle reads `SUFeedURL`,
        /// 0.8.0's for good (kuvo_installed_app::mac::live_feed). Asked at each check.
        #[unsafe(method_id(feedURLStringForUpdater:))]
        fn feed_url(&self, _updater: &AnyObject) -> Option<Retained<NSString>> {
            let second = if self.ivars().address.get() == Address::Second { self.second_feed() } else { None };
            second.or_else(live_feed).map(|url| NSString::from_str(&url))
        }

        /// The disk image a feed names is asked for where that feed was. Sparkle checks its signature,
        /// and that it's newer than this app, wherever it's from.
        #[unsafe(method(updater:willDownloadUpdate:withRequest:))]
        fn downloads(&self, _updater: &AnyObject, _item: &AnyObject, request: &AnyObject) {
            if self.ivars().address.get() != Address::Second {
                return;
            }
            let asked: Option<Retained<NSURL>> = unsafe { msg_send![request, URL] };
            if let Some(url) = asked.and_then(|url| url.absoluteString()).and_then(|url| second(&url.to_string())).and_then(|url| NSURL::URLWithString(&NSString::from_str(&url))) {
                let _: () = unsafe { msg_send![request, setURL: &*url] };
            }
        }

        #[unsafe(method(updater:didFindValidUpdate:))]
        fn found(&self, _updater: &AnyObject, item: &AnyObject) {
            say(&format!("{} is available", shown_version(item)));
        }

        #[unsafe(method(updater:didDownloadUpdate:))]
        fn downloaded(&self, _updater: &AnyObject, item: &AnyObject) {
            say(&format!("{} is downloaded", shown_version(item)));
        }

        /// Downloaded and checked on its own: Sparkle installs it as the app quits (left to it).
        #[unsafe(method(updater:willInstallUpdateOnQuit:immediateInstallationBlock:))]
        fn installs_on_quit(&self, _updater: &AnyObject, item: &AnyObject, _install: *mut AnyObject) -> Bool {
            say(&format!("{} is ready, and installs when Kuvo quits", shown_version(item)));
            self.tell();
            Bool::NO
        }

        #[unsafe(method(updater:willInstallUpdate:))]
        fn installing(&self, _updater: &AnyObject, item: &AnyObject) {
            say(&format!("installing {}", shown_version(item)));
        }

        #[unsafe(method(updater:didAbortWithError:))]
        fn aborted(&self, _updater: &AnyObject, error: &NSError) {
            // (Finding none is said this way too: SUNoUpdateError.)
            if error.code() == 1001 {
                say("up to date");
            } else {
                say(&format!("stopped: {}", error.localizedDescription()));
            }
            let address = &self.ivars().address;
            if address.get() == Address::First && missing(error) && self.second_feed().is_some() {
                address.set(Address::Missed);
            }
        }

        #[unsafe(method(updater:didFinishUpdateCycleForUpdateCheck:error:))]
        fn finished(&self, updater: &AnyObject, _check: isize, _error: Option<&NSError>) {
            let address = &self.ivars().address;
            if address.get() == Address::Missed {
                let _: () = unsafe { msg_send![self, performSelector: sel!(lookAtSecondAddress:), withObject: updater, afterDelay: 0.0f64] };
            } else {
                address.set(Address::First);
            }
            self.tell();
        }

        /// (A check a person began meanwhile reads the first address, and this one is left out.)
        #[unsafe(method(lookAtSecondAddress:))]
        fn look_at_second(&self, updater: &AnyObject) {
            let address = &self.ivars().address;
            if address.get() != Address::Missed {
                return;
            }
            let busy: Bool = unsafe { msg_send![updater, sessionInProgress] };
            address.set(if busy.as_bool() { Address::First } else { Address::Second });
            if !busy.as_bool() {
                let _: () = unsafe { msg_send![updater, checkForUpdatesInBackground] };
            }
        }

        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observed(&self, _key: Option<&NSString>, _object: Option<&AnyObject>, _change: Option<&AnyObject>, _context: *mut c_void) {
            self.tell();
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker, tell: async_channel::Sender<()>, feed: fn() -> Option<String>) -> Retained<Delegate> {
        let this = Delegate::alloc(mtm).set_ivars(Ivars { tell, address: Cell::new(Address::First), feed });
        unsafe { msg_send![super(this), init] }
    }

    fn second_feed(&self) -> Option<String> {
        (self.ivars().feed)().and_then(|feed| second(&feed))
    }

    fn tell(&self) {
        self.ivars().tell.try_send(()).ok();
    }
}

/// What this bundle's Info.plist names `key`.
fn named(key: &str) -> Option<String> {
    NSBundle::mainBundle().objectForInfoDictionaryKey(&NSString::from_str(key)).and_then(|value| value.downcast::<NSString>().ok()).map(|value| value.to_string())
}

fn second(url: &str) -> Option<String> {
    at_second(url, RELEASES, SECOND_RELEASES)
}

/// Whether Sparkle stopped as the address couldn't be reached, or has no such file. (It says a status only
/// in its words, "… (404)", in the error it wraps.)
fn missing(error: &NSError) -> bool {
    let (domain, words) = (error.domain().to_string(), error.localizedDescription().to_string());
    if domain == "NSURLErrorDomain" || domain == "SUSparkleErrorDomain" && ["(404)", "(410)", "(451)"].iter().any(|status| words.ends_with(status)) {
        return true;
    }
    let within: Option<Retained<AnyObject>> = error.userInfo().objectForKey(&NSString::from_str("NSUnderlyingError"));
    within.and_then(|within| within.downcast::<NSError>().ok()).is_some_and(|within| missing(&within))
}

/// The live feed, where Kuvo's updater on this Mac says it's past 0.8.0 (the box decides).
fn live_feed() -> Option<String> {
    let live = named("KuvoCurrentFeedURL");
    let says = crate::reopen::mac_app().and_then(|(app, _)| app.says());
    kuvo_installed_app::mac::live_feed(says.as_ref(), live.as_deref()).map(str::to_owned)
}

/// What the app says of its updates, for a log (stderr: Console for an app, a file for a test).
fn say(what: &str) {
    eprintln!("kuvo: updates: {what}");
}

fn shown_version(item: &AnyObject) -> String {
    let shown: Option<Retained<NSString>> = unsafe { msg_send![item, displayVersionString] };
    shown.map_or_else(|| "an update".to_owned(), |shown| format!("Kuvo {shown}"))
}

/// COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
/// "Get beta updates", as chosen (in 0.7 or here), else as this version goes.
fn gets_betas() -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(BETAS_KEY);
    let chosen = defaults.objectForKey(&key).is_some().then(|| defaults.boolForKey(&key));
    wants_betas(chosen, version())
}

/// Loads the bundle's Sparkle (`Contents/Frameworks/Sparkle.framework`) and finds the class the app
/// starts it with: what macOS refuses here (a signature its library validation won't take, a file
/// that isn't there) is what keeps a signed app from updating itself. Its controller's class and
/// Sparkle's version; else why, in dyld's words.
pub fn load() -> Result<(&'static AnyClass, String), String> {
    let main = NSBundle::mainBundle();
    let frameworks = main.privateFrameworksPath().ok_or("Kuvo isn't running from an app bundle, so it has no Sparkle.")?;
    let path = format!("{frameworks}/Sparkle.framework");
    let framework = NSBundle::bundleWithPath(&NSString::from_str(&path)).ok_or_else(|| format!("There's no Sparkle at {path}."))?;
    if let Err(error) = unsafe { framework.loadAndReturnError() } {
        let why: Retained<NSString> = unsafe { msg_send![&error, debugDescription] };
        return Err(format!("Sparkle didn't load: {why}"));
    }
    let class = AnyClass::get(c"SPUStandardUpdaterController").ok_or("Sparkle loaded, but has no SPUStandardUpdaterController.")?;
    let version = framework.objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString")).and_then(|version| version.downcast::<NSString>().ok()).map_or_else(|| "?".to_owned(), |version| version.to_string());
    Ok((class, version))
}

/// What `kuvo --updater-status` says of this build, without starting anything or reaching the
/// network: the feed its Info.plist names, and whether its Sparkle loads as the app would load it
/// (under the bundle's own signature: the hardened runtime and its library validation for a
/// Developer ID or Apple Development build). 0 where it loads; 1 otherwise.
pub fn status() -> i32 {
    let feed = named("SUFeedURL");
    println!("feed: {}", feed.as_deref().unwrap_or("none (this build doesn't update itself)"));
    match load() {
        Ok((_, version)) => {
            println!("sparkle: {version}, loaded");
            0
        }
        Err(why) => {
            eprintln!("sparkle: {why}");
            1
        }
    }
}

/// Sparkle, started: its controller (the standard update windows), its updater, and the delegate
/// they hold weakly, kept here for the app's life.
pub struct Sparkle {
    controller: Retained<AnyObject>,
    updater: Retained<AnyObject>,
    delegate: Retained<Delegate>,
}

impl Sparkle {
    /// Loads the bundle's Sparkle and starts it, telling `tell` whenever its state changes. Why
    /// it can't where it can't, in a sentence for the Updates page.
    pub fn start(tell: async_channel::Sender<()>) -> Result<Sparkle, String> {
        let mtm = MainThreadMarker::new().ok_or_else(|| NOT_THIS_BUILD.to_owned())?;
        // Only a release's bundle names a feed (as 0.7's did).
        if named("SUFeedURL").is_none() {
            return Err(NOT_THIS_BUILD.into());
        }
        let missing = "Kuvo’s updater is missing from the app. Download Kuvo again to get updates.";
        let (class, _) = load().map_err(|why| {
            say(&why);
            missing.to_owned()
        })?;
        let delegate = Delegate::new(mtm, tell, || live_feed().or_else(|| named("SUFeedURL")));
        let controller: Option<Retained<AnyObject>> = unsafe {
            let allocated: Allocated<AnyObject> = msg_send![class, alloc];
            msg_send![allocated, initWithStartingUpdater: false, updaterDelegate: &*delegate, userDriverDelegate: std::ptr::null_mut::<AnyObject>()]
        };
        let controller = controller.ok_or(missing)?;
        let updater: Option<Retained<AnyObject>> = unsafe { msg_send![&controller, updater] };
        let updater = updater.ok_or(missing)?;
        for key in WATCHED {
            unsafe {
                let _: () = msg_send![&updater, addObserver: &*delegate, forKeyPath: &*NSString::from_str(key), options: 0usize, context: std::ptr::null_mut::<c_void>()];
            }
        }
        // (A feed or key it can't use is said in Sparkle's own window, as it starts.)
        unsafe {
            let _: () = msg_send![&controller, startUpdater];
            // (It updates by itself, as Settings › Updates says: whatever 0.7's switches were.)
            let _: () = msg_send![&updater, setAutomaticallyChecksForUpdates: true];
            let _: () = msg_send![&updater, setAutomaticallyDownloadsUpdates: true];
        }
        Ok(Sparkle { controller, updater, delegate })
    }
}

impl Updater for Sparkle {
    fn facts(&self) -> Facts {
        let (can_check, busy): (bool, bool) = unsafe { (msg_send![&self.updater, canCheckForUpdates], msg_send![&self.updater, sessionInProgress]) };
        let checked: Option<Retained<NSDate>> = unsafe { msg_send![&self.updater, lastUpdateCheckDate] };
        Facts {
            version: version().to_owned(),
            can: Can::Update,
            can_check,
            busy,
            // (It doesn't say whether it only looks.)
            step: if busy { AppStep::Preparing } else { AppStep::Nothing },
            checked: checked.map(|date| date.timeIntervalSince1970() * 1000.0),
            automatic: false,
            ready: None,
            notice: None,
            held: None,
            back: None,
        }
    }

    fn check(&self) {
        unsafe {
            let _: () = msg_send![&self.controller, checkForUpdates: std::ptr::null_mut::<AnyObject>()];
        }
    }

    fn check_quietly(&self) {
        unsafe {
            let _: () = msg_send![&self.updater, checkForUpdatesInBackground];
        }
    }

    fn set_betas(&self, on: bool) {
        let before = gets_betas();
        if on == before {
            return;
        }
        NSUserDefaults::standardUserDefaults().setBool_forKey(on, &NSString::from_str(BETAS_KEY));
        // On: the newest beta now, not at the next daily check.
        if on {
            unsafe {
                let _: () = msg_send![&self.updater, checkForUpdatesInBackground];
            }
        }
        self.delegate.tell();
    }
}

impl Drop for Sparkle {
    fn drop(&mut self) {
        for key in WATCHED {
            unsafe {
                let _: () = msg_send![&self.updater, removeObserver: &*self.delegate, forKeyPath: &*NSString::from_str(key)];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use objc2::AnyThread;
    use objc2_foundation::NSDictionary;

    use super::*;

    #[derive(Default)]
    struct Checks {
        busy: Cell<bool>,
        begun: Cell<usize>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and `StandIn` doesn't implement Drop.
        #[unsafe(super(NSObject))]
        #[name = "KuvoStandInUpdater"]
        #[ivars = Checks]
        /// Sparkle's updater, as far as the delegate asks it.
        struct StandIn;

        impl StandIn {
            #[unsafe(method(sessionInProgress))]
            fn session_in_progress(&self) -> Bool {
                Bool::new(self.ivars().busy.get())
            }

            #[unsafe(method(checkForUpdatesInBackground))]
            fn check(&self) {
                self.ivars().begun.set(self.ivars().begun.get() + 1);
            }
        }
    );

    impl StandIn {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(Checks::default());
            unsafe { msg_send![super(this), init] }
        }
    }

    fn error(domain: &str, code: isize, words: &str, within: Option<&NSError>) -> Retained<NSError> {
        let mut info: Vec<(Retained<NSString>, &AnyObject)> = Vec::new();
        let words = NSString::from_str(words);
        info.push((NSString::from_str("NSLocalizedDescription"), &words));
        if let Some(within) = within {
            info.push((NSString::from_str("NSUnderlyingError"), within));
        }
        let (keys, values): (Vec<&NSString>, Vec<&AnyObject>) = info.iter().map(|(key, value)| (&**key, *value)).unzip();
        let info = NSDictionary::from_slices(&keys, &values);
        unsafe { NSError::errorWithDomain_code_userInfo(&NSString::from_str(domain), code, Some(&info)) }
    }

    /// As Sparkle 2.10 says a feed or a disk image that couldn't be had.
    fn stopped(why: &NSError) -> Retained<NSError> {
        error("SUSparkleErrorDomain", 2001, "An error occurred in retrieving update information. Please try again later.", Some(why))
    }

    fn answered(status: u16) -> Retained<NSError> {
        stopped(&error("SUSparkleErrorDomain", 2001, &format!("A network error occurred while downloading https://example.com/appcast.xml. words ({status})"), None))
    }

    #[test]
    fn the_second_address_is_looked_at_once_after_the_first_cant_be_had() {
        const FEED: &str = "https://github.com/serhatandic/kuvo/releases/latest/download/appcast.xml";
        const SECOND: &str = "https://updates.kuvo.run/releases/latest/download/appcast.xml";
        // SAFETY: nothing here touches AppKit; the delegate stays on this thread.
        let main = unsafe { MainThreadMarker::new_unchecked() };
        let (tell, _told) = async_channel::unbounded();
        let checks = StandIn::new();
        let updater: &AnyObject = &checks;
        let new = |feed| Delegate::new(main, tell.clone(), feed);
        let reads = |delegate: &Delegate| {
            let feed: Option<Retained<NSString>> = unsafe { msg_send![delegate, feedURLStringForUpdater: updater] };
            feed.map(|feed| feed.to_string())
        };
        let check = |delegate: &Delegate, error: Option<&NSError>| {
            if let Some(error) = error {
                let _: () = unsafe { msg_send![delegate, updater: updater, didAbortWithError: error] };
            }
            let _: () = unsafe { msg_send![delegate, updater: updater, didFinishUpdateCycleForUpdateCheck: 0isize, error: error] };
            // (What the run loop does next.)
            let _: () = unsafe { msg_send![delegate, lookAtSecondAddress: updater] };
            reads(delegate)
        };
        let offline = stopped(&error("SUSparkleErrorDomain", 2001, "words", Some(&error("NSURLErrorDomain", -1009, "offline", None))));
        for missed in [&offline, &answered(404), &answered(451)] {
            let delegate = new(|| Some(FEED.into()));
            assert_eq!(check(&delegate, None), None, "the first, as Info.plist names it");
            assert_eq!(check(&delegate, Some(missed)).as_deref(), Some(SECOND));
            // The disk image too, but nothing that isn't among the releases.
            for (asked, gets) in [
                ("https://github.com/serhatandic/kuvo/releases/download/v0.8.1/Kuvo.dmg", "https://updates.kuvo.run/releases/download/v0.8.1/Kuvo.dmg"),
                ("https://example.com/Kuvo.dmg", "https://example.com/Kuvo.dmg"),
            ] {
                let url = NSURL::URLWithString(&NSString::from_str(asked)).unwrap();
                let class = AnyClass::get(c"NSMutableURLRequest").unwrap();
                let request: Retained<AnyObject> = unsafe { msg_send![class, requestWithURL: &*url] };
                let _: () = unsafe { msg_send![&*delegate, updater: updater, willDownloadUpdate: updater, withRequest: &*request] };
                let url: Retained<NSURL> = unsafe { msg_send![&*request, URL] };
                assert_eq!(url.absoluteString().unwrap().to_string(), gets);
            }
            assert_eq!(check(&delegate, Some(missed)), None, "whatever the second had, the first is next");
        }
        assert_eq!(checks.ivars().begun.replace(0), 3, "once for each that missed");
        // A person's own check that comes between reads the first.
        let delegate = new(|| Some(FEED.into()));
        checks.ivars().busy.set(true);
        assert_eq!(check(&delegate, Some(&offline)), None);
        checks.ivars().busy.set(false);
        let _: () = unsafe { msg_send![&*delegate, lookAtSecondAddress: updater] };
        assert_eq!((reads(&delegate), checks.ivars().begun.get()), (None, 0), "nor is it looked at late");
        // It's there, and has trouble of its own or nothing newer: the first stays.
        for other in [answered(503), error("SUSparkleErrorDomain", 1001, "You’re up to date!", None), error("SUSparkleErrorDomain", 3001, "signature", None)] {
            assert_eq!(check(&new(|| Some(FEED.into())), Some(&other)), None);
        }
        // A private feed has no second address.
        assert_eq!(check(&new(|| Some("https://feed.example/appcast.xml".into())), Some(&offline)), None);
    }
}
