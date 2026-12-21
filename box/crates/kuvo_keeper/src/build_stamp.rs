//! The release checker reads the same commit from the resident and its independent keeper.

pub static COMMIT: Option<&str> = option_env!("KUVO_BUILD_COMMIT");

/// Keep a live reference to the entire string even under fat LTO and linker garbage collection.
/// A normal copy can become separate 8-byte and 4-byte immediates on x86-64.
pub fn retain() {
    // SAFETY: COMMIT is an initialized, immutable static and its value is Copy.
    unsafe { std::ptr::read_volatile(&COMMIT) };
}
