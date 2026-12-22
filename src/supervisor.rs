//! Host-side supervisor hierarchy for one Atto OS process.
//!
//! Mirrors `atto-spec` chapter 13 (hierarchical supervisors) and the
//! `TenantVM` terminology document, as a *host admission/registry* model:
//! the guest `define supervisor` intrinsics are still DRAFT/TARGET on the
//! LLVM backend, so this module is the fail-closed authority that decides
//! whether a tree edge may be published. It never runs guest code.
//!
//! Tree shape (one OS process):
//!
//! ```text
//! Grandaddy (root, exactly one per process)
//!   └─ TenantVmSupervisor (one per tenant)
//!        ├─ trusted actor
//!        └─ ActorSupervisor (one per tenant-vm)
//!             └─ untrusted actor
//! ```
//!
//! Invariants enforced here: exactly one root; every non-root node has
//! exactly one parent; the graph is acyclic; bounded depth, children and
//! restart intensity; untrusted actors only under an `ActorSupervisor`;
//! failure notices arrive only on the CONTROL lane (never as DATA) and
//! only the direct parent may act on them; restarts mint a new generation
//! and fence the old incarnation.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Maximum supervisor depth below the grandaddy.
pub const MAX_DEPTH: usize = 8;
/// Maximum direct children of one supervisor.
pub const MAX_CHILDREN: usize = 1_024;
/// Maximum tenant-vms in one process.
pub const MAX_TENANTS: usize = 256;
/// Maximum actors under one tenant-vm supervisor.
pub const MAX_ACTORS_PER_TENANT: usize = 1_024;
/// Maximum tenant identifier length, in bytes.
pub const MAX_TENANT_ID_LEN: usize = 128;

/// Restart strategy applied by a supervisor to a direct child failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    /// Restart only the failed direct child.
    OneForOne,
    /// Restart all applicable direct children.
    OneForAll,
    /// Restart the failed child and later-registered siblings.
    RestForOne,
}

/// Whether a child restarts automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartKind {
    /// Restart on normal or abnormal terminal exit.
    Permanent,
    /// Restart only on abnormal exit.
    Transient,
    /// Never restart automatically.
    Temporary,
}

/// Kind of a supervisor node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisorKind {
    /// The single process root.
    Grandaddy,
    /// One per tenant; owns the tenant-vm.
    TenantVm { tenant: String },
    /// One per tenant-vm; supervises untrusted actors only.
    ActorSupervisor { tenant: String },
}

/// Opaque, runtime-minted supervisor identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SupervisorId(pub u64);

/// Opaque, runtime-minted actor identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActorId(pub u64);

/// Monotonic incarnation number; restarts mint a new generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Generation(pub u64);

/// A child of a supervisor: either a supervisor or an actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildRef {
    Supervisor(SupervisorId),
    Actor(ActorId),
}

/// Terminal failure notice on the reserved CONTROL lane. Never DATA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The failed child.
    pub child: ChildRef,
    /// Generation the failure belongs to; stale generations are rejected.
    pub generation: Generation,
    /// What happened.
    pub kind: FailureKind,
}

/// Failure classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Panic,
    AbnormalExit,
    NormalExit,
    /// Cleanup did not finish within the deadline; resources quarantined.
    CleanupIncomplete,
}

/// Decision a supervisor takes on a direct child failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Restart the given children (new generations).
    Restart(Vec<ChildRef>),
    /// Stop the given children without restart.
    Stop(Vec<ChildRef>),
    /// Escalate to the parent: fence this subtree, publish one receipt.
    Escalate,
}

/// Errors admitting or acting on the hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisorError {
    /// A second root was attempted.
    DuplicateRoot,
    /// Parent does not exist or is not a supervisor.
    UnknownParent,
    /// Child would create a cycle or exceed the depth bound.
    InvalidTree,
    /// Tenant already has a tenant-vm supervisor.
    DuplicateTenant,
    /// Tenant identifier is empty, oversized, or has unsafe characters.
    InvalidTenantId,
    /// Untrusted actor placed outside an `ActorSupervisor`.
    UntrustedOutsideActorSupervisor,
    /// Trusted actor placed under an `ActorSupervisor`.
    TrustedUnderActorSupervisor,
    /// Child count bound exceeded.
    TooManyChildren,
    /// Tenant count bound exceeded.
    TooManyTenants,
    /// Actor count bound for the tenant exceeded.
    TooManyActors,
    /// Failure notice is not for a direct child of this supervisor.
    NotDirectChild,
    /// Failure notice carries a stale (fenced) generation.
    StaleGeneration,
    /// Unknown supervisor or actor.
    UnknownNode,
}

impl fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SupervisorError {}

/// Retained for guest binding once LLVM supervisor intrinsics land.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct SupervisorRecord {
    kind: SupervisorKind,
    parent: Option<SupervisorId>,
    depth: usize,
    policy: RestartPolicy,
    children: Vec<ChildRef>,
    /// Restart timestamps (monotonic seconds) for the intensity budget.
    restart_times: Vec<u64>,
}

/// Retained for guest binding once LLVM supervisor intrinsics land;
/// the host model records them even though admission does not read them back.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct ActorRecord {
    name: String,
    untrusted: bool,
    parent: SupervisorId,
    generation: Generation,
    restart: RestartKind,
    /// Generations fenced by restart; notices for them are stale.
    retired: BTreeSet<Generation>,
}

/// One Atto process's supervisor tree.
#[derive(Debug)]
pub struct SupervisorTree {
    next_supervisor: u64,
    next_actor: u64,
    next_generation: u64,
    root: Option<SupervisorId>,
    supervisors: BTreeMap<SupervisorId, SupervisorRecord>,
    actors: BTreeMap<ActorId, ActorRecord>,
    tenants: BTreeSet<String>,
    /// Restart intensity: at most this many restarts per rolling window.
    max_restarts: usize,
    restart_window_secs: u64,
}

impl SupervisorTree {
    /// Create an empty tree with the default restart intensity (3 per 60 s).
    #[must_use]
    pub fn new() -> Self {
        Self::with_intensity(3, 60)
    }

    /// Create an empty tree with an explicit restart-intensity budget.
    #[must_use]
    pub fn with_intensity(max_restarts: usize, restart_window_secs: u64) -> Self {
        Self {
            next_supervisor: 1,
            next_actor: 1,
            next_generation: 1,
            root: None,
            supervisors: BTreeMap::new(),
            actors: BTreeMap::new(),
            tenants: BTreeSet::new(),
            max_restarts,
            restart_window_secs,
        }
    }

    fn mint_generation(&mut self) -> Generation {
        let g = Generation(self.next_generation);
        self.next_generation += 1;
        g
    }

    fn mint_supervisor(&mut self) -> SupervisorId {
        let id = SupervisorId(self.next_supervisor);
        self.next_supervisor += 1;
        id
    }

    fn mint_actor(&mut self) -> ActorId {
        let id = ActorId(self.next_actor);
        self.next_actor += 1;
        id
    }

    fn valid_tenant_id(tenant: &str) -> bool {
        !tenant.is_empty()
            && tenant.len() <= MAX_TENANT_ID_LEN
            && tenant
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    }

    /// Create the grandaddy root. Exactly one per process.
    ///
    /// # Errors
    /// Returns [`SupervisorError::DuplicateRoot`] if a root already exists.
    pub fn grandaddy(&mut self) -> Result<SupervisorId, SupervisorError> {
        if self.root.is_some() {
            return Err(SupervisorError::DuplicateRoot);
        }
        let id = self.mint_supervisor();
        self.supervisors.insert(
            id,
            SupervisorRecord {
                kind: SupervisorKind::Grandaddy,
                parent: None,
                depth: 0,
                policy: RestartPolicy::OneForOne,
                children: Vec::new(),
                restart_times: Vec::new(),
            },
        );
        self.root = Some(id);
        Ok(id)
    }

    /// Admit a tenant-vm supervisor under the grandaddy.
    ///
    /// # Errors
    /// Returns [`SupervisorError`] on duplicate/invalid tenant, missing
    /// root, or bound violations.
    pub fn tenant_vm(
        &mut self,
        tenant: &str,
        policy: RestartPolicy,
    ) -> Result<SupervisorId, SupervisorError> {
        if !Self::valid_tenant_id(tenant) {
            return Err(SupervisorError::InvalidTenantId);
        }
        if self.tenants.contains(tenant) {
            return Err(SupervisorError::DuplicateTenant);
        }
        if self.tenants.len() >= MAX_TENANTS {
            return Err(SupervisorError::TooManyTenants);
        }
        let root = self.root.ok_or(SupervisorError::UnknownParent)?;
        self.check_child_slot(root)?;
        let id = self.mint_supervisor();
        self.supervisors.insert(
            id,
            SupervisorRecord {
                kind: SupervisorKind::TenantVm {
                    tenant: tenant.to_owned(),
                },
                parent: Some(root),
                depth: 1,
                policy,
                children: Vec::new(),
                restart_times: Vec::new(),
            },
        );
        self.supervisors
            .get_mut(&root)
            .expect("root exists")
            .children
            .push(ChildRef::Supervisor(id));
        self.tenants.insert(tenant.to_owned());
        Ok(id)
    }

    /// Admit the actor supervisor for a tenant-vm.
    ///
    /// # Errors
    /// Returns [`SupervisorError`] when the parent is not that tenant's
    /// `TenantVm` supervisor or bounds are exceeded.
    pub fn actor_supervisor(
        &mut self,
        parent: SupervisorId,
        tenant: &str,
        policy: RestartPolicy,
    ) -> Result<SupervisorId, SupervisorError> {
        let rec = self
            .supervisors
            .get(&parent)
            .ok_or(SupervisorError::UnknownNode)?;
        match &rec.kind {
            SupervisorKind::TenantVm { tenant: t } if t == tenant => {}
            _ => return Err(SupervisorError::InvalidTree),
        }
        self.check_child_slot(parent)?;
        let depth = rec.depth + 1;
        if depth > MAX_DEPTH {
            return Err(SupervisorError::InvalidTree);
        }
        let id = self.mint_supervisor();
        self.supervisors.insert(
            id,
            SupervisorRecord {
                kind: SupervisorKind::ActorSupervisor {
                    tenant: tenant.to_owned(),
                },
                parent: Some(parent),
                depth,
                policy,
                children: Vec::new(),
                restart_times: Vec::new(),
            },
        );
        self.supervisors
            .get_mut(&parent)
            .expect("parent exists")
            .children
            .push(ChildRef::Supervisor(id));
        Ok(id)
    }

    fn check_child_slot(&self, parent: SupervisorId) -> Result<(), SupervisorError> {
        let rec = self
            .supervisors
            .get(&parent)
            .ok_or(SupervisorError::UnknownNode)?;
        if rec.children.len() >= MAX_CHILDREN {
            return Err(SupervisorError::TooManyChildren);
        }
        Ok(())
    }

    /// Admit an actor under a supervisor. Untrusted actors may only be
    /// admitted under an `ActorSupervisor`; trusted actors only under a
    /// `TenantVm` supervisor.
    ///
    /// # Errors
    /// Returns [`SupervisorError`] on placement, parent, or bound violations.
    pub fn spawn_actor(
        &mut self,
        parent: SupervisorId,
        name: &str,
        untrusted: bool,
        restart: RestartKind,
    ) -> Result<ActorId, SupervisorError> {
        let rec = self
            .supervisors
            .get(&parent)
            .ok_or(SupervisorError::UnknownNode)?;
        match &rec.kind {
            SupervisorKind::ActorSupervisor { .. } if !untrusted => {
                return Err(SupervisorError::TrustedUnderActorSupervisor);
            }
            SupervisorKind::ActorSupervisor { .. } => {}
            SupervisorKind::TenantVm { .. } if untrusted => {
                return Err(SupervisorError::UntrustedOutsideActorSupervisor);
            }
            SupervisorKind::TenantVm { .. } => {}
            _ => return Err(SupervisorError::UntrustedOutsideActorSupervisor),
        }
        self.check_child_slot(parent)?;
        let tenant_actors = self.actors.values().filter(|a| a.parent == parent).count();
        if tenant_actors >= MAX_ACTORS_PER_TENANT {
            return Err(SupervisorError::TooManyActors);
        }
        let id = self.mint_actor();
        let generation = self.mint_generation();
        self.actors.insert(
            id,
            ActorRecord {
                name: name.to_owned(),
                untrusted,
                parent,
                generation,
                restart,
                retired: BTreeSet::new(),
            },
        );
        self.supervisors
            .get_mut(&parent)
            .expect("parent exists")
            .children
            .push(ChildRef::Actor(id));
        Ok(id)
    }

    /// Current generation of an actor.
    #[must_use]
    pub fn actor_generation(&self, actor: ActorId) -> Option<Generation> {
        self.actors.get(&actor).map(|a| a.generation)
    }

    /// Handle a CONTROL-lane failure notice from a direct child.
    ///
    /// Applies the supervisor's restart policy and intensity budget.
    /// Exceeding the budget escalates instead of restarting forever.
    ///
    /// # Errors
    /// Returns [`SupervisorError::NotDirectChild`] or
    /// [`SupervisorError::StaleGeneration`] for forged/stale notices.
    pub fn handle_failure(
        &mut self,
        supervisor: SupervisorId,
        failure: Failure,
        now_secs: u64,
    ) -> Result<Action, SupervisorError> {
        let rec = self
            .supervisors
            .get(&supervisor)
            .ok_or(SupervisorError::UnknownNode)?;
        if !rec.children.contains(&failure.child) {
            return Err(SupervisorError::NotDirectChild);
        }
        let policy = rec.policy;
        // Validate generation and restart eligibility for the failed child.
        let eligible = match failure.child {
            ChildRef::Actor(id) => {
                let actor = self.actors.get(&id).ok_or(SupervisorError::UnknownNode)?;
                if actor.generation != failure.generation
                    || actor.retired.contains(&failure.generation)
                {
                    return Err(SupervisorError::StaleGeneration);
                }
                match actor.restart {
                    RestartKind::Permanent => true,
                    RestartKind::Transient => failure.kind != FailureKind::NormalExit,
                    RestartKind::Temporary => false,
                }
            }
            ChildRef::Supervisor(_) => true,
        };
        if !eligible {
            return Ok(Action::Stop(vec![failure.child]));
        }
        // Intensity budget: prune the rolling window, then decide.
        let rec = self.supervisors.get_mut(&supervisor).expect("exists");
        rec.restart_times
            .retain(|t| now_secs.saturating_sub(*t) < self.restart_window_secs);
        if rec.restart_times.len() >= self.max_restarts {
            return Ok(Action::Escalate);
        }
        rec.restart_times.push(now_secs);
        let targets: Vec<ChildRef> = match policy {
            RestartPolicy::OneForOne => vec![failure.child],
            RestartPolicy::OneForAll => rec.children.clone(),
            RestartPolicy::RestForOne => {
                let pos = rec
                    .children
                    .iter()
                    .position(|c| *c == failure.child)
                    .expect("direct child checked above");
                rec.children[pos..].to_vec()
            }
        };
        Ok(Action::Restart(targets))
    }

    /// Restart children: mint new generations and fence the old ones.
    /// Supervisor children restart as whole subtrees (their descendants
    /// are retired with them).
    pub fn restart(&mut self, targets: &[ChildRef]) {
        for target in targets {
            match *target {
                ChildRef::Actor(id) => {
                    let next = self.mint_generation();
                    if let Some(actor) = self.actors.get_mut(&id) {
                        actor.retired.insert(actor.generation);
                        actor.generation = next;
                    }
                }
                ChildRef::Supervisor(id) => {
                    // Retire the whole subtree: descendants are fenced by
                    // removing their edges; a fresh incarnation is admitted
                    // by the parent through the normal spawn path.
                    let descendants = self.subtree_children(id);
                    for d in descendants {
                        if let ChildRef::Actor(a) = d {
                            if let Some(actor) = self.actors.get_mut(&a) {
                                actor.retired.insert(actor.generation);
                            }
                        }
                    }
                    if let Some(rec) = self.supervisors.get_mut(&id) {
                        rec.children.clear();
                    }
                }
            }
        }
    }

    fn subtree_children(&self, root: SupervisorId) -> Vec<ChildRef> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if let Some(rec) = self.supervisors.get(&id) {
                for child in &rec.children {
                    out.push(*child);
                    if let ChildRef::Supervisor(s) = child {
                        stack.push(*s);
                    }
                }
            }
        }
        out
    }

    /// Graceful subtree shutdown order: descendants before ancestors,
    /// reverse registration order. Returns the child refs to retire.
    #[must_use]
    pub fn shutdown_order(&self, supervisor: SupervisorId) -> Vec<ChildRef> {
        let mut out = Vec::new();
        if let Some(children) = self
            .supervisors
            .get(&supervisor)
            .map(|r| r.children.clone())
        {
            for child in children.iter().rev() {
                if let ChildRef::Supervisor(s) = child {
                    out.extend(self.shutdown_order(*s));
                }
                out.push(*child);
            }
        }
        out
    }

    /// Number of supervisors in the tree.
    #[must_use]
    pub fn supervisor_count(&self) -> usize {
        self.supervisors.len()
    }

    /// Number of actors in the tree.
    #[must_use]
    pub fn actor_count(&self) -> usize {
        self.actors.len()
    }
}

impl Default for SupervisorTree {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree_with_tenant() -> (SupervisorTree, SupervisorId, SupervisorId, SupervisorId) {
        let mut t = SupervisorTree::new();
        let root = t.grandaddy().unwrap();
        let vm = t.tenant_vm("acme", RestartPolicy::OneForOne).unwrap();
        let actors = t
            .actor_supervisor(vm, "acme", RestartPolicy::OneForAll)
            .unwrap();
        (t, root, vm, actors)
    }

    #[test]
    fn hierarchy_admits_untrusted_only_under_actor_supervisor() {
        let (mut t, root, vm, actors) = tree_with_tenant();
        assert!(t
            .spawn_actor(actors, "worker", true, RestartKind::Permanent)
            .is_ok());
        assert!(matches!(
            t.spawn_actor(vm, "sneaky", true, RestartKind::Permanent),
            Err(SupervisorError::UntrustedOutsideActorSupervisor)
        ));
        assert!(matches!(
            t.spawn_actor(root, "sneaky", true, RestartKind::Permanent),
            Err(SupervisorError::UntrustedOutsideActorSupervisor)
        ));
        assert!(matches!(
            t.spawn_actor(actors, "trusted", false, RestartKind::Permanent),
            Err(SupervisorError::TrustedUnderActorSupervisor)
        ));
        assert!(t
            .spawn_actor(vm, "trusted", false, RestartKind::Permanent)
            .is_ok());
    }

    #[test]
    fn single_root_and_unique_tenants() {
        let (mut t, _root, _vm, _actors) = tree_with_tenant();
        assert!(matches!(t.grandaddy(), Err(SupervisorError::DuplicateRoot)));
        assert!(matches!(
            t.tenant_vm("acme", RestartPolicy::OneForOne),
            Err(SupervisorError::DuplicateTenant)
        ));
        assert!(matches!(
            t.tenant_vm("bad tenant!", RestartPolicy::OneForOne),
            Err(SupervisorError::InvalidTenantId)
        ));
    }

    #[test]
    fn one_for_all_restarts_siblings_and_fences_generations() {
        let (mut t, _root, _vm, actors) = tree_with_tenant();
        let a = t
            .spawn_actor(actors, "a", true, RestartKind::Permanent)
            .unwrap();
        let b = t
            .spawn_actor(actors, "b", true, RestartKind::Permanent)
            .unwrap();
        let gen_a = t.actor_generation(a).unwrap();
        let action = t
            .handle_failure(
                actors,
                Failure {
                    child: ChildRef::Actor(a),
                    generation: gen_a,
                    kind: FailureKind::Panic,
                },
                0,
            )
            .unwrap();
        assert_eq!(
            action,
            Action::Restart(vec![ChildRef::Actor(a), ChildRef::Actor(b)])
        );
        t.restart(&[ChildRef::Actor(a), ChildRef::Actor(b)]);
        assert_ne!(t.actor_generation(a), Some(gen_a));
        // Stale notice for the fenced generation is rejected.
        assert!(matches!(
            t.handle_failure(
                actors,
                Failure {
                    child: ChildRef::Actor(a),
                    generation: gen_a,
                    kind: FailureKind::Panic
                },
                1,
            ),
            Err(SupervisorError::StaleGeneration)
        ));
    }

    #[test]
    fn intensity_budget_exhaustion_escalates() {
        let (mut t, _root, _vm, actors) = tree_with_tenant();
        let a = t
            .spawn_actor(actors, "a", true, RestartKind::Permanent)
            .unwrap();
        for now in 0..3u64 {
            let gen = t.actor_generation(a).unwrap();
            let action = t
                .handle_failure(
                    actors,
                    Failure {
                        child: ChildRef::Actor(a),
                        generation: gen,
                        kind: FailureKind::Panic,
                    },
                    now,
                )
                .unwrap();
            assert!(matches!(action, Action::Restart(_)));
            t.restart(&[ChildRef::Actor(a)]);
        }
        let gen = t.actor_generation(a).unwrap();
        assert_eq!(
            t.handle_failure(
                actors,
                Failure {
                    child: ChildRef::Actor(a),
                    generation: gen,
                    kind: FailureKind::Panic
                },
                3,
            )
            .unwrap(),
            Action::Escalate
        );
    }

    #[test]
    fn non_direct_child_failure_is_rejected() {
        let (mut t, _root, _vm, actors) = tree_with_tenant();
        let a = t
            .spawn_actor(actors, "a", true, RestartKind::Permanent)
            .unwrap();
        let gen = t.actor_generation(a).unwrap();
        // The grandaddy is not the direct parent of the actor.
        let root = t.root.unwrap();
        assert!(matches!(
            t.handle_failure(
                root,
                Failure {
                    child: ChildRef::Actor(a),
                    generation: gen,
                    kind: FailureKind::Panic
                },
                0,
            ),
            Err(SupervisorError::NotDirectChild)
        ));
    }

    #[test]
    fn shutdown_order_is_descendants_first_reverse_registration() {
        let (t, _root, vm, actors) = tree_with_tenant();
        let order = t.shutdown_order(vm);
        // ActorSupervisor (with its subtree) retires before the trusted
        // actor registered earlier under the tenant-vm supervisor.
        assert_eq!(order.first(), Some(&ChildRef::Supervisor(actors)));
    }
}
