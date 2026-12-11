//! A node's view of the block tree.
//!
//! [`Blockchain`] stores every block it has seen as a tree rooted at genesis, keeps blocks
//! whose parent is still unknown in an orphan pool, and applies the longest-chain fork
//! choice incrementally as blocks arrive.
//!
//! # Fork choice
//!
//! The tip is the block with the greatest height. Ties are broken by the lexicographically
//! smallest hash, which every node evaluates identically, so nodes that have seen the
//! same blocks always agree on the tip regardless of the order the blocks arrived in.

use crate::block::Block;
use crate::transaction::{Hash, Transaction};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Upper bound on blocks held in the orphan pool.
pub const MAX_ORPHANS: usize = 1_024;

/// Outcome of [`Blockchain::insert`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Insertion {
    /// The block was attached to the tree, along with `connected_orphans` blocks that were
    /// waiting for it.
    Added { connected_orphans: usize },
    /// The block was already known.
    Duplicate,
    /// The parent is unknown; the block was parked until `missing_parent` arrives.
    Orphan { missing_parent: Hash },
}

#[derive(Debug, Clone)]
struct Entry {
    block: Block,
    height: u64,
    children: BTreeSet<Hash>,
}

/// A block tree with incremental fork choice, orphan handling and fork pruning.
#[derive(Debug, Clone, Default)]
pub struct Blockchain {
    blocks: HashMap<Hash, Entry>,
    leaves: BTreeSet<Hash>,
    root: Option<Hash>,
    tip: Option<Hash>,
    /// Orphans keyed by the parent hash they are waiting for.
    orphans: HashMap<Hash, Vec<Block>>,
    orphan_count: usize,
}

impl Blockchain {
    /// An empty chain. The first block inserted becomes the root.
    pub fn new() -> Self {
        Self::default()
    }

    /// A chain containing only [`Block::genesis`].
    pub fn with_genesis() -> Self {
        let mut chain = Self::new();
        chain.insert(Block::genesis());
        chain
    }

    /// Inserts a block, assuming it has already been validated.
    ///
    /// The first block inserted into an empty chain becomes the root regardless of its
    /// parent. Inserting a block whose parent is unknown parks it in the orphan pool; it is
    /// attached automatically once the parent arrives.
    pub fn insert(&mut self, block: Block) -> Insertion {
        if self.blocks.contains_key(&block.hash) || self.is_orphan(&block) {
            return Insertion::Duplicate;
        }

        let height = if self.root.is_none() {
            self.root = Some(block.hash.clone());
            0
        } else {
            match self.blocks.get(&block.previous_hash) {
                Some(parent) => parent.height + 1,
                None => {
                    let missing_parent = block.previous_hash.clone();
                    self.park_orphan(block);
                    return Insertion::Orphan { missing_parent };
                }
            }
        };

        let hash = block.hash.clone();
        self.attach(block, height);
        let connected_orphans = self.connect_orphans(hash);
        Insertion::Added { connected_orphans }
    }

    fn attach(&mut self, block: Block, height: u64) {
        let hash = block.hash.clone();
        if let Some(parent) = self.blocks.get_mut(&block.previous_hash) {
            parent.children.insert(hash.clone());
            self.leaves.remove(&block.previous_hash);
        }
        self.leaves.insert(hash.clone());

        let replaces_tip = match self.tip.as_ref().and_then(|tip| self.blocks.get(tip)) {
            None => true,
            Some(tip) => is_preferred((height, &hash), (tip.height, &tip.block.hash)),
        };
        if replaces_tip {
            self.tip = Some(hash.clone());
        }

        self.blocks.insert(
            hash,
            Entry {
                block,
                height,
                children: BTreeSet::new(),
            },
        );
    }

    /// Attaches every orphan that descends from `hash`, returning how many were attached.
    fn connect_orphans(&mut self, hash: Hash) -> usize {
        let mut connected = 0;
        let mut ready = vec![hash];
        while let Some(parent_hash) = ready.pop() {
            let Some(children) = self.orphans.remove(&parent_hash) else {
                continue;
            };
            self.orphan_count -= children.len();
            let parent_height = self.blocks[&parent_hash].height;
            for child in children {
                if self.blocks.contains_key(&child.hash) {
                    continue;
                }
                ready.push(child.hash.clone());
                self.attach(child, parent_height + 1);
                connected += 1;
            }
        }
        connected
    }

    fn is_orphan(&self, block: &Block) -> bool {
        self.orphans
            .get(&block.previous_hash)
            .is_some_and(|siblings| siblings.iter().any(|b| b.hash == block.hash))
    }

    fn park_orphan(&mut self, block: Block) {
        if self.orphan_count >= MAX_ORPHANS {
            // Evict the bucket holding the oldest orphan.
            let oldest = self
                .orphans
                .iter()
                .min_by_key(|(_, blocks)| blocks.iter().map(|b| b.slot).min())
                .map(|(parent, _)| parent.clone());
            if let Some(parent) = oldest {
                if let Some(evicted) = self.orphans.remove(&parent) {
                    self.orphan_count -= evicted.len();
                }
            }
        }
        self.orphans
            .entry(block.previous_hash.clone())
            .or_default()
            .push(block);
        self.orphan_count += 1;
    }

    /// Number of blocks attached to the tree.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether the chain holds no blocks.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Number of blocks waiting for a missing parent.
    pub fn orphan_count(&self) -> usize {
        self.orphan_count
    }

    /// Whether a block is attached to the tree.
    pub fn contains(&self, hash: &str) -> bool {
        self.blocks.contains_key(hash)
    }

    /// Looks up an attached block.
    pub fn get(&self, hash: &str) -> Option<&Block> {
        self.blocks.get(hash).map(|entry| &entry.block)
    }

    /// Height of an attached block, with the root at height zero.
    pub fn height_of(&self, hash: &str) -> Option<u64> {
        self.blocks.get(hash).map(|entry| entry.height)
    }

    /// Hashes of an attached block's children.
    pub fn children_of(&self, hash: &str) -> impl Iterator<Item = &Hash> {
        self.blocks
            .get(hash)
            .into_iter()
            .flat_map(|entry| entry.children.iter())
    }

    /// The root (genesis) block.
    pub fn genesis(&self) -> Option<&Block> {
        self.root.as_deref().and_then(|hash| self.get(hash))
    }

    /// The tip selected by the fork-choice rule.
    pub fn tip(&self) -> Option<&Block> {
        self.tip.as_deref().and_then(|hash| self.get(hash))
    }

    /// Height of the tip, or zero for an empty chain.
    pub fn height(&self) -> u64 {
        self.tip
            .as_deref()
            .and_then(|hash| self.height_of(hash))
            .unwrap_or(0)
    }

    /// Blocks with no children, in hash order.
    pub fn leaves(&self) -> impl Iterator<Item = &Block> {
        self.leaves.iter().filter_map(|hash| self.get(hash))
    }

    /// Number of blocks with no children.
    pub fn leaf_count(&self) -> usize {
        self.leaves.len()
    }

    /// Whether every fork has been pruned, leaving a single branch.
    pub fn is_resolved(&self) -> bool {
        self.leaves.len() == 1
    }

    /// Iterates from the tip back to genesis.
    pub fn ancestors_of_tip(&self) -> impl Iterator<Item = &Block> {
        let mut next = self.tip();
        std::iter::from_fn(move || {
            let current = next?;
            next = self.get(&current.previous_hash);
            Some(current)
        })
    }

    /// The main chain, ordered from genesis to tip.
    pub fn main_chain(&self) -> Vec<&Block> {
        let mut chain: Vec<&Block> = self.ancestors_of_tip().collect();
        chain.reverse();
        chain
    }

    /// Hashes of the main chain, ordered from genesis to tip.
    pub fn main_chain_hashes(&self) -> Vec<Hash> {
        self.main_chain()
            .into_iter()
            .map(|block| block.hash.clone())
            .collect()
    }

    /// Whether `transaction` is included in a main-chain block at or after `floor_slot`.
    pub fn contains_transaction(&self, transaction: &Transaction, floor_slot: u64) -> bool {
        self.ancestors_of_tip()
            .take_while(|block| block.slot >= floor_slot)
            .any(|block| block.transactions.contains(transaction))
    }

    /// The longest prefix of the main chain, starting at genesis, that has no competing
    /// branch.
    pub fn trunk(&self) -> Vec<&Block> {
        let mut trunk = Vec::new();
        let mut current = self.root.as_deref().and_then(|hash| self.blocks.get(hash));
        while let Some(entry) = current {
            trunk.push(&entry.block);
            if entry.children.len() != 1 {
                break;
            }
            current = entry
                .children
                .first()
                .and_then(|child| self.blocks.get(child));
        }
        trunk
    }

    /// Whether the trunk covers all but a logarithmic tail of the main chain:
    /// `trunk >= main - 2 * floor(log2(main))`.
    pub fn is_trunk_tall(&self) -> bool {
        let main = self.height() as usize + 1;
        let allowance = 2 * main.ilog2() as usize;
        self.trunk().len() >= main.saturating_sub(allowance)
    }

    /// Discards every branch that forks off the main chain at or below the finalized height
    /// `tip_height - finality_depth`, along with orphans older than the finalized block.
    ///
    /// Branches that fork above the finalized height are kept, since they may still overtake
    /// the current tip. Returns the number of blocks removed.
    pub fn prune(&mut self, finality_depth: u64) -> usize {
        let tip_height = self.height();
        let Some(finalized_height) = tip_height.checked_sub(finality_depth) else {
            return 0;
        };

        let main_chain = self.main_chain_hashes();
        let on_main_chain: HashSet<&Hash> = main_chain.iter().collect();
        let anchor = &main_chain[finalized_height as usize];
        let anchor_slot = self.blocks[anchor].block.slot;

        let stale: Vec<Hash> = self
            .blocks
            .iter()
            .filter(|(hash, entry)| {
                if on_main_chain.contains(hash) {
                    return false;
                }
                if entry.height <= finalized_height {
                    return true;
                }
                // Keep blocks that descend from the finalized anchor.
                let mut cursor = &entry.block.previous_hash;
                for _ in 0..(entry.height - finalized_height - 1) {
                    match self.blocks.get(cursor) {
                        Some(parent) => cursor = &parent.block.previous_hash,
                        None => return true,
                    }
                }
                cursor != anchor
            })
            .map(|(hash, _)| hash.clone())
            .collect();

        for hash in &stale {
            self.blocks.remove(hash);
            self.leaves.remove(hash);
        }
        let removed: HashSet<&Hash> = stale.iter().collect();
        for (hash, entry) in self.blocks.iter_mut() {
            entry.children.retain(|child| !removed.contains(child));
            if entry.children.is_empty() {
                self.leaves.insert(hash.clone());
            }
        }

        let before = self.orphan_count;
        self.orphans.retain(|_, blocks| {
            blocks.retain(|block| block.slot > anchor_slot);
            !blocks.is_empty()
        });
        self.orphan_count = self.orphans.values().map(Vec::len).sum();

        stale.len() + (before - self.orphan_count)
    }
}

/// Fork-choice ordering: higher blocks win, and equal heights go to the smaller hash.
fn is_preferred(candidate: (u64, &Hash), current: (u64, &Hash)) -> bool {
    candidate.0 > current.0 || (candidate.0 == current.0 && candidate.1 < current.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::seq::SliceRandom;
    use rand::{Rng, SeedableRng};

    const SLOT_SECS: u64 = 8;

    fn child(rng: &mut impl Rng, parent: &Block) -> Block {
        Block::random(rng, SLOT_SECS).with_parent(parent.hash.clone())
    }

    /// Builds a random binary tree of forks below `parent`, returning the length of the
    /// longest branch and appending every block created to `out`.
    fn grow_forks(rng: &mut StdRng, parent: &Block, depth: usize, out: &mut Vec<Block>) -> usize {
        if depth == 0 {
            return 0;
        }
        let block = child(rng, parent);
        out.push(block.clone());
        let mut longest = 0;
        for _ in 0..2 {
            if rng.gen_bool(0.7) {
                longest = longest.max(grow_forks(rng, &block, depth - 1, out));
            }
        }
        1 + longest
    }

    /// A random tree: genesis, a short trunk, then a fan of forks.
    fn random_tree(seed: u64) -> (Vec<Block>, usize) {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut blocks = vec![Block::genesis()];
        let trunk = rng.gen_range(1..4);
        for _ in 0..trunk {
            let next = child(&mut rng, blocks.last().unwrap());
            blocks.push(next);
        }
        let trunk_tip = blocks.last().unwrap().clone();
        let fork_length = grow_forks(&mut rng, &trunk_tip, 6, &mut blocks);
        (blocks, 1 + trunk + fork_length)
    }

    fn assert_is_path(chain: &[&Block]) {
        assert!(chain[0].is_genesis());
        for pair in chain.windows(2) {
            assert_eq!(pair[1].previous_hash, pair[0].hash);
        }
    }

    #[test]
    fn first_block_becomes_root() {
        let mut chain = Blockchain::new();
        let block = Block::random(&mut rand::thread_rng(), SLOT_SECS);
        assert_eq!(
            chain.insert(block.clone()),
            Insertion::Added {
                connected_orphans: 0
            }
        );
        assert_eq!(chain.len(), 1);
        assert_eq!(chain.leaf_count(), 1);
        assert_eq!(chain.tip(), Some(&block));
        assert_eq!(chain.insert(block), Insertion::Duplicate);
    }

    #[test]
    fn tip_follows_extensions() {
        let mut rng = rand::thread_rng();
        let mut chain = Blockchain::new();
        assert!(chain.tip().is_none());

        let first = Block::random(&mut rng, SLOT_SECS);
        chain.insert(first.clone());
        let second = child(&mut rng, &first);
        chain.insert(second.clone());
        assert_eq!(chain.tip(), Some(&second));
        assert_eq!(chain.height(), 1);
    }

    #[test]
    fn longest_chain_wins() {
        for seed in 0..32 {
            let (blocks, longest) = random_tree(seed);
            let mut chain = Blockchain::new();
            for block in &blocks {
                chain.insert(block.clone());
            }
            let main = chain.main_chain();
            assert_eq!(main.len(), longest, "seed {seed}");
            assert_is_path(&main);
            assert_eq!(chain.tip().unwrap().hash, main.last().unwrap().hash);
        }
    }

    #[test]
    fn fork_choice_is_independent_of_arrival_order() {
        for seed in 0..32 {
            let (blocks, _) = random_tree(seed);
            let mut in_order = Blockchain::new();
            for block in &blocks {
                in_order.insert(block.clone());
            }

            // Genesis first so it is the root, everything else shuffled.
            let mut rng = StdRng::seed_from_u64(seed + 1_000);
            let mut shuffled = blocks[1..].to_vec();
            shuffled.shuffle(&mut rng);
            let mut out_of_order = Blockchain::new();
            out_of_order.insert(blocks[0].clone());
            for block in shuffled {
                out_of_order.insert(block);
            }

            assert_eq!(out_of_order.orphan_count(), 0, "seed {seed}");
            assert_eq!(out_of_order.len(), in_order.len());
            assert_eq!(
                out_of_order.main_chain_hashes(),
                in_order.main_chain_hashes()
            );
        }
    }

    #[test]
    fn equal_height_tie_goes_to_smaller_hash() {
        let mut rng = rand::thread_rng();
        let genesis = Block::genesis();
        let a = child(&mut rng, &genesis);
        let b = child(&mut rng, &genesis);
        let expected = if a.hash < b.hash { &a } else { &b };

        for order in [[&a, &b], [&b, &a]] {
            let mut chain = Blockchain::with_genesis();
            for block in order {
                chain.insert(block.clone());
            }
            assert_eq!(chain.tip(), Some(expected));
        }
    }

    #[test]
    fn orphans_connect_when_parent_arrives() {
        let mut rng = rand::thread_rng();
        let genesis = Block::genesis();
        let a = child(&mut rng, &genesis);
        let b = child(&mut rng, &a);
        let c = child(&mut rng, &b);

        let mut chain = Blockchain::with_genesis();
        assert_eq!(
            chain.insert(c.clone()),
            Insertion::Orphan {
                missing_parent: b.hash.clone()
            }
        );
        assert_eq!(chain.insert(c.clone()), Insertion::Duplicate);
        assert!(matches!(chain.insert(b.clone()), Insertion::Orphan { .. }));
        assert_eq!(chain.orphan_count(), 2);

        assert_eq!(
            chain.insert(a),
            Insertion::Added {
                connected_orphans: 2
            }
        );
        assert_eq!(chain.orphan_count(), 0);
        assert_eq!(chain.tip(), Some(&c));
        assert_eq!(chain.height(), 3);
    }

    #[test]
    fn prune_removes_only_finalized_forks() {
        let mut rng = rand::thread_rng();
        let mut chain = Blockchain::with_genesis();
        let genesis = chain.genesis().unwrap().clone();

        // Main chain of 10 blocks.
        let mut main = vec![genesis.clone()];
        for _ in 0..10 {
            let next = child(&mut rng, main.last().unwrap());
            chain.insert(next.clone());
            main.push(next);
        }
        // A stale fork off height 2 and a recent fork off height 8.
        let old_fork = child(&mut rng, &main[2]);
        let recent_fork = child(&mut rng, &main[8]);
        chain.insert(old_fork.clone());
        chain.insert(recent_fork.clone());
        assert_eq!(chain.leaf_count(), 3);

        let removed = chain.prune(3);
        assert_eq!(removed, 1);
        assert!(!chain.contains(&old_fork.hash));
        assert!(chain.contains(&recent_fork.hash));
        assert_eq!(chain.leaf_count(), 2);
        assert_eq!(chain.tip(), main.last());

        // A deeper pruning pass resolves the chain completely.
        chain.prune(0);
        assert!(chain.is_resolved());
        assert_eq!(chain.len(), main.len());
        assert_eq!(chain.trunk().len(), main.len());
        assert!(chain.is_trunk_tall());
    }

    #[test]
    fn prune_on_short_chain_is_a_no_op() {
        let mut chain = Blockchain::with_genesis();
        assert_eq!(chain.prune(3), 0);
        assert_eq!(chain.len(), 1);
    }

    #[test]
    fn contains_transaction_respects_lookback_window() {
        let mut rng = rand::thread_rng();
        let mut chain = Blockchain::with_genesis();
        let transaction = Transaction::random(&mut rng);

        let mut block = Block::new(
            chain.tip().unwrap().hash.clone(),
            [transaction.clone()].into(),
            1_000,
            SLOT_SECS,
        );
        block.mine(1);
        let slot = block.slot;
        chain.insert(block);

        assert!(chain.contains_transaction(&transaction, slot));
        assert!(chain.contains_transaction(&transaction, 0));
        assert!(!chain.contains_transaction(&transaction, slot + 1));
        assert!(!chain.contains_transaction(&Transaction::random(&mut rng), 0));
    }

    #[test]
    fn transactions_on_stale_forks_do_not_count() {
        let mut rng = rand::thread_rng();
        let genesis = Block::genesis();
        let transaction = Transaction::random(&mut rng);
        // Two competing blocks at height one; hashes are forced so the outcome is known.
        let mut stale = Block::new(
            genesis.hash.clone(),
            [transaction.clone()].into(),
            100,
            SLOT_SECS,
        );
        stale.hash = "f".repeat(64);
        let mut winner = child(&mut rng, &genesis);
        winner.hash = "0".repeat(64);

        let mut chain = Blockchain::with_genesis();
        chain.insert(stale);
        chain.insert(winner);
        assert!(!chain.contains_transaction(&transaction, 0));
    }
}
