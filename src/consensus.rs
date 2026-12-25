//! Consensus decision model for cluster metadata (Wave 2).
//!
//! Five voters, one leader per term. A leader may only commit an
//! entry once a majority has acknowledged it; a minority partition
//! can never commit, so it can never issue a second writer. Terms
//! are monotonic: a leader from a stale term is fenced, and its
//! entries are rejected even if they arrive late.
//!
//! This is the decision logic only. The transport, heartbeat loop,
//! and log persistence sit above it; the [`crate::ownership::Directory`]
//! applies committed ownership transfers.

use std::collections::BTreeMap;

/// Number of consensus voters (odd, so a majority is unambiguous).
pub const VOTER_COUNT: usize = 5;

/// A committed log entry: an ownership transfer decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub term: u64,
    pub index: u64,
    pub actor: String,
    pub owner: String,
}

/// A voter node.
#[derive(Debug, Clone)]
pub struct Voter {
    pub id: String,
    /// Highest term this voter has seen.
    pub term: u64,
    /// Log index of the last entry this voter has acknowledged.
    pub acked_index: u64,
    /// Whether this voter is reachable from the leader.
    pub reachable: bool,
}

/// The consensus cluster.
#[derive(Debug, Clone)]
pub struct Cluster {
    voters: BTreeMap<String, Voter>,
    leader: Option<String>,
    leader_term: u64,
    committed: Vec<Entry>,
}

impl Cluster {
    /// Create a cluster with `VOTER_COUNT` voters, no leader.
    #[must_use]
    pub fn new(voter_ids: Vec<String>) -> Self {
        assert_eq!(
            voter_ids.len(),
            VOTER_COUNT,
            "cluster needs exactly 5 voters"
        );
        Self {
            voters: voter_ids
                .into_iter()
                .map(|id| {
                    (
                        id.clone(),
                        Voter {
                            id,
                            term: 0,
                            acked_index: 0,
                            reachable: true,
                        },
                    )
                })
                .collect(),
            leader: None,
            leader_term: 0,
            committed: Vec::new(),
        }
    }

    /// Elect a leader, bumping the term. Returns the new term.
    /// A stale leader (lower term) is fenced by the term bump.
    pub fn elect(&mut self, leader: &str) -> u64 {
        self.leader_term = self.leader_term.saturating_add(1).max(1);
        self.leader = Some(leader.to_owned());
        if let Some(v) = self.voters.get_mut(leader) {
            v.term = self.leader_term;
        }
        self.leader_term
    }

    /// Propose an ownership transfer. Commits only if a majority of
    /// voters acknowledge it; returns the committed entry, or
    /// `None` when the proposal cannot commit (minority partition
    /// or stale leader term).
    pub fn propose(&mut self, actor: &str, owner: &str, term: u64) -> Option<Entry> {
        if self.leader.is_none() || term != self.leader_term {
            return None; // stale leader fenced
        }
        let index = self.committed.len() as u64 + 1;
        let acks = self
            .voters
            .values_mut()
            .filter(|v| v.reachable)
            .fold(0usize, |n, v| {
                v.term = v.term.max(term);
                v.acked_index = index;
                n + 1
            });
        if acks * 2 <= self.voters.len() {
            return None; // minority cannot commit
        }
        let entry = Entry {
            term,
            index,
            actor: actor.to_owned(),
            owner: owner.to_owned(),
        };
        self.committed.push(entry.clone());
        Some(entry)
    }

    /// Mark a voter unreachable (partition simulation).
    pub fn partition(&mut self, voter: &str) {
        if let Some(v) = self.voters.get_mut(voter) {
            v.reachable = false;
        }
    }

    /// Heal a partitioned voter.
    pub fn heal(&mut self, voter: &str) {
        if let Some(v) = self.voters.get_mut(voter) {
            v.reachable = true;
        }
    }

    /// Committed entries, in order.
    #[must_use]
    pub fn committed(&self) -> &[Entry] {
        &self.committed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cluster() -> Cluster {
        Cluster::new(vec![
            "v1".into(),
            "v2".into(),
            "v3".into(),
            "v4".into(),
            "v5".into(),
        ])
    }

    #[test]
    fn majority_commits_and_minority_cannot() {
        let mut c = cluster();
        let term = c.elect("v1");
        assert!(c.propose("Account(123)", "machine-32", term).is_some());
        // Partition the leader away from 3 voters: only 2 reachable.
        c.partition("v2");
        c.partition("v3");
        c.partition("v4");
        assert!(c.propose("Account(123)", "machine-17", term).is_none());
        assert_eq!(c.committed().len(), 1);
    }

    #[test]
    fn stale_leader_term_is_fenced() {
        let mut c = cluster();
        let old_term = c.elect("v1");
        let new_term = c.elect("v2");
        assert!(new_term > old_term);
        assert!(c.propose("Account(123)", "machine-17", old_term).is_none());
        assert!(c.propose("Account(123)", "machine-32", new_term).is_some());
    }

    #[test]
    fn no_leader_cannot_commit() {
        let mut c = cluster();
        assert!(c.propose("Account(123)", "machine-32", 1).is_none());
    }
}
