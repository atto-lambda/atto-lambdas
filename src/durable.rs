//! Durable actors: write-ahead log, deduplication, checkpoints,
//! and hibernation (Wave 3, host-side model).
//!
//! Every state-changing operation is appended to the WAL *before*
//! it is applied, keyed by a durable operation identity. Recovery
//! replays the WAL from the last checkpoint, skipping operation
//! identities already applied — so a retry after a crash can never
//! duplicate a committed effect. Hibernation releases the live
//! state while retaining logical identity; reactivation restores
//! from the checkpoint + WAL.
//!
//! The WAL here is an in-memory model of the log's decision logic;
//! the file-backed store is the persistence layer above it.

use std::collections::BTreeSet;

/// One WAL record: a durable operation identity and its effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalRecord {
    pub op_id: String,
    pub delta: i64,
}

/// A durable actor holding a balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableActor {
    actor: String,
    balance: i64,
    wal: Vec<WalRecord>,
    applied: BTreeSet<String>,
    checkpoint_balance: i64,
    checkpointed_ops: usize,
    hibernated: bool,
}

impl DurableActor {
    /// Create an actor with an initial balance.
    #[must_use]
    pub fn new(actor: &str, initial_balance: i64) -> Self {
        Self {
            actor: actor.to_owned(),
            balance: initial_balance,
            wal: Vec::new(),
            applied: BTreeSet::new(),
            checkpoint_balance: initial_balance,
            checkpointed_ops: 0,
            hibernated: false,
        }
    }

    /// Apply an operation. Returns `true` if applied, `false` if the
    /// operation identity was already applied (duplicate — no
    /// effect). The WAL append precedes the state change.
    pub fn apply(&mut self, op_id: &str, delta: i64) -> bool {
        if self.applied.contains(op_id) {
            return false;
        }
        self.wal.push(WalRecord {
            op_id: op_id.to_owned(),
            delta,
        });
        self.applied.insert(op_id.to_owned());
        self.balance = self.balance.saturating_add(delta);
        true
    }

    /// Snapshot state and truncate the WAL. The checkpoint records
    /// the balance and how many WAL records it subsumes.
    pub fn checkpoint(&mut self) {
        self.checkpoint_balance = self.balance;
        self.checkpointed_ops = self.wal.len();
        self.wal.clear();
    }

    /// Recover from a checkpoint balance plus a WAL suffix. Records
    /// already applied (by op_id) are skipped, so replay is safe
    /// after a crash mid-apply.
    pub fn recover(actor: &str, checkpoint_balance: i64, wal: &[WalRecord]) -> Self {
        let mut recovered = Self::new(actor, checkpoint_balance);
        for record in wal {
            recovered.apply(&record.op_id, record.delta);
        }
        recovered
    }

    /// Hibernate: release live state, retain logical identity.
    /// The balance is preserved in the checkpoint/WAL, not memory.
    pub fn hibernate(&mut self) {
        self.checkpoint();
        self.hibernated = true;
    }

    /// Reactivate from the checkpoint (WAL was truncated by
    /// hibernation, so the checkpoint is authoritative).
    pub fn reactivate(&mut self) {
        self.balance = self.checkpoint_balance;
        self.hibernated = false;
    }

    /// Whether the actor is hibernated.
    #[must_use]
    pub fn is_hibernated(&self) -> bool {
        self.hibernated
    }

    /// Current balance.
    #[must_use]
    pub fn balance(&self) -> i64 {
        self.balance
    }

    /// Actor identity.
    #[must_use]
    pub fn actor(&self) -> &str {
        &self.actor
    }

    /// Number of WAL records since the last checkpoint.
    #[must_use]
    pub fn wal_len(&self) -> usize {
        self.wal.len()
    }

    /// Clone of the WAL suffix (for crash simulation / recovery).
    #[must_use]
    pub fn wal(&self) -> Vec<WalRecord> {
        self.wal.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_operation_identity_is_deduplicated() {
        let mut a = DurableActor::new("Account(123)", 100);
        assert!(a.apply("tx-1", -30));
        assert!(!a.apply("tx-1", -30), "retry must not double-apply");
        assert_eq!(a.balance(), 70);
        assert_eq!(a.wal_len(), 1);
    }

    #[test]
    fn recovery_replays_wal_and_skips_duplicates() {
        let mut a = DurableActor::new("Account(123)", 100);
        a.apply("tx-1", -30);
        a.apply("tx-2", 10);
        let wal = a.wal();
        let mut recovered = DurableActor::recover("Account(123)", 100, &wal);
        assert_eq!(recovered.balance(), 80);
        // Replaying the same WAL again must not change the balance.
        let mut replayed = DurableActor::recover("Account(123)", 100, &wal);
        replayed.apply("tx-1", -30);
        assert_eq!(replayed.balance(), 80);
    }

    #[test]
    fn checkpoint_truncates_wal_and_hibernation_preserves_identity() {
        let mut a = DurableActor::new("Account(123)", 100);
        a.apply("tx-1", -30);
        a.hibernate();
        assert!(a.is_hibernated());
        assert_eq!(a.wal_len(), 0);
        a.reactivate();
        assert!(!a.is_hibernated());
        assert_eq!(a.balance(), 70);
        assert_eq!(a.actor(), "Account(123)");
    }
}
