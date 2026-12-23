//! Authoritative actor directory with leadership epochs (Wave 2).
//!
//! One directory per cluster. It is the only authority that may
//! issue ownership epochs; epochs are monotonic per actor and never
//! reused. A transfer bumps the epoch and revokes the previous
//! owner: any state-changing operation carrying a stale epoch is
//! rejected, including operations already in flight. Failure
//! suspicion alone never authorizes a second writer — only a
//! directory-issued transfer does.
//!
//! This is a host-side model of the directory's decision logic;
//! consensus (five voters) is the persistence layer above it.

use std::collections::BTreeMap;

/// Actor identity (logical, not physical).
pub type ActorId = String;
/// Owner identity (machine/process).
pub type OwnerId = String;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ownership {
    owner: OwnerId,
    epoch: u64,
}

/// The authoritative actor directory.
#[derive(Debug, Default, Clone)]
pub struct Directory {
    owners: BTreeMap<ActorId, Ownership>,
}

impl Directory {
    /// Create an empty directory.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Claim an unowned actor. Returns the issued epoch (1 for a
    /// first claim), or `None` if the actor is already owned.
    pub fn claim(&mut self, actor: ActorId, owner: OwnerId) -> Option<u64> {
        if self.owners.contains_key(&actor) {
            return None;
        }
        self.owners.insert(actor, Ownership { owner, epoch: 1 });
        Some(1)
    }

    /// Transfer ownership to a new owner, issuing the next epoch.
    /// The previous owner is revoked immediately. Returns the new
    /// epoch, or `None` if the actor is unowned.
    pub fn transfer(&mut self, actor: &str, new_owner: OwnerId) -> Option<u64> {
        let entry = self.owners.get_mut(actor)?;
        entry.epoch = entry.epoch.saturating_add(1).max(1);
        entry.owner = new_owner;
        Some(entry.epoch)
    }

    /// Whether `(owner, epoch)` is the current authority for `actor`.
    /// Stale epochs — including in-flight operations from a revoked
    /// owner — are rejected.
    #[must_use]
    pub fn is_current(&self, actor: &str, owner: &str, epoch: u64) -> bool {
        self.owners
            .get(actor)
            .is_some_and(|o| o.owner == *owner && o.epoch == epoch)
    }

    /// Current owner and epoch for an actor, if owned.
    #[must_use]
    pub fn current(&self, actor: &str) -> Option<(&OwnerId, u64)> {
        self.owners.get(actor).map(|o| (&o.owner, o.epoch))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_writer_and_epoch_monotonicity() {
        let mut d = Directory::new();
        assert_eq!(d.claim("Account(123)".into(), "machine-17".into()), Some(1));
        assert_eq!(d.claim("Account(123)".into(), "machine-32".into()), None);
        assert!(d.is_current("Account(123)", "machine-17", 1));
        assert!(!d.is_current("Account(123)", "machine-32", 1));
    }

    #[test]
    fn transfer_revokes_old_owner_including_in_flight_ops() {
        let mut d = Directory::new();
        d.claim("Account(123)".into(), "machine-17".into());
        // Simulate epochs 2..=41 via repeated transfers.
        for _ in 1..41 {
            d.transfer("Account(123)", "machine-17".into());
        }
        assert_eq!(
            d.current("Account(123)"),
            Some((&"machine-17".to_string(), 41))
        );
        // Machine 17 becomes unreachable; machine 32 takes ownership.
        assert_eq!(d.transfer("Account(123)", "machine-32".into()), Some(42));
        // An in-flight operation carrying epoch 41 must be rejected.
        assert!(!d.is_current("Account(123)", "machine-17", 41));
        assert!(d.is_current("Account(123)", "machine-32", 42));
        // Revoked authority never becomes current again.
        assert!(!d.is_current("Account(123)", "machine-17", 42));
    }

    #[test]
    fn transfer_of_unowned_actor_fails() {
        let mut d = Directory::new();
        assert_eq!(d.transfer("ghost", "machine-1".into()), None);
        assert!(!d.is_current("ghost", "machine-1", 1));
    }
}
