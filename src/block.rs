//! Blocks and proof of work.
//!
//! A block commits to its transactions through a transaction root, so mining only rehashes
//! the small header for each nonce instead of every transaction.

use crate::transaction::{Hash, Transaction};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fmt;

/// Number of hex characters shown when a hash is abbreviated.
pub const SHORT_HASH_LEN: usize = 16;

/// A block of transactions extending `previous_hash`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// Unix time, in seconds, at which the block was produced.
    pub timestamp: u64,
    /// Slot the block was produced in; always `timestamp / slot_secs`.
    pub slot: u64,
    /// Hash of the parent block, or empty for the genesis block.
    pub previous_hash: Hash,
    /// Proof-of-work nonce.
    pub nonce: u64,
    /// Transactions included in the block, oldest first.
    pub transactions: BTreeSet<Transaction>,
    /// Hash of the block header. See [`Block::calculate_hash`].
    pub hash: Hash,
}

impl Block {
    /// The deterministic genesis block every node starts from.
    pub fn genesis() -> Self {
        Self::new(Hash::new(), BTreeSet::new(), 0, 1)
    }

    /// Creates an unmined block. Its hash is valid but does not yet meet any difficulty.
    pub fn new(
        previous_hash: Hash,
        transactions: BTreeSet<Transaction>,
        timestamp: u64,
        slot_secs: u64,
    ) -> Self {
        let mut block = Self {
            timestamp,
            slot: timestamp / slot_secs.max(1),
            previous_hash,
            nonce: 0,
            transactions,
            hash: Hash::new(),
        };
        block.hash = block.calculate_hash();
        block
    }

    /// Whether this block has no parent.
    pub fn is_genesis(&self) -> bool {
        self.previous_hash.is_empty()
    }

    /// The first [`SHORT_HASH_LEN`] characters of the block hash.
    pub fn short_hash(&self) -> &str {
        short(&self.hash)
    }

    /// SHA-256 over the hashes of the block's transactions, in order.
    pub fn transaction_root(&self) -> Hash {
        let mut hasher = Sha256::new();
        for transaction in &self.transactions {
            hasher.update(transaction.hash().as_bytes());
        }
        hex::encode(hasher.finalize())
    }

    /// Recomputes the header hash from the block's current contents.
    pub fn calculate_hash(&self) -> Hash {
        self.header_hash(&self.transaction_root(), self.nonce)
    }

    fn header_hash(&self, transaction_root: &str, nonce: u64) -> Hash {
        let mut hasher = Sha256::new();
        hasher.update(self.timestamp.to_be_bytes());
        hasher.update(self.slot.to_be_bytes());
        hasher.update(self.previous_hash.as_bytes());
        hasher.update(transaction_root.as_bytes());
        hasher.update(nonce.to_be_bytes());
        hex::encode(hasher.finalize())
    }

    /// Whether the stored hash matches the block's contents.
    pub fn has_valid_hash(&self) -> bool {
        self.hash == self.calculate_hash()
    }

    /// Whether the slot field agrees with the timestamp.
    pub fn has_consistent_slot(&self, slot_secs: u64) -> bool {
        self.slot == self.timestamp / slot_secs.max(1)
    }

    /// Searches for a nonce whose header hash starts with `difficulty` hex zeros.
    ///
    /// Expected work is `16^difficulty` header hashes. This is CPU bound; async callers
    /// should run it on a blocking thread.
    pub fn mine(&mut self, difficulty: usize) {
        let transaction_root = self.transaction_root();
        let mut nonce = 0u64;
        loop {
            let hash = self.header_hash(&transaction_root, nonce);
            if meets_difficulty(&hash, difficulty) {
                self.nonce = nonce;
                self.hash = hash;
                return;
            }
            nonce = nonce.wrapping_add(1);
        }
    }

    /// Verifies proof of work: the stored hash is correct for the block's contents and
    /// starts with `difficulty` hex zeros.
    pub fn verify_proof_of_work(&self, difficulty: usize) -> bool {
        meets_difficulty(&self.hash, difficulty) && self.has_valid_hash()
    }

    /// A block with random contents and timestamp. Useful for tests and benchmarks.
    pub fn random<R: Rng + ?Sized>(rng: &mut R, slot_secs: u64) -> Self {
        let count = rng.gen_range(0..32);
        let transactions = (0..count).map(|_| Transaction::random(rng)).collect();
        let timestamp = rng.gen_range(0..u64::MAX / 2);
        let mut block = Self::new(Hash::new(), transactions, timestamp, slot_secs);
        block.nonce = rng.gen();
        block.hash = block.calculate_hash();
        block
    }

    /// Returns a copy of this block reparented onto `previous_hash`, with its hash updated.
    pub fn with_parent(mut self, previous_hash: impl Into<Hash>) -> Self {
        self.previous_hash = previous_hash.into();
        self.hash = self.calculate_hash();
        self
    }
}

impl fmt::Debug for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Block")
            .field("hash", &self.short_hash())
            .field("previous_hash", &short(&self.previous_hash))
            .field("slot", &self.slot)
            .field("nonce", &self.nonce)
            .field("transactions", &self.transactions.len())
            .finish()
    }
}

/// Whether `hash` starts with `difficulty` hex zeros.
pub fn meets_difficulty(hash: &str, difficulty: usize) -> bool {
    hash.len() >= difficulty && hash.bytes().take(difficulty).all(|b| b == b'0')
}

/// Abbreviates a hash for display.
pub fn short(hash: &str) -> &str {
    &hash[..hash.len().min(SHORT_HASH_LEN)]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOT_SECS: u64 = 12;

    #[test]
    fn mined_block_verifies() {
        let mut block = Block::new(
            "parent".into(),
            BTreeSet::new(),
            crate::unix_now(),
            SLOT_SECS,
        );
        block.mine(3);
        assert!(block.hash.starts_with("000"));
        assert!(block.has_valid_hash());
        assert!(block.has_consistent_slot(SLOT_SECS));
        assert!(block.verify_proof_of_work(3));
    }

    #[test]
    fn random_blocks_mine_and_verify() {
        let mut rng = rand::thread_rng();
        for _ in 0..16 {
            let mut block = Block::random(&mut rng, SLOT_SECS);
            block.mine(2);
            assert!(block.verify_proof_of_work(2));
            assert!(block.has_consistent_slot(SLOT_SECS));
        }
    }

    #[test]
    fn unmined_block_fails_proof_of_work() {
        // Pick a block whose hash happens not to start with zero.
        let mut rng = rand::thread_rng();
        let block = std::iter::repeat_with(|| Block::random(&mut rng, SLOT_SECS))
            .find(|b| !b.hash.starts_with('0'))
            .unwrap();
        assert!(!block.verify_proof_of_work(1));
        assert!(block.verify_proof_of_work(0));
    }

    #[test]
    fn tampering_invalidates_proof_of_work() {
        let mut rng = rand::thread_rng();
        let mut block = Block::random(&mut rng, SLOT_SECS);
        block.mine(2);

        let mut reparented = block.clone();
        reparented.previous_hash = "someone else".into();
        assert!(!reparented.verify_proof_of_work(2));

        let mut extra = block.clone();
        extra.transactions.insert(Transaction::random(&mut rng));
        assert!(!extra.verify_proof_of_work(2));
    }

    #[test]
    fn genesis_is_deterministic() {
        assert_eq!(Block::genesis(), Block::genesis());
        assert!(Block::genesis().is_genesis());
    }

    #[test]
    fn difficulty_prefix() {
        assert!(meets_difficulty("00ab", 2));
        assert!(!meets_difficulty("0a0b", 2));
        assert!(!meets_difficulty("0", 2));
        assert!(meets_difficulty("ab", 0));
    }
}
