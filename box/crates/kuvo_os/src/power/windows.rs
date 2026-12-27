use std::{ffi::c_void, io, ptr, time::Duration};
use tokio::sync::mpsc;
use windows_sys::Win32::{
    System::{
        Power::{
            DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
            GetSystemPowerStatus, PowerRegisterSuspendResumeNotification, PowerUnregisterSuspendResumeNotification,
            SYSTEM_POWER_STATUS, SetThreadExecutionState,
        },
        WindowsProgramming::{QueryInterruptTimePrecise, QueryUnbiasedInterruptTimePrecise},
    },
    UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC},
};

pub struct IdleAssertion;
impl Drop for IdleAssertion {
    fn drop(&mut self) {
        // SAFETY: this guard stays on the thread that acquired the assertion.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}
pub fn prevent_idle_sleep(_: Duration) -> io::Result<IdleAssertion> {
    // SAFETY: this assertion is owned by the current thread, which runs the
    // bounded hold. It prevents idle sleep only; explicit suspend still works.
    if unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(IdleAssertion)
    }
}

pub fn sparing_battery() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: the call fills the writable status it's given.
    let told = unsafe { GetSystemPowerStatus(&mut status) } != 0;
    // (0: not plugged in. 1: Battery Saver is on.)
    told && status.ACLineStatus == 0 && status.SystemStatusFlag == 1
}

pub fn suspended_time() -> Option<Duration> {
    let read = |clock: unsafe extern "system" fn(*mut u64)| {
        let mut value = 0;
        // SAFETY: each clock takes a writable u64 output, in 100 ns units.
        unsafe { clock(&mut value) };
        Some(Duration::from_nanos(value.saturating_mul(100)))
    };
    super::suspend_offset(
        || read(QueryUnbiasedInterruptTimePrecise),
        || read(QueryInterruptTimePrecise),
    )
}

struct Subscription {
    handle: isize,
    context: Option<Box<mpsc::Sender<()>>>,
}
impl Drop for Subscription {
    fn drop(&mut self) {
        // SAFETY: the handle belongs to this subscription, and the callback
        // data survives until the registration has been removed.
        if unsafe { PowerUnregisterSuspendResumeNotification(self.handle) } != 0 {
            // The OS could still use the context on failed deregistration.
            let _ = Box::leak(self.context.take().expect("callback context"));
        }
    }
}
unsafe extern "system" fn on_power_change(
    context: *const c_void,
    kind: u32,
    _: *const c_void,
) -> u32 {
    if kind == PBT_APMRESUMEAUTOMATIC {
        // SAFETY: registration owns the context for the lifetime of callbacks.
        let events = unsafe { &*context.cast::<mpsc::Sender<()>>() };
        let _ = events.try_send(());
    }
    0
}
pub fn subscribe(events: mpsc::Sender<()>) -> Option<impl Send> {
    let context = Box::new(events);
    let mut parameters = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(on_power_change),
        Context: (&*context as *const mpsc::Sender<()>).cast_mut().cast(),
    };
    let mut handle = ptr::null_mut();
    // SAFETY: registration copies the callback and context pointer from its
    // parameter block; the allocation lives until deregistration.
    let result = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            (&mut parameters as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast(),
            &mut handle,
        )
    };
    (result == 0).then(|| Subscription {
        handle: handle as isize,
        context: Some(context),
    })
}

pub(super) fn laptop() -> bool {
    use windows_sys::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    // SAFETY: the OS fills this structure for the duration of the call.
    let known = unsafe { GetPwrCapabilities(&mut caps) } != 0;
    known && caps.SystemBatteriesPresent != 0 && caps.LidPresent != 0
}
