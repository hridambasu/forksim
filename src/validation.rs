//! Stateless checks applied to every block received from the network.

use crate::block::Block;
use crate::params::ChainParams;
use std::fmt;

/// Why a block was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// Only the locally constructed genesis block may lack a parent.
    UnexpectedGenesis,
    /// The block holds more transactions than `block_size` allows.
    Oversized,
    /// The slot field does not match the timestamp.
    SlotMismatch,
    /// The timestamp is more than one slot ahead of the local clock.
    FromTheFuture,
    /// The hash is wrong for the block's contents or does not meet the difficulty.
    InsufficientWork,
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self {
            Self::UnexpectedGenesis => "block has no parent",
            Self::Oversized => "block exceeds the maximum size",
            Self::SlotMismatch => "slot does not match timestamp",
            Self::FromTheFuture => "timestamp is too far in the future",
            Self::InsufficientWork => "proof of work is invalid",
        };
        f.write_str(reason)
    }
}

/// Validates a block against the chain parameters at local time `now`.
///
/// Checks run cheapest first; proof of work, which rehashes every transaction, runs last.
pub fn validate(block: &Block, params: &ChainParams, now: u64) -> Result<(), Rejection> {
    if block.is_genesis() {
        return Err(Rejection::UnexpectedGenesis);
    }
    if block.transactions.len() > params.block_size {
        return Err(Rejection::Oversized);
    }
    if !block.has_consistent_slot(params.slot_secs) {
        return Err(Rejection::SlotMismatch);
    }
    if block.timestamp > now + params.slot_secs {
        return Err(Rejection::FromTheFuture);
    }
    if !block.verify_proof_of_work(params.difficulty) {
        return Err(Rejection::InsufficientWork);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::Transaction;
    use std::collections::BTreeSet;

    fn mined(params: &ChainParams, timestamp: u64, transactions: BTreeSet<Transaction>) -> Block {
        let mut block = Block::new("parent".into(), transactions, timestamp, params.slot_secs);
        block.mine(params.difficulty);
        block
    }

    #[test]
    fn accepts_a_well_formed_block() {
        let params = ChainParams::fast();
        let now = crate::unix_now();
        assert_eq!(
            validate(&mined(&params, now, BTreeSet::new()), &params, now),
            Ok(())
        );
    }

    #[test]
    fn rejects_malformed_blocks() {
        let params = ChainParams::fast();
        let now = crate::unix_now();
        let good = mined(&params, now, BTreeSet::new());

        assert_eq!(
            validate(&Block::genesis(), &params, now),
            Err(Rejection::UnexpectedGenesis)
        );

        let mut wrong_slot = good.clone();
        wrong_slot.slot += 1;
        assert_eq!(
            validate(&wrong_slot, &params, now),
            Err(Rejection::SlotMismatch)
        );

        let future = mined(&params, now + 10 * params.slot_secs, BTreeSet::new());
        assert_eq!(
            validate(&future, &params, now),
            Err(Rejection::FromTheFuture)
        );

        let mut forged = good.clone();
        forged.nonce += 1;
        assert_eq!(
            validate(&forged, &params, now),
            Err(Rejection::InsufficientWork)
        );

        let small = ChainParams {
            block_size: 1,
            ..params.clone()
        };
        let mut rng = rand::thread_rng();
        let txs = (0..2).map(|_| Transaction::random_now(&mut rng)).collect();
        assert_eq!(
            validate(&mined(&small, now, txs), &small, now),
            Err(Rejection::Oversized)
        );
    }
}
