//! Where the box's memory comes from on Linux, and giving it back.
//!
//! The Linux box is linked with musl, whose allocator has one lock for the whole process: with many
//! conversations at work its threads spent most of their time waiting there. mimalloc gives each
//! thread its own pages. It also keeps more of what was freed, so it's told to give that back at
//! once, and each of the runtime's threads returns what it holds itself now and then.
//!
//! macOS and Windows keep the system's allocator.

use mimalloc::sys;
use std::{cell::Cell, convert::Infallible, ffi::c_void, time::{Duration, Instant}};

pub use mimalloc::MiMalloc as Allocator;

/// How often a thread gives back the pages it keeps for itself.
const EVERY: Duration = Duration::from_secs(30);

/// Sets the allocator to keep little. First thing in `main`, before other threads have pages.
///
/// Huge pages make every small piece of memory cost 2 MiB here. mimalloc's own switch for them
/// (`no_thp`) is a flag of the process that Linux hands on to every program it starts, so the coding
/// agents and what they build would lose huge pages too. This leaves them alone and asks only for
/// the allocator's own memory.
pub fn keep_little() {
    // SAFETY: these only store a number; mimalloc reads them when it next needs them.
    unsafe {
        sys::mi_option_set(sys::mi_option_allow_thp, 0);
        sys::mi_option_set(sys::mi_option_purge_delay, 0);
        sys::mi_option_set(sys::mi_option_page_full_retain, 0);
    }
    // The first gigabyte is reserved before `main`, when huge pages were still allowed.
    let inside = Box::new(0u8);
    let Some((start, end)) = std::fs::read_to_string("/proc/self/maps")
        .ok()
        .and_then(|maps| mapping_of(&maps, &raw const *inside as usize))
    else {
        return;
    };
    // SAFETY: the range is one whole mapping of this process, and the advice changes no contents.
    unsafe { libc::madvise(start as *mut c_void, end - start, libc::MADV_NOHUGEPAGE) };
}

/// The mapping an address is in, from `/proc/self/maps`.
fn mapping_of(maps: &str, address: usize) -> Option<(usize, usize)> {
    maps.lines().find_map(|line| {
        let (start, end) = line.split_once(' ')?.0.split_once('-')?;
        let range = (usize::from_str_radix(start, 16).ok()?, usize::from_str_radix(end, 16).ok()?);
        (range.0..range.1).contains(&address).then_some(range)
    })
}

/// Gives back the pages this thread keeps and no longer uses, at most every half a minute.
/// Only the thread itself can: the runtime's threads call this when they have nothing to do.
pub fn give_back() {
    thread_local!(static LAST: Cell<Option<Instant>> = const { Cell::new(None) });
    let now = Instant::now();
    if LAST.get().is_some_and(|last| now.duration_since(last) < EVERY) {
        return;
    }
    LAST.set(Some(now));
    // SAFETY: it frees only pages without anything in them.
    unsafe { sys::mi_collect(true) };
}

/// The same for the thread that waits on this, for as long as it does.
pub async fn give_back_regularly() -> Infallible {
    loop {
        tokio::time::sleep(EVERY).await;
        give_back();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(key: &str) -> String {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        status.lines().find_map(|line| line.strip_prefix(key)).unwrap_or_default().trim().to_owned()
    }

    #[test]
    fn the_box_keeps_huge_pages_from_its_own_memory_and_not_from_what_it_starts() {
        let before = status("THP_enabled:");
        keep_little();
        assert_eq!(status("THP_enabled:"), before, "the process's flag, which programs it starts inherit");
        let kept = Box::new(1u8);
        let address = &raw const *kept as usize;
        let smaps = std::fs::read_to_string("/proc/self/smaps").unwrap();
        // The mapping's own entry, up to its flags: "nh" is "no huge pages".
        let mut ours = false;
        let flags = smaps.lines().find_map(|line| {
            if let Some(range) = mapping_of(line, address) {
                ours = range.0 <= address;
            } else if line.split_once('-').is_some_and(|(start, _)| usize::from_str_radix(start, 16).is_ok()) {
                ours = false;
            }
            line.strip_prefix("VmFlags:").filter(|_| ours)
        });
        assert!(flags.unwrap().split_whitespace().any(|flag| flag == "nh"), "{flags:?}");
    }
}
