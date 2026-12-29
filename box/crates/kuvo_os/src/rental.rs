//! Process-wide admission barrier for a rented resident. A normal computer has no barrier.
//! A stopped or unpaid guest must not start a new effect, even through an internal caller.
use std::{sync::{Arc, Mutex, OnceLock}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

/// How long a guest stays idle before it drains, when its broker doesn't say (an older one).
pub const IDLE: Duration = Duration::from_secs(60 * 60);
pub const WORK_WAITS: Duration = Duration::from_secs(90);
const MAX_LEASE: Duration = Duration::from_secs(2 * 60 * 60);

/// Both the service and the saved broker record identify a rented computer.
pub fn rented(home: &std::path::Path) -> bool {
    std::env::var_os("KUVO_RENTAL_ID").is_some() || home.join("run/rental-broker.json").is_file()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked { Sleeping, Unpaid }

struct State {
    /// How long it stays idle before it drains, as its broker last said; none: it never drains.
    idle: Option<Duration>,
    active: usize,
    inspections: usize,
    inspection_generation: u64,
    last: Instant,
    last_reason: &'static str,
    until: Instant,
    drained: bool,
    start_requested: bool,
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
pub struct Gate(Arc<Mutex<State>>, Arc<tokio::sync::Notify>);

enum Work { Activity, Internal, Inspection }
pub struct Permit(Gate, Work);
impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self.0.0.lock().unwrap();
        state.active -= 1;
        if matches!(self.1, Work::Inspection) { state.inspections -= 1; }
        if matches!(self.1, Work::Activity) {
            state.last = Instant::now();
            state.last_reason = "recent work or live view";
        }
    }
}

impl Gate {
    pub fn new() -> Self {
        let now = Instant::now();
        Self(Arc::new(Mutex::new(State { idle: Some(IDLE), active: 0, inspections: 0, inspection_generation: 0, last: now, last_reason: "startup", until: now, drained: false, start_requested: false, demand: 0, wake: stamp(0) })), Arc::new(tokio::sync::Notify::new()))
    }

    /// Only a paid broker answer grants a bounded lease; a new broker demand reopens a drain.
    pub fn authorize(&self, remaining: Duration, demand: u64) {
        self.authorize_heartbeat(remaining, demand, true);
    }

    /// Only a paid mayWork answer to a heartbeat sent with drained=false
    /// confirms that the broker cleared the stop request. A start arriving
    /// while an earlier drained heartbeat is in flight must still wait.
    pub fn authorize_heartbeat(&self, remaining: Duration, demand: u64, sent_drained: bool) {
        let now = Instant::now();
        let mut state = self.0.lock().unwrap();
        let withdrawn = !sent_drained && state.start_requested && demand == state.demand;
        if withdrawn || demand > state.demand || (!state.drained && state.until <= now) {
            if state.drained || state.until <= now { state.wake = stamp(state.wake.generation.wrapping_add(1)); }
            state.drained = false;
            state.start_requested = false;
            state.last = now;
            state.last_reason = if withdrawn || demand > state.demand { "new demand" } else { "lease started" };
        }
        state.demand = state.demand.max(demand);
        state.until = now + remaining.min(MAX_LEASE);
        if !state.drained { self.1.notify_waiters(); }
    }

    /// The idle time its broker gives (`None`: it never drains while it has one like that).
    pub fn set_idle(&self, idle: Option<Duration>) { self.0.lock().unwrap().idle = idle; }
    pub fn idle(&self) -> Option<Duration> { self.0.lock().unwrap().idle }

    pub fn revoke(&self) {
        self.0.lock().unwrap().until = Instant::now();
        self.1.notify_waiters();
    }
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

    fn enter(&self, work: Work) -> Result<Permit, Blocked> {
        self.admit(work, false)
    }

    fn admit(&self, work: Work, start: bool) -> Result<Permit, Blocked> {
        let mut state = self.0.lock().unwrap();
        let now = Instant::now();
        if state.until <= now { return Err(Blocked::Unpaid); }
        if state.drained {
            state.start_requested |= start;
            return Err(Blocked::Sleeping);
        }
        state.active += 1;
        match work {
            Work::Activity => state.last = now,
            Work::Internal => {}
            Work::Inspection => {
                state.inspections += 1;
                state.inspection_generation = state.inspection_generation.wrapping_add(1);
            }
        }
        Ok(Permit(self.clone(), work))
    }

    /// A census overlapping a check may see Kuvo's own child. Defer the decision until
    /// a clean sample, without restarting the idle window or assuming the guest is idle.
    pub fn process_sample<T>(&self, sample: impl FnOnce() -> T) -> Option<T> {
        let generation = {
            let state = self.0.lock().unwrap();
            if state.inspections != 0 { return None; }
            state.inspection_generation
        };
        let result = sample();
        (self.0.lock().unwrap().inspection_generation == generation).then_some(result)
    }

    /// A busy sample resets the whole continuous idle window, not just the current heartbeat.
    /// Admission and the barrier transition share a lock, so an admitted operation cannot start
    /// concurrently with a successful drain. Check asynchronous activity before calling this.
    pub fn drain(&self, busy: Option<&'static str>, ready: impl FnOnce(Duration) -> bool) -> Result<(), &'static str> {
        self.drain_at(busy, Instant::now(), self.idle(), ready)
    }

    fn drain_at(&self, busy: Option<&'static str>, now: Instant, idle: Option<Duration>, ready: impl FnOnce(Duration) -> bool) -> Result<(), &'static str> {
        let mut state = self.0.lock().unwrap();
        if state.until <= now { return Err("lease expired"); }
        if state.start_requested { return Err("session start waiting"); }
        if let Some(reason) = busy {
            state.last = now;
            state.last_reason = reason;
            return Err(reason);
        }
        // Permits fence a stop until the operation ends. Only an activity permit
        // restarts the clock on drop, even if a sample catches an internal read.
        if state.active != 0 { return Err("request in progress"); }
        if state.drained { return Ok(()); }
        let idle = idle.ok_or("standby disabled")?;
        let overdue = now.saturating_duration_since(state.last).checked_sub(idle).ok_or(state.last_reason)?;
        if !ready(overdue) { return Err("keeper preparing an update"); }
        state.drained = true;
        Ok(())
    }
}

static RENTAL: OnceLock<Gate> = OnceLock::new();
pub fn activate(gate: Gate) -> bool { RENTAL.set(gate).is_ok() }
pub fn enter() -> Result<Option<Permit>, Blocked> {
    RENTAL.get().map(|gate| gate.enter(Work::Activity)).transpose()
}
pub fn enter_quiet() -> Result<Option<Permit>, Blocked> { RENTAL.get().map(|gate| gate.enter(Work::Internal)).transpose() }
/// A quiet read that can run a child process, e.g. du or Git for Storage.
pub fn inspect() -> Result<Option<Permit>, Blocked> { RENTAL.get().map(|gate| gate.enter(Work::Inspection)).transpose() }

/// Mail can retry with the same call ID without blocking the relay owner.
pub fn try_start() -> Result<Option<Permit>, Blocked> {
    RENTAL.get().map(|gate| gate.admit(Work::Activity, true)).transpose()
}

/// Hold the original request before dispatch. No handler runs until admission.
pub async fn enter_start() -> Result<Option<Permit>, Blocked> {
    let Some(gate) = RENTAL.get() else { return Ok(None) };
    tokio::time::timeout(WORK_WAITS, async {
        loop {
            let changed = gate.1.notified();
            match try_start() {
                Err(Blocked::Sleeping) => changed.await,
                result => return result,
            }
        }
    }).await.unwrap_or(Err(Blocked::Sleeping))
}
pub fn blocked() -> Option<Blocked> { RENTAL.get().and_then(Gate::blocked) }
pub fn wake_stamp() -> Option<WakeStamp> { RENTAL.get().map(|gate| gate.0.lock().unwrap().wake) }

/// All user programs, including detached grandchildren, must stay in the service cgroup.
/// No private cgroup or an incomplete census is *not* evidence of idle. Only the resident and
/// Kuvo's own keeper may remain: the keeper's other children (its round's `sleep`, the periodic
/// repair, a release guard) are its own, not work. Idle agent holders eventually close through
/// their existing timers.
#[cfg(target_os = "linux")]
pub fn service_has_other_processes(updater: Option<u32>) -> Result<bool, &'static str> {
    // The template must first establish that all user workloads (including Docker and
    // detached systemd scopes) are contained by this cgroup. Without that guarantee a
    // private-looking subtree alone is insufficient evidence that stopping is safe.
    if std::env::var("KUVO_RENTAL_CGROUP_CONFINED").as_deref() != Ok("1") { return Err("service cgroup not confined"); }
    use std::{fs, path::Path};
    fn parent(pid: u32) -> Option<u32> {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        status.lines().find_map(|line| line.strip_prefix("PPid:")?.trim().parse().ok())
    }
    fn collect(path: &Path, pids: &mut Vec<u32>) -> Option<()> {
        for line in fs::read_to_string(path.join("cgroup.procs")).ok()?.lines() {
            pids.push(line.parse().ok()?);
        }
        for entry in fs::read_dir(path).ok()? {
            let entry = entry.ok()?;
            if entry.file_type().ok()?.is_dir() { collect(&entry.path(), pids)?; }
        }
        Some(())
    }
    let read = || -> Option<bool> {
        let membership = fs::read_to_string("/proc/self/cgroup").ok()?;
        let group = membership.lines().find_map(|line| line.strip_prefix("0::/"))?;
        if group.is_empty() || !group.split('/').all(|part| !part.is_empty() && part != "." && part != "..") { return None; }
        let mut pids = Vec::new();
        collect(&Path::new("/sys/fs/cgroup").join(group), &mut pids)?;
        others_than_kuvo(std::process::id(), &pids, updater, parent)
    };
    read().ok_or("incomplete service process census")
}

/// Whether any of `pids` (the service's processes) is someone's work rather than Kuvo's: not this
/// resident (`own`), its keeper and the keeper's ancestors, nor anything the keeper started beside
/// it. Anything this resident started (agents, terminals, their children) is work, and so is
/// anything left behind under init, except the verified updater and its children.
/// None where a parent can't be read.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn others_than_kuvo(own: u32, pids: &[u32], updater: Option<u32>, parent: impl Fn(u32) -> Option<u32>) -> Option<bool> {
    let mut keeper = std::collections::BTreeSet::new();
    let mut pid = parent(own)?;
    while pid > 1 && keeper.insert(pid) { pid = parent(pid)?; }
    keeper.extend(updater);
    for &start in pids {
        if start == own || keeper.contains(&start) { continue; }
        // Up its parents: Kuvo's if it meets the keeper before this resident or init.
        let mut pid = start;
        let mut seen = std::collections::BTreeSet::new();
        let kuvos = loop {
            if !seen.insert(pid) { break false; }
            match parent(pid) {
                Some(up) if up == own || up <= 1 => break false,
                Some(up) if keeper.contains(&up) => break true,
                Some(up) => pid = up,
                None => return None,
            }
        };
        if !kuvos { return Some(true); }
    }
    Some(false)
}
#[cfg(not(target_os = "linux"))]
pub fn service_has_other_processes(_updater: Option<u32>) -> Result<bool, &'static str> { Err("service process census unavailable") }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keepers_own_processes_are_not_work() {
        // systemd (1) › run keep (5) › kuvo-start keep (10) › this resident (20); beside it the
        // keeper's round `sleep` (11), the periodic repair (12) and its child (13), a guard (14).
        let parents = std::collections::BTreeMap::from([
            (5, 1), (10, 5), (20, 10), (11, 10), (12, 10), (13, 12), (14, 10),
            // An agent and its child; something it left running under init.
            (21, 20), (22, 21), (30, 1),
        ]);
        let parent = |pid: u32| parents.get(&pid).copied();
        let keeper = [5, 10, 20, 11, 12, 13, 14];
        assert_eq!(others_than_kuvo(20, &keeper, None, parent), Some(false), "the keeper's sleep, repair and guard leave it idle");
        // The updater was started by the resident, then left behind across a switch.
        for up in [1, 20] {
            let family = |pid| match pid { 40 => Some(up), 41 => Some(40), _ => parent(pid) };
            assert_eq!(others_than_kuvo(20, &[40, 41], Some(40), family), Some(false));
            assert_eq!(others_than_kuvo(20, &[40, 41], None, family), Some(true));
            assert_eq!(others_than_kuvo(20, &[40, 41, 30], Some(40), family), Some(true));
        }
        for work in [21, 22, 30] {
            let mut all = keeper.to_vec();
            all.push(work);
            assert_eq!(others_than_kuvo(20, &all, None, parent), Some(true), "{work} is work");
        }
        assert_eq!(others_than_kuvo(20, &[11, 99], None, parent), None, "a parent not read is not evidence of idle");
    }
    #[test]
    fn storage_checks_defer_a_process_sample_without_becoming_user_work() {
        let gate = Gate::new();
        gate.authorize(MAX_LEASE, 1);
        let now = Instant::now();
        let inspect = || gate.enter(Work::Inspection);
        let check = inspect().unwrap();
        assert_eq!(gate.process_sample(|| true), None);
        assert!(gate.drain_at(None, now + IDLE, gate.idle(), |_| true).is_err());
        drop(check);
        // A child can also start and finish while the census is reading /proc.
        assert_eq!(gate.process_sample(|| { drop(inspect().unwrap()); true }), None);
        assert_eq!(gate.process_sample(|| false), Some(false));
        gate.drain_at(None, now + IDLE, gate.idle(), |_| true).unwrap();
        assert!(matches!(inspect(), Err(Blocked::Sleeping)));
    }

    #[test]
    fn internal_reads_defer_standby_without_restarting_the_idle_hour() {
        let gate = Gate::new();
        gate.authorize(MAX_LEASE, 0);
        let now = Instant::now();
        for minute in 1..=60 {
            let read = gate.enter(Work::Internal).unwrap();
            let at = now + Duration::from_secs(minute * 60);
            assert!(gate.drain_at(None, at, gate.idle(), |_| true).is_err());
            drop(read);
        }
        assert!(gate.drain_at(None, now + IDLE + Duration::from_secs(5), gate.idle(), |_| true).is_ok());
    }

    #[test]
    fn continuous_idle_and_admission_share_the_fence() {
        let gate = Gate::new();
        assert_eq!(gate.blocked(), Some(Blocked::Unpaid));
        gate.authorize(MAX_LEASE, 1);
        let lease = gate.enter(Work::Activity).unwrap();
        let now = Instant::now();
        // (An idle time well inside the lease: the fence, not the lease, is what's tested.)
        let idle = Duration::from_secs(15 * 60);
        assert!(gate.drain_at(None, now + idle, Some(idle), |_| true).is_err());
        drop(lease);
        assert!(gate.drain_at(Some("running command"), now + idle, Some(idle), |_| true).is_err());
        assert!(gate.drain_at(None, now + idle * 2 - Duration::from_secs(1), Some(idle), |_| true).is_err());
        assert!(gate.drain_at(None, now + idle * 2, Some(idle), |_| false).is_err());
        assert!(gate.drain_at(None, now + idle * 2 + Duration::from_secs(1), Some(idle), |overdue| overdue == Duration::from_secs(1)).is_ok());
        assert_eq!(gate.blocked(), Some(Blocked::Sleeping));
        gate.authorize(MAX_LEASE, 1);
        assert_eq!(gate.blocked(), Some(Blocked::Sleeping));
        gate.authorize(MAX_LEASE, 2);
        assert!(gate.enter(Work::Activity).is_ok());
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
        assert!(gate.drain_at(None, now + minute - Duration::from_secs(1), gate.idle(), |_| true).is_err());
        gate.set_idle(None);
        assert!(gate.drain_at(None, now + MAX_LEASE - minute, gate.idle(), |_| true).is_err(), "never drains");
        assert_eq!(gate.blocked(), None);
        gate.set_idle(Some(minute));
        assert!(gate.drain_at(None, now + minute, gate.idle(), |_| true).is_ok());
        assert_eq!(gate.blocked(), Some(Blocked::Sleeping));
    }
}
