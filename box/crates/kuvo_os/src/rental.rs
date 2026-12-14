//! Process-wide admission barrier for a rented resident. A normal computer has no barrier.
//! A stopped or unpaid guest must not start a new effect, even through an internal caller.
use std::{sync::{Arc, Mutex, OnceLock}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

/// How long a guest stays idle before it drains, when its broker doesn't say (an older one).
pub const IDLE: Duration = Duration::from_secs(60 * 60);
const MAX_LEASE: Duration = Duration::from_secs(2 * 60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked { Sleeping, Unpaid }

struct State {
    /// How long it stays idle before it drains, as its broker last said; none: it never drains.
    idle: Option<Duration>,
    active: usize,
    last: Instant,
    until: Instant,
    drained: bool,
    demand: u64,
    wake: WakeStamp,
}

#[derive(Clone, Copy)]
pub struct WakeStamp { pub generation: u64, pub at: Instant, pub wall_ms: i64 }
fn stamp(generation: u64) -> WakeStamp {
    // kuvo_store depends on kuvo_os, so this low-level clock cannot use its views.
    WakeStamp { generation, at: Instant::now(), wall_ms: SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|at| i64::try_from(at.as_millis()).ok()).unwrap_or(0) }
}

#[derive(Clone)]
pub struct Gate(Arc<Mutex<State>>);

pub struct Permit(Gate, bool);
impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self.0.0.lock().unwrap();
        state.active -= 1;
        if self.1 { state.last = Instant::now(); }
    }
}

impl Gate {
    pub fn new() -> Self {
        let now = Instant::now();
        Self(Arc::new(Mutex::new(State { idle: Some(IDLE), active: 0, last: now, until: now, drained: false, demand: 0, wake: stamp(0) })))
    }

    /// Only a paid broker answer grants a bounded lease; a new broker demand reopens a drain.
    pub fn authorize(&self, remaining: Duration, demand: u64) {
        let now = Instant::now();
        let mut state = self.0.lock().unwrap();
        if demand > state.demand || (!state.drained && state.until <= now) {
            if state.drained || state.until <= now { state.wake = stamp(state.wake.generation.wrapping_add(1)); }
            state.drained = false;
            state.last = now;
        }
        state.demand = state.demand.max(demand);
        state.until = now + remaining.min(MAX_LEASE);
    }

    /// The idle time its broker gives (`None`: it never drains while it has one like that).
    pub fn set_idle(&self, idle: Option<Duration>) { self.0.lock().unwrap().idle = idle; }
    pub fn idle(&self) -> Option<Duration> { self.0.lock().unwrap().idle }

    pub fn revoke(&self) { self.0.lock().unwrap().until = Instant::now(); }
    pub fn demand_generation(&self) -> u64 { self.0.lock().unwrap().demand }

    /// Renew entitlement without allowing a warm guest to cross a still-pending stop.
    pub fn keep_fenced(&self, remaining: Duration) {
        let mut state = self.0.lock().unwrap();
        state.until = Instant::now() + remaining.min(MAX_LEASE);
        state.drained = true;
    }

    pub fn blocked(&self) -> Option<Blocked> {
        let state = self.0.lock().unwrap();
        if state.until <= Instant::now() { Some(Blocked::Unpaid) }
        else if state.drained { Some(Blocked::Sleeping) }
        else { None }
    }

    fn enter(&self, activity: bool) -> Result<Permit, Blocked> {
        let mut state = self.0.lock().unwrap();
        let now = Instant::now();
        if state.until <= now { return Err(Blocked::Unpaid); }
        if state.drained { return Err(Blocked::Sleeping); }
        state.active += 1;
        if activity { state.last = now; }
        Ok(Permit(self.clone(), activity))
    }

    /// A busy sample resets the whole continuous idle window, not just the current heartbeat.
    /// Admission and the barrier transition share a lock, so an admitted operation cannot start
    /// concurrently with a successful drain. Check asynchronous activity before calling this.
    pub fn drain(&self, busy: bool) -> bool {
        let idle = self.idle();
        self.drain_at(busy, Instant::now(), idle)
    }
    #[cfg(debug_assertions)]
    pub fn fixture_drain(&self, busy: bool, idle: Duration) -> bool {
        self.drain_at(busy, Instant::now(), Some(idle))
    }

    fn drain_at(&self, busy: bool, now: Instant, idle: Option<Duration>) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.until <= now { return false; }
        if busy || state.active != 0 {
            state.last = now;
            return false;
        }
        if idle.is_some_and(|idle| now.saturating_duration_since(state.last) >= idle) { state.drained = true; }
        state.drained
    }
}

static RENTAL: OnceLock<Gate> = OnceLock::new();
pub fn activate(gate: Gate) -> bool { RENTAL.set(gate).is_ok() }
pub fn enter() -> Result<Option<Permit>, Blocked> {
    RENTAL.get().map(|gate| gate.enter(true)).transpose()
}
pub fn enter_quiet() -> Result<Option<Permit>, Blocked> { RENTAL.get().map(|gate| gate.enter(false)).transpose() }
pub fn blocked() -> Option<Blocked> { RENTAL.get().and_then(Gate::blocked) }
pub fn wake_stamp() -> Option<WakeStamp> { RENTAL.get().map(|gate| gate.0.lock().unwrap().wake) }

/// All user programs, including detached grandchildren, must stay in the service cgroup.
/// No private cgroup or an incomplete census is *not* evidence of idle. Only the resident and
/// its own launchers may remain. Idle agent holders eventually close through their existing timers.
#[cfg(target_os = "linux")]
pub fn service_has_other_processes() -> bool {
    // The template must first establish that all user workloads (including Docker and
    // detached systemd scopes) are contained by this cgroup. Without that guarantee a
    // private-looking subtree alone is insufficient evidence that stopping is safe.
    if std::env::var("KUVO_RENTAL_CGROUP_CONFINED").as_deref() != Ok("1") { return true; }
    use std::{collections::BTreeSet, fs, path::Path};
    fn parent(pid: u32) -> Option<u32> {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        status.lines().find_map(|line| line.strip_prefix("PPid:")?.trim().parse().ok())
    }
    fn inspect(path: &Path, own: &BTreeSet<u32>) -> Option<bool> {
        for line in fs::read_to_string(path.join("cgroup.procs")).ok()?.lines() {
            if !own.contains(&line.parse().ok()?) { return Some(true); }
        }
        for entry in fs::read_dir(path).ok()? {
            let entry = entry.ok()?;
            if entry.file_type().ok()?.is_dir() && inspect(&entry.path(), own)? { return Some(true); }
        }
        Some(false)
    }
    let read = || -> Option<bool> {
        let membership = fs::read_to_string("/proc/self/cgroup").ok()?;
        let group = membership.lines().find_map(|line| line.strip_prefix("0::/"))?;
        if group.is_empty() || !group.split('/').all(|part| !part.is_empty() && part != "." && part != "..") { return None; }
        let path = Path::new("/sys/fs/cgroup").join(group);
        let mut own = BTreeSet::new();
        let mut pid = std::process::id();
        while pid > 1 && own.insert(pid) { pid = parent(pid)?; }
        inspect(&path, &own)
    };
    read().unwrap_or(true)
}
#[cfg(not(target_os = "linux"))]
pub fn service_has_other_processes() -> bool { true }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuous_idle_and_admission_share_the_fence() {
        let gate = Gate::new();
        assert_eq!(gate.blocked(), Some(Blocked::Unpaid));
        gate.authorize(MAX_LEASE, 1);
        let lease = gate.enter(true).unwrap();
        let now = Instant::now();
        // (An idle time well inside the lease: the fence, not the lease, is what's tested.)
        let idle = Duration::from_secs(15 * 60);
        assert!(!gate.drain_at(false, now + idle, Some(idle)));
        drop(lease);
        assert!(!gate.drain_at(true, now + idle, Some(idle)));
        assert!(!gate.drain_at(false, now + idle * 2 - Duration::from_secs(1), Some(idle)));
        assert!(gate.drain_at(false, now + idle * 2, Some(idle)));
        assert_eq!(gate.blocked(), Some(Blocked::Sleeping));
        gate.authorize(MAX_LEASE, 1);
        assert_eq!(gate.blocked(), Some(Blocked::Sleeping));
        gate.authorize(MAX_LEASE, 2);
        assert!(gate.enter(true).is_ok());
        gate.revoke();
        assert_eq!(gate.blocked(), Some(Blocked::Unpaid));
    }

    #[test]
    fn the_idle_time_is_the_brokers() {
        // Its own drain reads the time last given: a minute, then never, then the default.
        let gate = Gate::new();
        gate.authorize(MAX_LEASE, 1);
        assert_eq!(gate.idle(), Some(IDLE));
        let minute = Duration::from_secs(60);
        gate.set_idle(Some(minute));
        let now = Instant::now();
        assert!(!gate.drain_at(false, now + minute - Duration::from_secs(1), gate.idle()));
        gate.set_idle(None);
        assert!(!gate.drain_at(false, now + MAX_LEASE - minute, gate.idle()), "never drains");
        assert_eq!(gate.blocked(), None);
        gate.set_idle(Some(minute));
        assert!(gate.drain_at(false, now + minute, gate.idle()));
        assert_eq!(gate.blocked(), Some(Blocked::Sleeping));
    }
}
