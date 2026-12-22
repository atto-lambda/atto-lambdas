//! Receiver admission — Rust port of the `atto-common-source` #477
//! contract (`theatre-route-policy-v1.mjs` `create_receiver`).
//!
//! One serialized receiver per tenant/service endpoint. Admission
//! checks the trusted adapter's *current* view (tenant, principal,
//! actor, protocol, compatibility, graph permission, capability,
//! lifecycle, deadline, generation, epoch) and, only when every
//! check passes, charges **both** the slot count and the actual
//! payload bytes together. A charge is held until explicit
//! [`Receiver::retire`]; cancellation alone never returns capacity.
//! Lease identities are opaque and monotonic, so a lease can be
//! retired exactly once.
//!
//! Admission does not imply execution or commitment. `recheck` is
//! advisory preflight only: storage must compare authority
//! atomically with publication.

use std::collections::BTreeMap;

/// Maximum length of an identifier (tenant, actor, principal, ...).
pub const MAX_ID_LEN: usize = 128;

/// A route hint supplied by the sender. Hints are advisory only;
/// authority comes from [`Current`], never from the hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub endpoint: String,
    pub generation: u64,
}

/// A sender's request for admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub tenant: String,
    pub service: String,
    pub actor: String,
    pub principal: String,
    pub protocol: String,
    pub correlation: String,
    pub generation: u64,
    pub epoch: u64,
    /// Declared payload size; must equal the actual payload length.
    pub bytes: u64,
}

/// The trusted adapter's current view of the receiver. Never
/// deserialized from a DATA frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub tenant: String,
    pub service: String,
    pub protocol: String,
    pub actor: String,
    pub principal: String,
    pub owner: String,
    pub epoch: u64,
    pub now: u64,
    pub expires_at: u64,
    pub deadline: u64,
    pub generation: u64,
    pub authorized: bool,
    pub graph_allowed: bool,
    pub capable: bool,
    pub compatible: bool,
    pub ready: bool,
    pub draining: bool,
}

/// Opaque lease identity. Retire exactly once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lease(pub u64);

/// Admission outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Admitted(Lease),
    Invalid,
    Denied,
    Deadline,
    Fenced,
    Unavailable,
    Overloaded,
}

impl Admission {
    /// Whether admission succeeded.
    #[must_use]
    pub fn is_admitted(&self) -> bool {
        matches!(self, Self::Admitted(_))
    }
}

fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_ID_LEN
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

#[derive(Debug, Clone)]
struct Held {
    size: u64,
    hint: Hint,
    request: Request,
}

/// A serialized receiver for one tenant/service endpoint.
#[derive(Debug, Clone)]
pub struct Receiver {
    endpoint: String,
    tenant: String,
    service: String,
    slots: usize,
    bytes: u64,
    held: BTreeMap<Lease, Held>,
    used: u64,
    next_lease: u64,
}

impl Receiver {
    /// Create a receiver. `slots` and `bytes` must both be positive.
    ///
    /// # Errors
    /// Returns an error string for invalid ids or non-positive limits.
    pub fn new(
        endpoint: &str,
        tenant: &str,
        service: &str,
        slots: usize,
        bytes: u64,
    ) -> Result<Self, String> {
        if !valid_id(endpoint)
            || !valid_id(tenant)
            || !valid_id(service)
            || slots == 0
            || bytes == 0
        {
            return Err("invalid receiver limits".into());
        }
        Ok(Self {
            endpoint: endpoint.to_owned(),
            tenant: tenant.to_owned(),
            service: service.to_owned(),
            slots,
            bytes,
            held: BTreeMap::new(),
            used: 0,
            next_lease: 1,
        })
    }

    fn check(&self, hint: &Hint, request: &Request, current: &Current, size: u64) -> Admission {
        if !valid_id(&request.actor)
            || !valid_id(&request.correlation)
            || !valid_id(&request.principal)
            || !valid_id(&request.protocol)
            || request.bytes != size
        {
            return Admission::Invalid;
        }
        if request.tenant != self.tenant
            || request.service != self.service
            || current.tenant != self.tenant
            || current.service != self.service
            || current.principal != request.principal
            || current.protocol != request.protocol
            || !current.authorized
            || !current.graph_allowed
            || !current.capable
            || !current.compatible
        {
            return Admission::Denied;
        }
        if current.now >= current.deadline {
            return Admission::Deadline;
        }
        if hint.endpoint != self.endpoint
            || current.owner != self.endpoint
            || current.actor != request.actor
            || hint.generation != request.generation
            || current.generation != request.generation
            || current.epoch != request.epoch
            || current.now >= current.expires_at
        {
            return Admission::Fenced;
        }
        if !current.ready || current.draining {
            return Admission::Unavailable;
        }
        Admission::Admitted(Lease(0)) // sentinel; replaced by admit()
    }

    /// Admit a payload. On success both the slot and the byte charge
    /// are taken atomically (single-threaded receiver) and held
    /// until [`Receiver::retire`].
    #[must_use]
    pub fn admit(
        &mut self,
        hint: &Hint,
        request: &Request,
        current: &Current,
        payload: &[u8],
    ) -> Admission {
        let size = payload.len() as u64;
        match self.check(hint, request, current, size) {
            Admission::Admitted(_) => {}
            other => return other,
        }
        if self.held.len() >= self.slots || size > self.bytes.saturating_sub(self.used) {
            return Admission::Overloaded;
        }
        let lease = Lease(self.next_lease);
        self.next_lease = self.next_lease.saturating_add(1).max(1);
        self.held.insert(
            lease,
            Held {
                size,
                hint: Hint {
                    endpoint: self.endpoint.clone(),
                    generation: request.generation,
                },
                request: Request {
                    tenant: self.tenant.clone(),
                    service: self.service.clone(),
                    actor: request.actor.clone(),
                    principal: request.principal.clone(),
                    protocol: request.protocol.clone(),
                    generation: request.generation,
                    epoch: request.epoch,
                    correlation: request.correlation.clone(),
                    bytes: size,
                },
            },
        );
        self.used = self.used.saturating_add(size);
        Admission::Admitted(lease)
    }

    /// Advisory recheck of a held lease against a fresh current view.
    /// A rejected recheck does not retire in-flight work.
    #[must_use]
    pub fn recheck(&self, lease: Lease, current: &Current) -> Admission {
        let Some(entry) = self.held.get(&lease) else {
            return Admission::Fenced;
        };
        self.check(&entry.hint, &entry.request, current, entry.size)
    }

    /// Retire a lease, returning its slot and bytes. Returns `false`
    /// for unknown or already-retired leases.
    pub fn retire(&mut self, lease: Lease) -> bool {
        let Some(entry) = self.held.remove(&lease) else {
            return false;
        };
        self.used = self.used.saturating_sub(entry.size);
        true
    }

    /// Current usage: `(slots in use, bytes in use)`.
    #[must_use]
    pub fn usage(&self) -> (usize, u64) {
        (self.held.len(), self.used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receiver() -> Receiver {
        Receiver::new("a", "t", "s", 2, 5).unwrap()
    }

    fn hint() -> Hint {
        Hint {
            endpoint: "a".into(),
            generation: 2,
        }
    }

    fn request() -> Request {
        Request {
            tenant: "t".into(),
            service: "s".into(),
            actor: "account-7".into(),
            principal: "alice".into(),
            protocol: "p".into(),
            correlation: "c".into(),
            generation: 2,
            epoch: 7,
            bytes: 3,
        }
    }

    fn current() -> Current {
        Current {
            tenant: "t".into(),
            service: "s".into(),
            protocol: "p".into(),
            actor: "account-7".into(),
            principal: "alice".into(),
            owner: "a".into(),
            epoch: 7,
            now: 12,
            expires_at: 40,
            deadline: 30,
            generation: 2,
            authorized: true,
            graph_allowed: true,
            capable: true,
            compatible: true,
            ready: true,
            draining: false,
        }
    }

    #[test]
    fn admits_and_holds_both_charges_until_retire() {
        let mut r = receiver();
        let lease = match r.admit(&hint(), &request(), &current(), b"abc") {
            Admission::Admitted(l) => l,
            other => panic!("expected admitted, got {other:?}"),
        };
        assert_eq!(r.usage(), (1, 3));
        assert!(r.retire(lease));
        assert_eq!(r.usage(), (0, 0));
        assert!(!r.retire(lease), "double retire must fail");
    }

    #[test]
    fn rejects_stale_or_unauthorized_before_charging() {
        let mut r = receiver();
        let mut bad = current();
        bad.epoch = 8;
        assert_eq!(
            r.admit(&hint(), &request(), &bad, b"abc"),
            Admission::Fenced
        );
        let mut bad = current();
        bad.authorized = false;
        assert_eq!(
            r.admit(&hint(), &request(), &bad, b"abc"),
            Admission::Denied
        );
        let mut bad = current();
        bad.now = 30;
        assert_eq!(
            r.admit(&hint(), &request(), &bad, b"abc"),
            Admission::Deadline
        );
        let mut bad = current();
        bad.draining = true;
        assert_eq!(
            r.admit(&hint(), &request(), &bad, b"abc"),
            Admission::Unavailable
        );
        assert_eq!(r.usage(), (0, 0));
    }

    #[test]
    fn declared_bytes_must_match_payload() {
        let mut r = receiver();
        assert_eq!(
            r.admit(&hint(), &request(), &current(), b"abcd"),
            Admission::Invalid
        );
        assert_eq!(r.usage(), (0, 0));
    }

    #[test]
    fn overload_on_slots_and_bytes() {
        let mut r = receiver();
        assert!(r
            .admit(&hint(), &request(), &current(), b"abc")
            .is_admitted());
        // Second 3-byte payload exceeds the 5-byte budget.
        assert_eq!(
            r.admit(&hint(), &request(), &current(), b"abc"),
            Admission::Overloaded
        );
        let mut r = receiver();
        assert!(r
            .admit(&hint(), &request(), &current(), b"abc")
            .is_admitted());
        let mut req2 = request();
        req2.correlation = "c2".into();
        req2.bytes = 2;
        assert!(r.admit(&hint(), &req2, &current(), b"ab").is_admitted());
        let mut req3 = request();
        req3.correlation = "c3".into();
        req3.bytes = 1;
        assert_eq!(
            r.admit(&hint(), &req3, &current(), b"a"),
            Admission::Overloaded
        );
    }

    #[test]
    fn recheck_detects_epoch_rotation_without_retiring() {
        let mut r = receiver();
        let lease = match r.admit(&hint(), &request(), &current(), b"abc") {
            Admission::Admitted(l) => l,
            other => panic!("{other:?}"),
        };
        let mut rotated = current();
        rotated.epoch = 8;
        assert_eq!(r.recheck(lease, &rotated), Admission::Fenced);
        assert_eq!(r.usage(), (1, 3), "recheck must not retire");
        assert_eq!(r.recheck(Lease(999), &current()), Admission::Fenced);
    }

    #[test]
    fn invalid_receiver_limits_rejected() {
        assert!(Receiver::new("", "t", "s", 1, 1).is_err());
        assert!(Receiver::new("a", "t", "s", 0, 1).is_err());
        assert!(Receiver::new("a", "t", "s", 1, 0).is_err());
    }
}
