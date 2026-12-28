use std::{ffi::c_void, io, ptr, time::Duration};
use tokio::sync::mpsc;

type CfRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(allocator: CfRef, value: *const i8, encoding: u32) -> CfRef;
    fn CFRelease(value: CfRef);
    fn CFRunLoopGetCurrent() -> CfRef;
    fn CFRunLoopAddSource(run_loop: CfRef, source: CfRef, mode: CfRef);
    fn CFRunLoopRemoveSource(run_loop: CfRef, source: CfRef, mode: CfRef);
    fn CFRunLoopRunInMode(mode: CfRef, seconds: f64, return_after_source_handled: u8) -> i32;
    fn CFEqual(one: CfRef, other: CfRef) -> u8;
    static kCFRunLoopDefaultMode: CfRef;
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const i8) -> *mut c_void;
    fn sel_registerName(name: *const i8) -> *mut c_void;
    fn objc_msgSend();
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithDescription(
        kind: CfRef,
        name: CfRef,
        details: CfRef,
        reason: CfRef,
        bundle: CfRef,
        timeout: f64,
        action: CfRef,
        assertion: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(assertion: u32) -> i32;
    fn IORegisterForSystemPower(
        context: *mut c_void,
        port: *mut *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, u32, u32, *mut c_void),
        notifier: *mut u32,
    ) -> u32;
    fn IONotificationPortGetRunLoopSource(port: *mut c_void) -> CfRef;
    fn IOAllowPowerChange(connection: u32, notification: isize) -> i32;
    fn IODeregisterForSystemPower(notifier: *mut u32) -> i32;
    fn IONotificationPortDestroy(port: *mut c_void);
    fn IOServiceClose(connection: u32) -> i32;
    fn IOPSCopyPowerSourcesInfo() -> CfRef;
    fn IOPSGetProvidingPowerSourceType(sources: CfRef) -> CfRef;
}

pub fn sparing_battery() -> bool {
    on_battery() && low_power_mode()
}

fn on_battery() -> bool {
    // SAFETY: the copied snapshot and the made string are released here. The type belongs to the
    // system or the snapshot, and is only read while the snapshot is held.
    unsafe {
        let sources = IOPSCopyPowerSourcesInfo();
        if sources.is_null() {
            return false;
        }
        let kind = IOPSGetProvidingPowerSourceType(sources);
        let battery = CFStringCreateWithCString(ptr::null(), c"Battery Power".as_ptr(), 0x08000100);
        let on = !kind.is_null() && !battery.is_null() && CFEqual(kind, battery) != 0;
        if !battery.is_null() {
            CFRelease(battery);
        }
        CFRelease(sources);
        on
    }
}

fn low_power_mode() -> bool {
    type Object = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
    type Flag = unsafe extern "C" fn(*mut c_void, *mut c_void) -> i8;
    // SAFETY: NSProcessInfo's shared object lives as long as the process, and both methods take no
    // arguments and return what these signatures say (macOS 12 and later have the second).
    unsafe {
        let class = objc_getClass(c"NSProcessInfo".as_ptr());
        if class.is_null() {
            return false;
        }
        let object: Object = std::mem::transmute(objc_msgSend as *const ());
        let flag: Flag = std::mem::transmute(objc_msgSend as *const ());
        let info = object(class, sel_registerName(c"processInfo".as_ptr()));
        !info.is_null() && flag(info, sel_registerName(c"isLowPowerModeEnabled".as_ptr())) != 0
    }
}

pub struct IdleAssertion(u32);
impl Drop for IdleAssertion {
    fn drop(&mut self) {
        // SAFETY: the assertion ID was returned by IOPMAssertionCreateWithDescription.
        unsafe {
            IOPMAssertionRelease(self.0);
        }
    }
}

pub fn prevent_idle_sleep(within: Duration) -> io::Result<IdleAssertion> {
    let mut id = 0;
    // SAFETY: the CF strings use static null-terminated UTF-8 data and are
    // released after the call; the assertion ID has writable storage. The
    // native timeout also releases the hold if this process is suspended.
    let result = unsafe {
        let kind = CFStringCreateWithCString(
            ptr::null(),
            c"PreventUserIdleSystemSleep".as_ptr(),
            0x08000100,
        );
        let name =
            CFStringCreateWithCString(ptr::null(), c"Kuvo: sending messages".as_ptr(), 0x08000100);
        let action =
            CFStringCreateWithCString(ptr::null(), c"TimeoutActionRelease".as_ptr(), 0x08000100);
        let result = if [kind, name, action].iter().all(|s| !s.is_null()) {
            IOPMAssertionCreateWithDescription(
                kind,
                name,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                within.as_secs_f64(),
                action,
                &mut id,
            )
        } else {
            -1
        };
        for value in [kind, name, action] {
            if !value.is_null() {
                CFRelease(value);
            }
        }
        result
    };
    if result != 0 {
        return Err(io::Error::other(format!(
            "idle sleep assertion failed ({result:#x})"
        )));
    }
    Ok(IdleAssertion(id))
}

pub fn suspended_time() -> Option<Duration> {
    super::suspend_offset(
        || super::clock(libc::CLOCK_UPTIME_RAW),
        || super::clock(libc::CLOCK_MONOTONIC_RAW),
    )
}

struct Context {
    connection: u32,
    events: mpsc::Sender<()>,
}

unsafe extern "C" fn on_power_change(
    context: *mut c_void,
    _: u32,
    message: u32,
    argument: *mut c_void,
) {
    // SAFETY: registration and callbacks run on the same dedicated CFRunLoop;
    // the Context lives until after deregistration and destruction of the port.
    let context = unsafe { &*context.cast::<Context>() };
    match message {
        // Neither idle sleep nor lid-close sleep is vetoed by this observer.
        0xe0000270 | 0xe0000280 => {
            // SAFETY: this notification requires acknowledgment by its connection.
            unsafe {
                IOAllowPowerChange(context.connection, argument as isize);
            }
        }
        // Early power-on: don't wait for graphics or other devices to finish.
        0xe0000320 => {
            let _ = context.events.try_send(());
        }
        _ => {}
    }
}

pub fn subscribe(events: mpsc::Sender<()>) {
    let _ = std::thread::Builder::new()
        .name("power-notifications".into())
        .spawn(move || {
            let mut context = Context {
                connection: 0,
                events,
            };
            let mut port = ptr::null_mut();
            let mut notifier = 0;
            // SAFETY: the run loop belongs to this thread; the callback context is
            // alive and stable throughout its registration. Cleanup unregisters
            // the notifier and destroys the port before dropping context.
            unsafe {
                context.connection = IORegisterForSystemPower(
                    (&mut context as *mut Context).cast(),
                    &mut port,
                    on_power_change,
                    &mut notifier,
                );
                if context.connection == 0 {
                    return;
                }
                let run_loop = CFRunLoopGetCurrent();
                let source = IONotificationPortGetRunLoopSource(port);
                if !source.is_null() {
                    CFRunLoopAddSource(run_loop, source, kCFRunLoopDefaultMode);
                    while !context.events.is_closed() {
                        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 5.0, 1);
                    }
                    CFRunLoopRemoveSource(run_loop, source, kCFRunLoopDefaultMode);
                }
                IODeregisterForSystemPower(&mut notifier);
                IONotificationPortDestroy(port);
                IOServiceClose(context.connection);
            }
        });
}

pub(super) fn laptop() -> bool {
    std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "batt"])
        .output()
        .is_ok_and(|out| {
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("InternalBattery")
        })
}
