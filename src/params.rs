//! Chain parameters shared by every node.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Consensus and node-tuning parameters.
///
/// Time is divided into slots of `slot_secs` seconds. Slots drive the lookback window used
/// to detect already-included transactions, the fork-resolution cadence and the
/// miner's proposal timeout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainParams {
    /// Length of a slot in seconds.
    pub slot_secs: u64,
    /// Proof-of-work difficulty, as a number of leading hex zeros in the block hash.
    pub difficulty: usize,
    /// Target mean time between blocks across the whole network, in milliseconds.
    ///
    /// Difficulty is kept low so that simulations run on a laptop, so block discovery is
    /// modelled separately: each node finds blocks as a Poisson process whose rate is its
    /// share of the network's hash power divided by this interval.
    pub block_interval_ms: u64,
    /// Maximum number of transactions in a block.
    pub block_size: usize,
    /// How many slots back the main chain is searched for an already-included transaction.
    pub query_slots: u64,
    /// Seconds after which a transaction expires and may no longer be included.
    ///
    /// Must not exceed the lookback window (`query_slots * slot_secs`), otherwise a
    /// transaction could age out of the duplicate check while still being includable.
    pub transaction_expiry_secs: u64,
    /// How often, in slots, each node prunes stale forks.
    pub fork_resolution_slots: u64,
    /// Blocks at least this far below the tip are treated as final when pruning.
    pub finality_depth: u64,
    /// Longest time, in milliseconds, a proposer spends filling a block.
    pub max_proposer_ms: u64,
    /// How long, in milliseconds, a proposer waits after finding the mempool empty.
    pub proposer_idle_ms: u64,
    /// Seconds a transaction stays in flight before it is returned to the mempool queue.
    pub mempool_reentry_secs: u64,
}

impl Default for ChainParams {
    /// Parameters tuned for running several nodes on one machine.
    fn default() -> Self {
        Self::fast()
    }
}

impl ChainParams {
    /// Two-second slots and a trivial difficulty, suitable for local simulations.
    pub fn fast() -> Self {
        Self {
            slot_secs: 2,
            difficulty: 2,
            block_interval_ms: 1_000,
            block_size: 128,
            query_slots: 4,
            transaction_expiry_secs: 8,
            fork_resolution_slots: 2,
            finality_depth: 3,
            max_proposer_ms: 500,
            proposer_idle_ms: 50,
            mempool_reentry_secs: 2,
        }
    }

    /// Slower, heavier parameters closer to a production proof-of-work chain.
    pub fn conservative() -> Self {
        Self {
            slot_secs: 8,
            difficulty: 4,
            block_interval_ms: 8_000,
            block_size: 1_024,
            query_slots: 8,
            transaction_expiry_secs: 64,
            fork_resolution_slots: 2,
            finality_depth: 6,
            max_proposer_ms: 2_000,
            proposer_idle_ms: 100,
            mempool_reentry_secs: 4,
        }
    }

    /// Checks that the parameters are internally consistent.
    pub fn validate(&self) -> Result<()> {
        let fail = |msg: String| Err(Error::InvalidParams(msg));
        if self.slot_secs == 0 {
            return fail("slot_secs must be at least 1".into());
        }
        if self.difficulty > 64 {
            return fail(format!(
                "difficulty {} exceeds the 64 hex digits of a SHA-256 hash",
                self.difficulty
            ));
        }
        if self.block_interval_ms == 0 {
            return fail("block_interval_ms must be at least 1".into());
        }
        if self.block_size == 0 {
            return fail("block_size must be at least 1".into());
        }
        if self.fork_resolution_slots == 0 || self.mempool_reentry_secs == 0 {
            return fail(
                "fork_resolution_slots and mempool_reentry_secs must be at least 1".into(),
            );
        }
        if self.transaction_expiry_secs > self.query_window_secs() {
            return fail(format!(
                "transaction_expiry_secs ({}) exceeds the inclusion lookback window of {}s; \
                 expired transactions could be included twice",
                self.transaction_expiry_secs,
                self.query_window_secs()
            ));
        }
        Ok(())
    }

    /// Slot containing the Unix time `secs`.
    pub fn slot_of(&self, secs: u64) -> u64 {
        secs / self.slot_secs
    }

    /// Start time of the slot containing `secs`.
    pub fn slot_start(&self, secs: u64) -> u64 {
        self.slot_of(secs) * self.slot_secs
    }

    /// Length of the inclusion lookback window, in seconds.
    pub fn query_window_secs(&self) -> u64 {
        self.query_slots * self.slot_secs
    }

    /// Oldest slot searched when checking whether a transaction is already on chain.
    pub fn query_floor_slot(&self, now: u64) -> u64 {
        self.slot_of(now).saturating_sub(self.query_slots)
    }

    /// Whether a transaction created at `transaction_ts` has expired at time `now`.
    pub fn is_expired(&self, transaction_ts: u64, now: u64) -> bool {
        now.saturating_sub(transaction_ts) > self.transaction_expiry_secs
    }

    /// Network-wide target time between blocks.
    pub fn block_interval(&self) -> Duration {
        Duration::from_millis(self.block_interval_ms)
    }

    /// Duration of one slot.
    pub fn slot_duration(&self) -> Duration {
        Duration::from_secs(self.slot_secs)
    }

    /// Interval between fork-resolution passes.
    pub fn fork_resolution_interval(&self) -> Duration {
        Duration::from_secs(self.slot_secs * self.fork_resolution_slots)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_valid() {
        ChainParams::fast().validate().unwrap();
        ChainParams::conservative().validate().unwrap();
    }

    #[test]
    fn rejects_expiry_longer_than_lookback() {
        let params = ChainParams {
            transaction_expiry_secs: 100,
            ..ChainParams::fast()
        };
        assert!(params.validate().is_err());
    }

    #[test]
    fn slot_arithmetic() {
        let params = ChainParams::fast();
        assert_eq!(params.slot_of(11), 5);
        assert_eq!(params.slot_start(11), 10);
        assert_eq!(params.query_floor_slot(11), 1);
        assert_eq!(params.query_floor_slot(3), 0);
    }

    #[test]
    fn expiry_never_underflows() {
        let params = ChainParams::fast();
        // A transaction stamped after `now` (clock skew) is not expired.
        assert!(!params.is_expired(100, 90));
        assert!(!params.is_expired(100, 108));
        assert!(params.is_expired(100, 109));
    }
}
