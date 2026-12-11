//! Full nodes.
//!
//! A full node is decomposed into roles, each a trait with a provided `run_*` loop:
//!
//! | Role                | Consumes            | Produces                      |
//! |---------------------|---------------------|-------------------------------|
//! | [`Proposer`]        | mempool             | proposals (unmined blocks)    |
//! | [`Miner`]           | proposals           | mined blocks on the local tip |
//! | [`Verifier`]        | mined blocks        | updates to the local chain    |
//! | [`Synchronizer`]    | block requests      | block responses, missing parents |
//! | [`MempoolService`]  | client transactions | the mempool                   |
//! | [`ForkResolver`]    | the local chain     | a pruned chain                |
//!
//! [`FullNode::run`] drives every loop concurrently. [`Node`] implements all of the roles on
//! top of the channel-based [`Ports`] from the [`network`](crate::network) module.

use crate::block::Block;
use crate::chain::{Blockchain, Insertion};
use crate::error::Result;
use crate::mempool::Mempool;
use crate::network::{topic, Ports};
use crate::params::ChainParams;
use crate::transaction::{Hash, Transaction};
use crate::validation::{validate, Rejection};
use async_trait::async_trait;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Mutex, RwLock};
use tokio::time::{interval, sleep, timeout, Instant, MissedTickBehavior};
use tracing::{debug, trace};

/// Assembles candidate blocks from the mempool.
#[async_trait]
pub trait Proposer: Send + Sync {
    /// Fills a block with includable transactions, waiting up to the proposer time limit.
    /// Returns `None` if no transaction became available.
    async fn build_proposal(&self) -> Result<Option<Block>>;

    /// Gossips a proposal to the miners.
    async fn publish_proposal(&self, proposal: Block) -> Result<()>;

    /// Builds and publishes one proposal.
    async fn propose_next(&self) -> Result<()> {
        if let Some(proposal) = self.build_proposal().await? {
            self.publish_proposal(proposal).await?;
        }
        Ok(())
    }

    /// Proposes blocks until an error occurs.
    async fn run_proposer(&self) -> Result<()> {
        loop {
            self.propose_next().await?;
            tokio::task::yield_now().await;
        }
    }
}

/// Turns proposals into mined blocks on the local tip.
#[async_trait]
pub trait Miner: Send + Sync {
    /// Merges every waiting proposal into one block template holding the oldest
    /// includable transactions, waiting up to a slot for the first proposal. Returns `None`
    /// if nothing includable arrived.
    async fn next_proposal(&self) -> Result<Option<Block>>;

    /// Mines a proposal on top of the current tip.
    ///
    /// Restarts on the new tip whenever the tip changes before a block is found, dropping
    /// transactions that became included. When a block is found, transactions from
    /// proposals that arrived in the meantime are added to it, up to the block size.
    /// Returns `None` if nothing in the proposal is still includable.
    async fn seal(&self, proposal: Block) -> Result<Option<Block>>;

    /// Gossips a mined block.
    async fn publish_block(&self, block: Block) -> Result<()>;

    /// Mines and publishes the next proposal, if any.
    async fn mine_next(&self) -> Result<()> {
        if let Some(proposal) = self.next_proposal().await? {
            if let Some(block) = self.seal(proposal).await? {
                self.publish_block(block).await?;
            }
        }
        Ok(())
    }

    /// Mines until an error occurs.
    async fn run_miner(&self) -> Result<()> {
        loop {
            self.mine_next().await?;
            tokio::task::yield_now().await;
        }
    }
}

/// Validates mined blocks and adds them to the local chain.
#[async_trait]
pub trait Verifier: Send + Sync {
    /// Waits for the next mined block from the network.
    async fn next_block(&self) -> Result<Block>;

    /// Whether the block is already in the local chain.
    async fn is_known(&self, hash: &str) -> bool;

    /// Stateless validity checks.
    fn verify(&self, block: &Block) -> std::result::Result<(), Rejection>;

    /// Adds a verified block to the chain, requesting its parent if it is an orphan.
    async fn import(&self, block: Block) -> Result<Insertion>;

    /// Verifies and imports a block, ignoring blocks that are already known or invalid.
    async fn accept(&self, block: Block) -> Result<()> {
        if self.is_known(&block.hash).await {
            return Ok(());
        }
        match self.verify(&block) {
            Ok(()) => {
                self.import(block).await?;
            }
            Err(rejection) => debug!(block = block.short_hash(), %rejection, "rejected block"),
        }
        Ok(())
    }

    /// Verifies blocks until an error occurs.
    async fn run_verifier(&self) -> Result<()> {
        loop {
            let block = self.next_block().await?;
            self.accept(block).await?;
            tokio::task::yield_now().await;
        }
    }
}

/// Fetches missing blocks from peers and serves peers' requests.
#[async_trait]
pub trait Synchronizer: Verifier {
    /// Asks peers for a block.
    async fn request_block(&self, hash: Hash) -> Result<()>;

    /// Waits for the next block request from a peer.
    async fn next_request(&self) -> Result<Hash>;

    /// Looks a block up in the local chain.
    async fn lookup(&self, hash: &str) -> Option<Block>;

    /// Sends a block in answer to a request.
    async fn respond(&self, block: Block) -> Result<()>;

    /// Waits for the next block sent in answer to any request.
    async fn next_response(&self) -> Result<Block>;

    /// Answers one request, if the block is known locally.
    async fn serve_next_request(&self) -> Result<()> {
        let hash = self.next_request().await?;
        if let Some(block) = self.lookup(&hash).await {
            self.respond(block).await?;
        }
        Ok(())
    }

    /// Serves requests until an error occurs.
    async fn run_sync_server(&self) -> Result<()> {
        loop {
            self.serve_next_request().await?;
            tokio::task::yield_now().await;
        }
    }

    /// Imports responses until an error occurs.
    async fn run_sync_client(&self) -> Result<()> {
        loop {
            let block = self.next_response().await?;
            self.accept(block).await?;
            tokio::task::yield_now().await;
        }
    }
}

/// Admits client transactions and recycles stale in-flight ones.
#[async_trait]
pub trait MempoolService: Send + Sync {
    /// Waits for the next transaction from the network.
    async fn next_transaction(&self) -> Result<Transaction>;

    /// Adds a transaction to the mempool. Returns `false` if it was rejected.
    async fn admit(&self, transaction: Transaction) -> bool;

    /// Returns transactions that have been in flight longer than the reentry delay to the
    /// queue, returning how many were moved.
    async fn requeue_stale(&self) -> usize;

    /// How long a transaction may stay in flight before it is requeued.
    fn reentry_delay(&self) -> Duration;

    /// Admits transactions until an error occurs.
    async fn run_mempool_service(&self) -> Result<()> {
        loop {
            let transaction = self.next_transaction().await?;
            self.admit(transaction).await;
        }
    }

    /// Requeues stale in-flight transactions, checking four times per reentry delay.
    async fn run_mempool_reentry(&self) -> Result<()> {
        let period = (self.reentry_delay() / 4).max(Duration::from_millis(10));
        let mut ticker = interval(period);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            self.requeue_stale().await;
        }
    }
}

/// Periodically prunes forks that can no longer win.
#[async_trait]
pub trait ForkResolver: Send + Sync {
    /// Prunes finalized forks, returning how many blocks were removed.
    async fn resolve_forks(&self) -> usize;

    /// How often forks are pruned.
    fn fork_resolution_interval(&self) -> Duration;

    /// Prunes forks on a fixed interval.
    async fn run_fork_resolution(&self) -> Result<()> {
        let mut ticker = interval(self.fork_resolution_interval());
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            self.resolve_forks().await;
        }
    }
}

/// A node that performs every role.
#[async_trait]
pub trait FullNode:
    Proposer + Miner + Verifier + Synchronizer + MempoolService + ForkResolver
{
    /// Runs every role concurrently until one of them fails.
    async fn run(&self) -> Result<()> {
        tokio::try_join!(
            self.run_proposer(),
            self.run_miner(),
            self.run_verifier(),
            self.run_sync_server(),
            self.run_sync_client(),
            self.run_mempool_service(),
            self.run_mempool_reentry(),
            self.run_fork_resolution(),
        )?;
        Ok(())
    }
}

/// Counters describing what a node has done.
#[derive(Debug, Default)]
pub struct NodeStats {
    pub proposals: AtomicU64,
    pub blocks_mined: AtomicU64,
    pub mining_restarts: AtomicU64,
    pub blocks_imported: AtomicU64,
    pub blocks_rejected: AtomicU64,
    pub orphans_received: AtomicU64,
    pub blocks_requested: AtomicU64,
    pub blocks_pruned: AtomicU64,
}

/// A point-in-time copy of a node's state, for progress reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSnapshot {
    pub id: usize,
    pub height: u64,
    pub tip: Hash,
    pub blocks: usize,
    pub leaves: usize,
    pub orphans: usize,
    pub mempool_queued: usize,
    pub mempool_in_flight: usize,
    pub proposals: u64,
    pub blocks_mined: u64,
    pub mining_restarts: u64,
    pub blocks_imported: u64,
    pub blocks_rejected: u64,
    pub blocks_requested: u64,
    pub blocks_pruned: u64,
}

/// A full node communicating over [`Ports`].
///
/// Cloning a node is cheap and yields a handle to the same node.
#[derive(Clone)]
pub struct Node {
    id: usize,
    params: Arc<ChainParams>,
    chain: Arc<RwLock<Blockchain>>,
    mempool: Arc<Mutex<Mempool>>,
    ports: Ports,
    stats: Arc<NodeStats>,
    /// Fraction of the network's hash power this node controls.
    hash_share: f64,
    /// Publishes the hash of the local tip whenever it changes.
    tip_updates: Arc<watch::Sender<Hash>>,
    /// When each outstanding block request was last sent, to avoid request storms.
    requests: Arc<Mutex<HashMap<Hash, Instant>>>,
}

impl Node {
    /// A node holding only the genesis block, with loopback ports and all of the network's
    /// hash power.
    pub fn new(id: usize, params: Arc<ChainParams>) -> Self {
        let chain = Blockchain::with_genesis();
        let genesis = chain.tip().map(|tip| tip.hash.clone()).unwrap_or_default();
        Self {
            id,
            params,
            chain: Arc::new(RwLock::new(chain)),
            mempool: Arc::new(Mutex::new(Mempool::new())),
            ports: Ports::loopback(),
            stats: Arc::new(NodeStats::default()),
            hash_share: 1.0,
            tip_updates: Arc::new(watch::channel(genesis).0),
            requests: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Sets the fraction of the network's hash power this node controls, in `(0, 1]`.
    pub fn with_hash_share(mut self, share: f64) -> Self {
        self.hash_share = share.clamp(f64::MIN_POSITIVE, 1.0);
        self
    }

    /// Fraction of the network's hash power this node controls.
    pub fn hash_share(&self) -> f64 {
        self.hash_share
    }

    /// Subscribes to changes of the local tip.
    pub fn watch_tip(&self) -> watch::Receiver<Hash> {
        self.tip_updates.subscribe()
    }

    /// Samples how long this node takes to find its next block: exponentially distributed
    /// with mean `block_interval / hash_share`.
    fn sample_mining_delay(&self) -> Duration {
        let mean = self.params.block_interval().as_secs_f64() / self.hash_share;
        let uniform: f64 = 1.0 - rand::random::<f64>(); // in (0, 1]
        Duration::from_secs_f64(-mean * uniform.ln())
    }

    /// The node's identifier.
    pub fn id(&self) -> usize {
        self.id
    }

    /// The chain parameters the node runs with.
    pub fn params(&self) -> &ChainParams {
        &self.params
    }

    /// The node's view of the chain.
    pub fn chain(&self) -> &Arc<RwLock<Blockchain>> {
        &self.chain
    }

    /// The node's transaction pool.
    pub fn mempool(&self) -> &Arc<Mutex<Mempool>> {
        &self.mempool
    }

    /// The node's activity counters.
    pub fn stats(&self) -> &NodeStats {
        &self.stats
    }

    /// The node's network ports.
    pub fn ports(&self) -> &Ports {
        &self.ports
    }

    /// Mutable access to the ports, used to wire the node into a network.
    pub fn ports_mut(&mut self) -> &mut Ports {
        &mut self.ports
    }

    /// Captures the node's current state.
    pub async fn snapshot(&self) -> NodeSnapshot {
        let (height, tip, blocks, leaves, orphans) = {
            let chain = self.chain.read().await;
            (
                chain.height(),
                chain.tip().map(|tip| tip.hash.clone()).unwrap_or_default(),
                chain.len(),
                chain.leaf_count(),
                chain.orphan_count(),
            )
        };
        let (mempool_queued, mempool_in_flight) = {
            let mempool = self.mempool.lock().await;
            (mempool.queued_len(), mempool.in_flight_len())
        };
        let count = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        NodeSnapshot {
            id: self.id,
            height,
            tip,
            blocks,
            leaves,
            orphans,
            mempool_queued,
            mempool_in_flight,
            proposals: count(&self.stats.proposals),
            blocks_mined: count(&self.stats.blocks_mined),
            mining_restarts: count(&self.stats.mining_restarts),
            blocks_imported: count(&self.stats.blocks_imported),
            blocks_rejected: count(&self.stats.blocks_rejected),
            blocks_requested: count(&self.stats.blocks_requested),
            blocks_pruned: count(&self.stats.blocks_pruned),
        }
    }

    /// Splits transactions into those that can still be included on the current main chain
    /// and those that have expired or are already included.
    async fn partition_includable(
        &self,
        transactions: impl IntoIterator<Item = Transaction> + Send,
    ) -> (Vec<Transaction>, Vec<Transaction>) {
        let now = crate::unix_now();
        let floor = self.params.query_floor_slot(now);
        let chain = self.chain.read().await;
        transactions.into_iter().partition(|transaction| {
            !self.params.is_expired(transaction.timestamp, now)
                && !chain.contains_transaction(transaction, floor)
        })
    }
}

#[async_trait]
impl Proposer for Node {
    async fn build_proposal(&self) -> Result<Option<Block>> {
        let deadline = Instant::now() + Duration::from_millis(self.params.max_proposer_ms);
        let idle = Duration::from_millis(self.params.proposer_idle_ms);
        let mut transactions = BTreeSet::new();

        while transactions.len() < self.params.block_size && Instant::now() < deadline {
            let room = self.params.block_size - transactions.len();
            let batch = self.mempool.lock().await.pop_batch(room);
            if batch.is_empty() {
                sleep(idle.min(deadline.saturating_duration_since(Instant::now()))).await;
                continue;
            }
            let (includable, stale) = self.partition_includable(batch).await;
            if !stale.is_empty() {
                let mut mempool = self.mempool.lock().await;
                for transaction in &stale {
                    mempool.discard(transaction);
                }
            }
            transactions.extend(includable);
        }

        if transactions.is_empty() {
            return Ok(None);
        }
        self.stats.proposals.fetch_add(1, Ordering::Relaxed);
        Ok(Some(Block::new(
            Hash::new(),
            transactions,
            crate::unix_now(),
            self.params.slot_secs,
        )))
    }

    async fn publish_proposal(&self, proposal: Block) -> Result<()> {
        self.ports.proposals.send(proposal, topic::PROPOSALS).await
    }
}

#[async_trait]
impl Miner for Node {
    async fn next_proposal(&self) -> Result<Option<Block>> {
        let inbox = &self.ports.proposals;
        let Ok(first) = timeout(self.params.slot_duration(), inbox.recv(topic::PROPOSALS)).await
        else {
            return Ok(None);
        };
        let mut transactions = first?.transactions;
        for proposal in std::iter::from_fn(|| inbox.try_recv()) {
            transactions.extend(proposal.transactions);
        }

        let (includable, _) = self.partition_includable(transactions).await;
        if includable.is_empty() {
            return Ok(None);
        }
        Ok(Some(Block::new(
            Hash::new(),
            includable
                .into_iter()
                .take(self.params.block_size)
                .collect(),
            crate::unix_now(),
            self.params.slot_secs,
        )))
    }

    async fn seal(&self, proposal: Block) -> Result<Option<Block>> {
        let mut tip_updates = self.watch_tip();
        let mut transactions = proposal.transactions;
        let parent = loop {
            tip_updates.borrow_and_update();
            let Some(parent) = self.chain.read().await.tip().map(|tip| tip.hash.clone()) else {
                return Ok(None);
            };
            let (includable, _) = self.partition_includable(transactions).await;
            if includable.is_empty() {
                return Ok(None);
            }
            transactions = includable.into_iter().collect();

            tokio::select! {
                _ = sleep(self.sample_mining_delay()) => break parent,
                changed = tip_updates.changed() => {
                    if changed.is_err() {
                        return Ok(None);
                    }
                    self.stats.mining_restarts.fetch_add(1, Ordering::Relaxed);
                }
            }
        };

        // A block was found. Refresh the template with proposals that arrived while mining,
        // keeping the oldest transactions if there are more than fit.
        for later in std::iter::from_fn(|| self.ports.proposals.try_recv()) {
            transactions.extend(later.transactions);
        }
        let (includable, _) = self.partition_includable(transactions).await;
        let transactions = includable
            .into_iter()
            .take(self.params.block_size)
            .collect();

        let mut block = Block::new(
            parent,
            transactions,
            crate::unix_now(),
            self.params.slot_secs,
        );
        let difficulty = self.params.difficulty;
        let block = tokio::task::spawn_blocking(move || {
            block.mine(difficulty);
            block
        })
        .await?;

        trace!(
            node = self.id,
            block = block.short_hash(),
            txs = block.transactions.len(),
            "mined block"
        );
        self.stats.blocks_mined.fetch_add(1, Ordering::Relaxed);
        self.import(block.clone()).await?;
        Ok(Some(block))
    }

    async fn publish_block(&self, block: Block) -> Result<()> {
        self.ports.blocks.send(block, topic::BLOCKS).await
    }
}

#[async_trait]
impl Verifier for Node {
    async fn next_block(&self) -> Result<Block> {
        self.ports.blocks.recv(topic::BLOCKS).await
    }

    async fn is_known(&self, hash: &str) -> bool {
        self.chain.read().await.contains(hash)
    }

    fn verify(&self, block: &Block) -> std::result::Result<(), Rejection> {
        let verdict = validate(block, &self.params, crate::unix_now());
        if verdict.is_err() {
            self.stats.blocks_rejected.fetch_add(1, Ordering::Relaxed);
        }
        verdict
    }

    async fn import(&self, block: Block) -> Result<Insertion> {
        let (outcome, new_tip) = {
            let mut chain = self.chain.write().await;
            let before = chain.tip().map(|tip| tip.hash.clone());
            let outcome = chain.insert(block);
            let after = chain.tip().map(|tip| tip.hash.clone());
            (
                outcome,
                after.filter(|after| Some(after) != before.as_ref()),
            )
        };
        if let Some(tip) = new_tip {
            self.tip_updates.send_replace(tip);
        }
        match &outcome {
            Insertion::Added { connected_orphans } => {
                self.stats
                    .blocks_imported
                    .fetch_add(1 + *connected_orphans as u64, Ordering::Relaxed);
            }
            Insertion::Orphan { missing_parent } => {
                self.stats.orphans_received.fetch_add(1, Ordering::Relaxed);
                self.request_block(missing_parent.clone()).await?;
            }
            Insertion::Duplicate => {}
        }
        Ok(outcome)
    }
}

#[async_trait]
impl Synchronizer for Node {
    async fn request_block(&self, hash: Hash) -> Result<()> {
        {
            let now = Instant::now();
            let cooldown = self.params.slot_duration();
            let mut requests = self.requests.lock().await;
            requests.retain(|_, sent| now.duration_since(*sent) < cooldown);
            if requests.contains_key(&hash) {
                return Ok(());
            }
            requests.insert(hash.clone(), now);
        }
        debug!(
            node = self.id,
            block = crate::block::short(&hash),
            "requesting missing block"
        );
        self.stats.blocks_requested.fetch_add(1, Ordering::Relaxed);
        self.ports
            .block_requests
            .send(hash, topic::BLOCK_REQUESTS)
            .await
    }

    async fn next_request(&self) -> Result<Hash> {
        self.ports.block_requests.recv(topic::BLOCK_REQUESTS).await
    }

    async fn lookup(&self, hash: &str) -> Option<Block> {
        self.chain.read().await.get(hash).cloned()
    }

    async fn respond(&self, block: Block) -> Result<()> {
        self.ports
            .block_responses
            .send(block, topic::BLOCK_RESPONSES)
            .await
    }

    async fn next_response(&self) -> Result<Block> {
        self.ports
            .block_responses
            .recv(topic::BLOCK_RESPONSES)
            .await
    }
}

#[async_trait]
impl MempoolService for Node {
    async fn next_transaction(&self) -> Result<Transaction> {
        self.ports.transactions.recv(topic::TRANSACTIONS).await
    }

    async fn admit(&self, transaction: Transaction) -> bool {
        if self
            .params
            .is_expired(transaction.timestamp, crate::unix_now())
        {
            return false;
        }
        self.mempool.lock().await.push(transaction)
    }

    async fn requeue_stale(&self) -> usize {
        let delay = self.reentry_delay();
        self.mempool.lock().await.requeue_stale(delay)
    }

    fn reentry_delay(&self) -> Duration {
        Duration::from_secs(self.params.mempool_reentry_secs)
    }
}

#[async_trait]
impl ForkResolver for Node {
    async fn resolve_forks(&self) -> usize {
        let removed = self.chain.write().await.prune(self.params.finality_depth);
        self.stats
            .blocks_pruned
            .fetch_add(removed as u64, Ordering::Relaxed);
        if removed > 0 {
            debug!(node = self.id, removed, "pruned stale forks");
        }
        removed
    }

    fn fork_resolution_interval(&self) -> Duration {
        self.params.fork_resolution_interval()
    }
}

impl FullNode for Node {}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> Node {
        let params = ChainParams {
            block_interval_ms: 10,
            ..ChainParams::fast()
        };
        Node::new(0, Arc::new(params))
    }

    fn mined_child(node: &Node, parent: &Block) -> Block {
        let params = node.params();
        let tx = Transaction::random_now(&mut rand::thread_rng());
        let mut block = Block::new(
            parent.hash.clone(),
            [tx].into(),
            crate::unix_now(),
            params.slot_secs,
        );
        block.mine(params.difficulty);
        block
    }

    #[tokio::test]
    async fn proposes_and_seals_mempool_transactions() {
        let node = node();
        let mut rng = rand::thread_rng();
        let txs: Vec<Transaction> = (0..5).map(|_| Transaction::random_now(&mut rng)).collect();
        for tx in &txs {
            assert!(node.admit(tx.clone()).await);
        }

        let proposal = node.build_proposal().await.unwrap().expect("a proposal");
        assert_eq!(proposal.transactions.len(), 5);

        let block = node.seal(proposal.clone()).await.unwrap().expect("a block");
        assert!(node.verify(&block).is_ok());
        let chain = node.chain().read().await;
        assert_eq!(chain.tip(), Some(&block));
        assert_eq!(chain.height(), 1);
        drop(chain);

        // Everything in the proposal is now on chain, so sealing it again yields nothing.
        assert!(node.seal(proposal).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn expired_transactions_are_not_admitted() {
        let node = node();
        let stale = Transaction::random_at(&mut rand::thread_rng(), 0);
        assert!(!node.admit(stale).await);
    }

    #[tokio::test]
    async fn orphans_trigger_a_request_and_connect_later() {
        let node = node();
        let genesis = node.chain().read().await.genesis().unwrap().clone();
        let parent = mined_child(&node, &genesis);
        let child = mined_child(&node, &parent);

        node.accept(child.clone()).await.unwrap();
        assert_eq!(node.chain().read().await.orphan_count(), 1);
        // Loopback ports deliver the request to the node itself.
        assert_eq!(
            node.ports().block_requests.try_recv(),
            Some(parent.hash.clone())
        );

        // A repeated orphan does not trigger a second request within the cooldown.
        node.request_block(parent.hash.clone()).await.unwrap();
        assert!(node.ports().block_requests.try_recv().is_none());

        node.accept(parent).await.unwrap();
        let chain = node.chain().read().await;
        assert_eq!(chain.orphan_count(), 0);
        assert_eq!(chain.tip(), Some(&child));
    }

    #[tokio::test]
    async fn serves_known_blocks() {
        let node = node();
        let genesis = node.chain().read().await.genesis().unwrap().clone();
        let block = mined_child(&node, &genesis);
        node.import(block.clone()).await.unwrap();

        node.request_block(block.hash.clone()).await.unwrap();
        node.serve_next_request().await.unwrap();
        assert_eq!(node.ports().block_responses.try_recv(), Some(block));

        node.request_block("unknown".into()).await.unwrap();
        node.serve_next_request().await.unwrap();
        assert!(node.ports().block_responses.try_recv().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn mining_restarts_on_a_new_tip() {
        // A very long mean block time; paused time lets the test skip the wait.
        let params = ChainParams {
            block_interval_ms: 1_000_000,
            ..ChainParams::fast()
        };
        let node = Node::new(0, Arc::new(params));
        let genesis = node.chain().read().await.genesis().unwrap().clone();
        let tx = Transaction::random_now(&mut rand::thread_rng());
        let proposal = Block::new(Hash::new(), [tx].into(), crate::unix_now(), 2);

        let sealing = {
            let node = node.clone();
            tokio::spawn(async move { node.seal(proposal).await })
        };
        sleep(Duration::from_millis(1)).await;

        let competitor = mined_child(&node, &genesis);
        node.import(competitor.clone()).await.unwrap();

        let block = sealing.await.unwrap().unwrap().expect("a block");
        assert_eq!(block.previous_hash, competitor.hash);
        assert_eq!(node.snapshot().await.mining_restarts, 1);
        assert_eq!(node.chain().read().await.tip(), Some(&block));
    }

    #[test]
    fn mining_delay_scales_with_hash_share() {
        let params = Arc::new(ChainParams::fast());
        let mean = |node: &Node| {
            let samples = 20_000;
            (0..samples)
                .map(|_| node.sample_mining_delay().as_secs_f64())
                .sum::<f64>()
                / samples as f64
        };
        let solo = mean(&Node::new(0, params.clone()));
        let quarter = mean(&Node::new(1, params).with_hash_share(0.25));
        assert!((solo - 1.0).abs() < 0.1, "{solo}");
        assert!((quarter - 4.0).abs() < 0.4, "{quarter}");
    }

    #[tokio::test]
    async fn rejects_invalid_blocks() {
        let node = node();
        let genesis = node.chain().read().await.genesis().unwrap().clone();
        let mut forged = mined_child(&node, &genesis);
        forged.nonce += 1;
        node.accept(forged).await.unwrap();
        assert_eq!(node.chain().read().await.len(), 1);
        assert_eq!(node.snapshot().await.blocks_rejected, 1);
    }
}
