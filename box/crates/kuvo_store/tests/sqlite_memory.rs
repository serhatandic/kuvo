//! One test, so it has a process of its own: the setting is the whole process's.

use kuvo_store::sqlite;

#[test]
fn sqlite_stops_counting_its_memory_only_before_its_first_use() {
    // SAFETY: the only test here, and nothing has used SQLite yet.
    unsafe { sqlite::stop_counting_memory() }.expect("taken before the first use");
    assert!(!sqlite::counts_memory().unwrap());
    // SAFETY: no other thread uses SQLite.
    let late = unsafe { sqlite::stop_counting_memory() };
    assert!(late.is_err(), "asked too late, it says so");
}
