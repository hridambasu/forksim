//! Pending transaction pool.
//!
//! A transaction moves through three states:
//!
//! 1. **queued**: waiting to be proposed, oldest first;
//! 2. **in flight**: handed to the proposer and possibly inside a block being mined;
//! 3. **gone**: discarded because it expired or is already on the main chain.
//!
//! In-flight transactions are not forgotten when they are proposed. A proposal can lose the
//! race to another node's block, so the node periodically calls
//! [`Mempool::requeue_stale`] to give transactions that have been in flight for too long
//! another chance. Transactions that did make it on chain are filtered out the next time
//! they are popped.

use crate::transaction::Transaction;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// A FIFO transaction pool with an in-flight set.
#[derive(Debug, Clone, Default)]
pub struct Mempool {
    queue: VecDeque<Transaction>,
    queued: HashSet<Transaction>,
    /// In-flight transactions, oldest first, with the time they were popped.
    in_flight: BTreeMap<Transaction, Instant>,
}

impl Mempool {
    /// An empty pool.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a transaction to the back of the queue. Returns `false` if it is already queued
    /// or in flight.
    pub fn push(&mut self, transaction: Transaction) -> bool {
        if self.in_flight.contains_key(&transaction) || !self.queued.insert(transaction.clone()) {
            return false;
        }
        self.queue.push_back(transaction);
        true
    }

    /// Takes the oldest queued transaction and marks it in flight.
    pub fn pop(&mut self) -> Option<Transaction> {
        let transaction = self.queue.pop_front()?;
        self.queued.remove(&transaction);
        self.in_flight.insert(transaction.clone(), Instant::now());
        Some(transaction)
    }

    /// Takes up to `max` queued transactions, oldest first, marking them in flight.
    pub fn pop_batch(&mut self, max: usize) -> Vec<Transaction> {
        std::iter::from_fn(|| self.pop()).take(max).collect()
    }

    /// Forgets an in-flight transaction for good. Returns `false` if it was not in flight.
    pub fn discard(&mut self, transaction: &Transaction) -> bool {
        self.in_flight.remove(transaction).is_some()
    }

    /// Returns every in-flight transaction to the front of the queue, oldest first.
    /// Returns how many were requeued.
    pub fn requeue_in_flight(&mut self) -> usize {
        self.requeue_stale(Duration::ZERO)
    }

    /// Returns transactions that have been in flight for at least `max_age` to the front of
    /// the queue, oldest first. Returns how many were requeued.
    pub fn requeue_stale(&mut self, max_age: Duration) -> usize {
        let now = Instant::now();
        let stale: Vec<Transaction> = self
            .in_flight
            .iter()
            .filter(|(_, popped)| now.duration_since(**popped) >= max_age)
            .map(|(transaction, _)| transaction.clone())
            .collect();
        // `stale` is oldest first; pushing in reverse keeps that order at the front.
        for transaction in stale.iter().rev() {
            self.in_flight.remove(transaction);
            if self.queued.insert(transaction.clone()) {
                self.queue.push_front(transaction.clone());
            }
        }
        stale.len()
    }

    /// Whether the transaction is queued or in flight.
    pub fn contains(&self, transaction: &Transaction) -> bool {
        self.queued.contains(transaction) || self.in_flight.contains_key(transaction)
    }

    /// Number of queued transactions.
    pub fn queued_len(&self) -> usize {
        self.queue.len()
    }

    /// Number of in-flight transactions.
    pub fn in_flight_len(&self) -> usize {
        self.in_flight.len()
    }

    /// Total number of transactions tracked.
    pub fn len(&self) -> usize {
        self.queued_len() + self.in_flight_len()
    }

    /// Whether the pool tracks no transactions.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transactions(count: u64) -> Vec<Transaction> {
        let mut rng = rand::thread_rng();
        (0..count)
            .map(|i| Transaction::random_at(&mut rng, 1_000 + i))
            .collect()
    }

    #[test]
    fn pops_oldest_first() {
        let txs = transactions(3);
        let mut pool = Mempool::new();
        for tx in &txs {
            assert!(pool.push(tx.clone()));
        }
        assert_eq!(pool.pop_batch(10), txs);
        assert_eq!(pool.queued_len(), 0);
        assert_eq!(pool.in_flight_len(), 3);
    }

    #[test]
    fn rejects_duplicates() {
        let tx = transactions(1).remove(0);
        let mut pool = Mempool::new();
        assert!(pool.push(tx.clone()));
        assert!(!pool.push(tx.clone()));
        pool.pop();
        assert!(
            !pool.push(tx.clone()),
            "in-flight transactions are not re-added"
        );
        assert!(pool.contains(&tx));
    }

    #[test]
    fn requeue_restores_order_ahead_of_newer_transactions() {
        let txs = transactions(4);
        let mut pool = Mempool::new();
        pool.push(txs[0].clone());
        pool.push(txs[1].clone());
        pool.pop_batch(2);
        pool.push(txs[2].clone());
        pool.push(txs[3].clone());

        assert_eq!(pool.requeue_in_flight(), 2);
        assert_eq!(pool.in_flight_len(), 0);
        assert_eq!(pool.pop_batch(4), txs);
    }

    #[test]
    fn requeue_stale_leaves_recent_transactions_in_flight() {
        let txs = transactions(2);
        let mut pool = Mempool::new();
        pool.push(txs[0].clone());
        pool.pop();
        std::thread::sleep(Duration::from_millis(30));
        pool.push(txs[1].clone());
        pool.pop();

        assert_eq!(pool.requeue_stale(Duration::from_millis(20)), 1);
        assert_eq!(pool.queued_len(), 1);
        assert_eq!(pool.in_flight_len(), 1);
        assert_eq!(pool.pop(), Some(txs[0].clone()));
    }

    #[test]
    fn discarded_transactions_are_not_requeued() {
        let txs = transactions(2);
        let mut pool = Mempool::new();
        for tx in &txs {
            pool.push(tx.clone());
        }
        pool.pop_batch(2);
        assert!(pool.discard(&txs[0]));
        assert!(!pool.discard(&txs[0]));
        assert_eq!(pool.requeue_in_flight(), 1);
        assert_eq!(pool.pop(), Some(txs[1].clone()));
        assert!(pool.pop().is_none());
    }
}
