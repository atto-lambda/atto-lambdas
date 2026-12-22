//! Health tracking for fleet processes.
//!
//! A process is healthy only while its last successful probe is within
//! the staleness window. A failed probe clears the last success
//! immediately, so a dead process fails over on the next route call
//! instead of waiting for the window to expire. The tracker is pure
//! (timestamps are supplied by the caller); [`probe_tcp`] is the only
//! I/O, a bounded TCP connect to the process address.

use crate::routing::{Fleet, ProcessId};
use std::collections::BTreeMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Default staleness window: a process with no successful probe for
/// this long is treated as unhealthy.
pub const DEFAULT_STALE_AFTER_SECS: u64 = 30;

/// Default TCP connect timeout for a probe.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Records probe outcomes and derives health from staleness.
#[derive(Debug, Clone)]
pub struct HealthTracker {
    stale_after_secs: u64,
    /// Last successful probe time, per process.
    last_ok: BTreeMap<ProcessId, u64>,
}

impl HealthTracker {
    /// Create a tracker with the default staleness window.
    #[must_use]
    pub fn new() -> Self {
        Self::with_stale_after(DEFAULT_STALE_AFTER_SECS)
    }

    /// Create a tracker with an explicit staleness window.
    #[must_use]
    pub fn with_stale_after(stale_after_secs: u64) -> Self {
        Self {
            stale_after_secs,
            last_ok: BTreeMap::new(),
        }
    }

    /// Record a successful probe at `now_secs`.
    pub fn record_success(&mut self, id: &ProcessId, now_secs: u64) {
        self.last_ok.insert(id.clone(), now_secs);
    }

    /// Record a failed probe: the process is unhealthy immediately.
    pub fn record_failure(&mut self, id: &ProcessId) {
        self.last_ok.remove(id);
    }

    /// Whether the process has a successful probe within the window.
    #[must_use]
    pub fn is_healthy(&self, id: &ProcessId, now_secs: u64) -> bool {
        self.last_ok
            .get(id)
            .is_some_and(|last| now_secs.saturating_sub(*last) < self.stale_after_secs)
    }

    /// Push tracker state into the fleet's health flags.
    pub fn apply_to_fleet(&self, fleet: &mut Fleet, now_secs: u64) {
        for id in fleet.process_ids() {
            let healthy = self.is_healthy(&id, now_secs);
            let _ = fleet.set_healthy(&id, healthy);
        }
    }
}

impl Default for HealthTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// Probe a process address with a bounded TCP connect.
///
/// # Errors
/// Returns `false` on any resolution or connect failure.
pub fn probe_tcp(address: &str, timeout: Duration) -> bool {
    let Ok(mut addrs) = address.to_socket_addrs() else {
        return false;
    };
    let Some(addr) = addrs.next() else {
        return false;
    };
    TcpStream::connect_timeout(&addr, timeout).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::Fleet;

    fn fleet() -> Fleet {
        let mut f = Fleet::new();
        f.register_process(ProcessId("p1".into()), "127.0.0.1:7400".into(), 10)
            .unwrap();
        f.place("acme").unwrap();
        f
    }

    #[test]
    fn success_within_window_is_healthy_then_stale() {
        let mut t = HealthTracker::with_stale_after(30);
        t.record_success(&ProcessId("p1".into()), 100);
        assert!(t.is_healthy(&ProcessId("p1".into()), 129));
        assert!(!t.is_healthy(&ProcessId("p1".into()), 130));
    }

    #[test]
    fn failure_clears_health_immediately() {
        let mut t = HealthTracker::with_stale_after(30);
        t.record_success(&ProcessId("p1".into()), 100);
        t.record_failure(&ProcessId("p1".into()));
        assert!(!t.is_healthy(&ProcessId("p1".into()), 101));
    }

    #[test]
    fn apply_to_fleet_pushes_health_flags() {
        let mut f = fleet();
        let mut t = HealthTracker::with_stale_after(30);
        t.record_success(&ProcessId("p1".into()), 100);
        t.apply_to_fleet(&mut f, 101);
        assert!(f.route("acme").is_ok());
        t.apply_to_fleet(&mut f, 200);
        assert_eq!(
            f.route("acme"),
            Err(crate::routing::RouteError::NoHealthyProcess)
        );
    }

    #[test]
    fn probe_tcp_rejects_unreachable_address() {
        assert!(!probe_tcp("127.0.0.1:1", Duration::from_millis(100)));
    }
}
