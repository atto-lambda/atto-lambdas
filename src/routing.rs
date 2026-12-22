//! Fleet routing: which OS process hosts which tenant.
//!
//! One box runs 10–15 Atto OS processes (the Cloudflare/workerd analogy:
//! a fleet of workers, each hosting many isolates). This module is the
//! control-plane placement authority: it decides, deterministically and
//! fail-closed, which process a tenant's requests go to, and re-places
//! tenants when a process dies or drains. It owns no sockets; the HTTP
//! ingress (or provider adapter) consults [`Fleet::route`] and forwards.
//!
//! Placement is rendezvous (highest-random-weight) hashing over the
//! healthy, non-draining processes, with sticky affinity: a tenant that
//! already lives on a healthy process stays there until that process
//! becomes unhealthy or drains. Draining processes keep their existing
//! tenants but accept no new placements.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Maximum processes in one fleet (covers the 10–15 per box target).
pub const MAX_PROCESSES: usize = 64;
/// Maximum tenants placed on one process.
pub const MAX_TENANTS_PER_PROCESS: usize = 1_024;
/// Maximum tenant identifier length, in bytes.
pub const MAX_TENANT_ID_LEN: usize = 128;

/// Opaque process identity, minted by the fleet operator.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcessId(pub String);

/// A registered OS process hosting Atto tenant-vms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRecord {
    /// Process identity.
    pub id: ProcessId,
    /// Loopback or fleet address the ingress forwards to.
    pub address: String,
    /// Maximum tenants this process will host.
    pub capacity: usize,
    /// Whether the process passed its last health check.
    pub healthy: bool,
    /// Draining: keeps existing tenants, accepts no new placements.
    pub draining: bool,
}

/// Where a request for a tenant goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// Process hosting the tenant-vm.
    pub process: ProcessId,
    /// Tenant identifier (validated).
    pub tenant: String,
}

/// Routing errors. All fail closed: no guessed placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteError {
    /// Tenant identifier is empty, oversized, or has unsafe characters.
    InvalidTenantId,
    /// Tenant is not placed on any process.
    UnknownTenant,
    /// No healthy, non-draining process has capacity.
    NoHealthyProcess,
    /// Process already registered.
    DuplicateProcess,
    /// Process not registered.
    UnknownProcess,
    /// Fleet process bound exceeded.
    TooManyProcesses,
    /// Process capacity is zero.
    InvalidCapacity,
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for RouteError {}

fn valid_tenant_id(tenant: &str) -> bool {
    !tenant.is_empty()
        && tenant.len() <= MAX_TENANT_ID_LEN
        && tenant
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

/// FNV-1a 64-bit hash, deterministic across runs and platforms.
fn fnv1a(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// The fleet: process registry plus tenant placement.
#[derive(Debug, Default)]
pub struct Fleet {
    processes: BTreeMap<ProcessId, ProcessRecord>,
    /// tenant -> process currently hosting its tenant-vm.
    placement: BTreeMap<String, ProcessId>,
}

impl Fleet {
    /// Create an empty fleet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a process. Starts healthy and accepting placements.
    ///
    /// # Errors
    /// Returns [`RouteError`] on duplicate id, zero capacity, or bound
    /// violations.
    pub fn register_process(
        &mut self,
        id: ProcessId,
        address: String,
        capacity: usize,
    ) -> Result<(), RouteError> {
        if capacity == 0 {
            return Err(RouteError::InvalidCapacity);
        }
        if self.processes.contains_key(&id) {
            return Err(RouteError::DuplicateProcess);
        }
        if self.processes.len() >= MAX_PROCESSES {
            return Err(RouteError::TooManyProcesses);
        }
        self.processes.insert(
            id.clone(),
            ProcessRecord {
                id,
                address,
                capacity,
                healthy: true,
                draining: false,
            },
        );
        Ok(())
    }

    /// Mark a process healthy or unhealthy (health-check result).
    ///
    /// # Errors
    /// Returns [`RouteError::UnknownProcess`] for unregistered ids.
    pub fn set_healthy(&mut self, id: &ProcessId, healthy: bool) -> Result<(), RouteError> {
        self.processes
            .get_mut(id)
            .ok_or(RouteError::UnknownProcess)?
            .healthy = healthy;
        Ok(())
    }

    /// Start draining a process: existing tenants stay, no new placements.
    ///
    /// # Errors
    /// Returns [`RouteError::UnknownProcess`] for unregistered ids.
    pub fn drain(&mut self, id: &ProcessId) -> Result<(), RouteError> {
        self.processes
            .get_mut(id)
            .ok_or(RouteError::UnknownProcess)?
            .draining = true;
        Ok(())
    }

    /// Drain every registered process (shutdown path: existing tenants
    /// stay, no new placements). Returns the drained ids.
    pub fn drain_all(&mut self) -> Vec<ProcessId> {
        let ids: Vec<ProcessId> = self.processes.keys().cloned().collect();
        for id in &ids {
            let _ = self.drain(id);
        }
        ids
    }

    /// Remove a process and all its placements (call after [`Fleet::rebalance`]).
    ///
    /// # Errors
    /// Returns [`RouteError::UnknownProcess`] for unregistered ids.
    pub fn remove_process(&mut self, id: &ProcessId) -> Result<(), RouteError> {
        if self.processes.remove(id).is_none() {
            return Err(RouteError::UnknownProcess);
        }
        self.placement.retain(|_, p| p != id);
        Ok(())
    }

    fn tenant_count(&self, process: &ProcessId) -> usize {
        self.placement.values().filter(|p| *p == process).count()
    }

    fn eligible(&self, process: &ProcessRecord) -> bool {
        process.healthy
            && !process.draining
            && self.tenant_count(&process.id) < process.capacity.min(MAX_TENANTS_PER_PROCESS)
    }

    /// Pick the best process for a tenant by rendezvous hashing.
    fn pick(&self, tenant: &str) -> Option<ProcessId> {
        self.processes
            .values()
            .filter(|p| self.eligible(p))
            .max_by_key(|p| fnv1a(&format!("{tenant}\0{}", p.id.0)))
            .map(|p| p.id.clone())
    }

    /// Place a tenant on a process (sticky if already placed healthily).
    ///
    /// # Errors
    /// Returns [`RouteError`] for invalid tenant ids or when no healthy
    /// process has capacity.
    pub fn place(&mut self, tenant: &str) -> Result<ProcessId, RouteError> {
        if !valid_tenant_id(tenant) {
            return Err(RouteError::InvalidTenantId);
        }
        if let Some(current) = self.placement.get(tenant) {
            if let Some(rec) = self.processes.get(current) {
                if rec.healthy {
                    return Ok(current.clone());
                }
            }
        }
        self.place_forced(tenant)
    }

    /// Place a tenant ignoring stickiness (used by rebalance for
    /// draining processes, which keep tenants only until rebalanced).
    fn place_forced(&mut self, tenant: &str) -> Result<ProcessId, RouteError> {
        let target = self.pick(tenant).ok_or(RouteError::NoHealthyProcess)?;
        self.placement.insert(tenant.to_owned(), target.clone());
        Ok(target)
    }

    /// Route a request for a tenant to its process.
    ///
    /// # Errors
    /// Returns [`RouteError::UnknownTenant`] when the tenant is not
    /// placed, or [`RouteError::NoHealthyProcess`] when its process is
    /// unhealthy and no replacement exists.
    pub fn route(&mut self, tenant: &str) -> Result<Route, RouteError> {
        if !valid_tenant_id(tenant) {
            return Err(RouteError::InvalidTenantId);
        }
        match self.placement.get(tenant).cloned() {
            Some(process) => {
                let healthy = self
                    .processes
                    .get(&process)
                    .map(|r| r.healthy)
                    .unwrap_or(false);
                if healthy {
                    return Ok(Route {
                        process,
                        tenant: tenant.to_owned(),
                    });
                }
                // Process died: re-place via rendezvous hashing.
                let target = self.pick(tenant).ok_or(RouteError::NoHealthyProcess)?;
                self.placement.insert(tenant.to_owned(), target.clone());
                Ok(Route {
                    process: target,
                    tenant: tenant.to_owned(),
                })
            }
            None => Err(RouteError::UnknownTenant),
        }
    }

    /// Re-place every tenant whose process is unhealthy or draining.
    /// Returns the `(tenant, from, to)` moves made.
    pub fn rebalance(&mut self) -> Vec<(String, ProcessId, ProcessId)> {
        let mut moves = Vec::new();
        let tenants: Vec<String> = self.placement.keys().cloned().collect();
        for tenant in tenants {
            let current = self.placement.get(&tenant).cloned();
            let needs_move = match &current {
                Some(p) => {
                    let rec = self.processes.get(p);
                    rec.is_none_or(|r| !r.healthy || r.draining)
                }
                None => false,
            };
            if needs_move {
                if let (Some(from), Ok(to)) = (current.clone(), self.place_forced(&tenant)) {
                    if from != to {
                        moves.push((tenant, from, to));
                    }
                }
            }
        }
        moves
    }

    /// Number of registered processes.
    #[must_use]
    pub fn process_count(&self) -> usize {
        self.processes.len()
    }

    /// All registered process ids, in sorted order.
    #[must_use]
    pub fn process_ids(&self) -> Vec<ProcessId> {
        self.processes.keys().cloned().collect()
    }

    /// Address of a registered process, if any.
    #[must_use]
    pub fn address_of(&self, id: &ProcessId) -> Option<String> {
        self.processes.get(id).map(|r| r.address.clone())
    }

    /// Number of placed tenants.
    #[must_use]
    pub fn tenant_count_total(&self) -> usize {
        self.placement.len()
    }

    /// Tenants currently placed on a process.
    #[must_use]
    pub fn tenants_on(&self, process: &ProcessId) -> BTreeSet<String> {
        self.placement
            .iter()
            .filter(|(_, p)| *p == process)
            .map(|(t, _)| t.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fleet_with(n: usize) -> Fleet {
        let mut f = Fleet::new();
        for i in 0..n {
            f.register_process(
                ProcessId(format!("proc-{i}")),
                format!("127.0.0.1:{}", 7400 + i),
                10,
            )
            .unwrap();
        }
        f
    }

    #[test]
    fn placement_is_sticky_and_deterministic() {
        let mut f = fleet_with(12);
        let first = f.place("acme").unwrap();
        assert_eq!(f.place("acme").unwrap(), first);
        assert_eq!(f.route("acme").unwrap().process, first);
    }

    #[test]
    fn unhealthy_process_triggers_failover() {
        let mut f = fleet_with(12);
        let first = f.place("acme").unwrap();
        f.set_healthy(&first, false).unwrap();
        let second = f.route("acme").unwrap().process;
        assert_ne!(second, first);
        assert!(f.processes.get(&second).unwrap().healthy);
    }

    #[test]
    fn drain_keeps_existing_tenants_but_rebalances_on_request() {
        let mut f = fleet_with(12);
        let first = f.place("acme").unwrap();
        f.drain(&first).unwrap();
        // Sticky while healthy: still routed to the draining process.
        assert_eq!(f.route("acme").unwrap().process, first);
        let moves = f.rebalance();
        assert_eq!(moves.len(), 1);
        assert_ne!(f.route("acme").unwrap().process, first);
    }

    #[test]
    fn unknown_tenant_and_no_healthy_process_fail_closed() {
        let mut f = fleet_with(2);
        assert_eq!(f.route("ghost"), Err(RouteError::UnknownTenant));
        f.set_healthy(&ProcessId("proc-0".into()), false).unwrap();
        f.set_healthy(&ProcessId("proc-1".into()), false).unwrap();
        assert_eq!(f.place("acme"), Err(RouteError::NoHealthyProcess));
        assert_eq!(f.route("acme"), Err(RouteError::UnknownTenant));
    }

    #[test]
    fn capacity_is_respected() {
        let mut f = Fleet::new();
        f.register_process(ProcessId("only".into()), "127.0.0.1:7400".into(), 1)
            .unwrap();
        assert!(f.place("one").is_ok());
        assert_eq!(f.place("two"), Err(RouteError::NoHealthyProcess));
    }

    #[test]
    fn invalid_tenant_ids_rejected() {
        let mut f = fleet_with(2);
        assert_eq!(f.place("bad tenant!"), Err(RouteError::InvalidTenantId));
        assert_eq!(f.route(""), Err(RouteError::InvalidTenantId));
    }
}
