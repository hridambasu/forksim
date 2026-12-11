//! An in-process gossip network with configurable latency and packet loss.
//!
//! Every node talks to the network through a set of [`Port`]s, one per gossip topic. A
//! fresh node's ports are loopbacks: whatever it sends it receives itself, which is enough
//! to run a single node with no network at all. [`Network::connect`] rewires a node so that
//! its outbound messages go to the network's ingress for that topic, and subscribes the
//! node's inbox to the topic.
//!
//! The network relays each message to every subscriber, the sender included. Each delivery
//! is dropped with probability `drop_rate` and otherwise delayed independently by a
//! latency drawn uniformly from the configured range, so messages can arrive out of order.

use crate::block::Block;
use crate::error::{Error, Result};
use crate::node::Node;
use crate::transaction::{Hash, Transaction};
use async_channel::{Receiver, Sender};
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

/// Link quality applied to every message delivery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkConditions {
    /// Probability in `[0, 1]` that a single delivery is lost.
    pub drop_rate: f64,
    /// Minimum one-way latency in milliseconds.
    pub min_latency_ms: u64,
    /// Maximum one-way latency in milliseconds.
    pub max_latency_ms: u64,
}

impl Default for NetworkConditions {
    fn default() -> Self {
        Self::realistic()
    }
}

impl NetworkConditions {
    /// Instant, lossless delivery.
    pub fn perfect() -> Self {
        Self {
            drop_rate: 0.0,
            min_latency_ms: 0,
            max_latency_ms: 0,
        }
    }

    /// Roughly a wide-area network: 12–70 ms latency and 0.5% loss.
    pub fn realistic() -> Self {
        Self {
            drop_rate: 0.005,
            min_latency_ms: 12,
            max_latency_ms: 70,
        }
    }

    fn should_drop(&self, rng: &mut impl Rng) -> bool {
        self.drop_rate > 0.0 && rng.gen_bool(self.drop_rate.min(1.0))
    }

    fn sample_latency(&self, rng: &mut impl Rng) -> Duration {
        let (low, high) = (
            self.min_latency_ms,
            self.max_latency_ms.max(self.min_latency_ms),
        );
        Duration::from_millis(rng.gen_range(low..=high))
    }
}

/// A node's connection to one gossip topic.
#[derive(Debug, Clone)]
pub struct Port<T> {
    outbox: Sender<T>,
    inbox: Receiver<T>,
}

impl<T> Port<T> {
    /// A port whose outbox feeds its own inbox.
    pub fn loopback() -> Self {
        let (outbox, inbox) = async_channel::unbounded();
        Self { outbox, inbox }
    }

    /// Publishes a message on the topic.
    pub async fn send(&self, message: T, topic: &'static str) -> Result<()> {
        self.outbox
            .send(message)
            .await
            .map_err(|_| Error::ChannelClosed(topic))
    }

    /// Waits for the next message on the topic.
    pub async fn recv(&self, topic: &'static str) -> Result<T> {
        self.inbox
            .recv()
            .await
            .map_err(|_| Error::ChannelClosed(topic))
    }

    /// Takes the next message if one is already waiting.
    pub fn try_recv(&self) -> Option<T> {
        self.inbox.try_recv().ok()
    }
}

/// The ports a full node uses, one per gossip topic.
#[derive(Debug, Clone)]
pub struct Ports {
    /// Unmined blocks assembled by proposers.
    pub proposals: Port<Block>,
    /// Mined blocks.
    pub blocks: Port<Block>,
    /// Hashes of blocks a node is missing.
    pub block_requests: Port<Hash>,
    /// Blocks sent in answer to requests.
    pub block_responses: Port<Block>,
    /// Client transactions.
    pub transactions: Port<Transaction>,
}

impl Ports {
    /// Loopback ports for every topic.
    pub fn loopback() -> Self {
        Self {
            proposals: Port::loopback(),
            blocks: Port::loopback(),
            block_requests: Port::loopback(),
            block_responses: Port::loopback(),
            transactions: Port::loopback(),
        }
    }
}

/// Topic names, used in error messages.
pub mod topic {
    pub const PROPOSALS: &str = "proposals";
    pub const BLOCKS: &str = "blocks";
    pub const BLOCK_REQUESTS: &str = "block requests";
    pub const BLOCK_RESPONSES: &str = "block responses";
    pub const TRANSACTIONS: &str = "transactions";
}

struct Topic<T> {
    name: &'static str,
    ingress: Sender<T>,
    egress: Receiver<T>,
    subscribers: Vec<Sender<T>>,
}

impl<T: Clone + Send + 'static> Topic<T> {
    fn new(name: &'static str) -> Self {
        let (ingress, egress) = async_channel::unbounded();
        Self {
            name,
            ingress,
            egress,
            subscribers: Vec::new(),
        }
    }

    fn attach(&mut self, port: &mut Port<T>) {
        self.subscribers.push(port.outbox.clone());
        port.outbox = self.ingress.clone();
    }

    async fn relay(self, conditions: Arc<NetworkConditions>) -> Result<()> {
        loop {
            let message = self
                .egress
                .recv()
                .await
                .map_err(|_| Error::ChannelClosed(self.name))?;

            for subscriber in &self.subscribers {
                let (dropped, latency) = {
                    let mut rng = rand::thread_rng();
                    (
                        conditions.should_drop(&mut rng),
                        conditions.sample_latency(&mut rng),
                    )
                };
                if dropped {
                    continue;
                }
                let subscriber = subscriber.clone();
                let message = message.clone();
                if latency.is_zero() {
                    // A closed subscriber has simply left the network.
                    let _ = subscriber.send(message).await;
                } else {
                    tokio::spawn(async move {
                        tokio::time::sleep(latency).await;
                        let _ = subscriber.send(message).await;
                    });
                }
            }
        }
    }
}

/// A broadcast hub connecting full nodes.
pub struct Network {
    conditions: Arc<NetworkConditions>,
    proposals: Topic<Block>,
    blocks: Topic<Block>,
    block_requests: Topic<Hash>,
    block_responses: Topic<Block>,
    transactions: Topic<Transaction>,
    peers: usize,
}

impl Network {
    /// A network with no peers yet.
    pub fn new(conditions: NetworkConditions) -> Self {
        Self {
            conditions: Arc::new(conditions),
            proposals: Topic::new(topic::PROPOSALS),
            blocks: Topic::new(topic::BLOCKS),
            block_requests: Topic::new(topic::BLOCK_REQUESTS),
            block_responses: Topic::new(topic::BLOCK_RESPONSES),
            transactions: Topic::new(topic::TRANSACTIONS),
            peers: 0,
        }
    }

    /// Joins a node to every topic. Must be called before the node starts running.
    pub fn connect(&mut self, node: &mut Node) {
        let ports = node.ports_mut();
        self.proposals.attach(&mut ports.proposals);
        self.blocks.attach(&mut ports.blocks);
        self.block_requests.attach(&mut ports.block_requests);
        self.block_responses.attach(&mut ports.block_responses);
        self.transactions.attach(&mut ports.transactions);
        self.peers += 1;
    }

    /// Number of connected nodes.
    pub fn peer_count(&self) -> usize {
        self.peers
    }

    /// The link conditions applied to deliveries.
    pub fn conditions(&self) -> &NetworkConditions {
        &self.conditions
    }

    /// A sender that gossips transactions to every node, for use by clients.
    pub fn transaction_sender(&self) -> Sender<Transaction> {
        self.transactions.ingress.clone()
    }

    /// Relays messages until cancelled.
    pub async fn run(self) -> Result<()> {
        let conditions = self.conditions;
        tokio::try_join!(
            self.proposals.relay(conditions.clone()),
            self.blocks.relay(conditions.clone()),
            self.block_requests.relay(conditions.clone()),
            self.block_responses.relay(conditions.clone()),
            self.transactions.relay(conditions),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ChainParams;
    use tokio::time::timeout;

    #[tokio::test]
    async fn delivers_to_every_peer() {
        let params = Arc::new(ChainParams::fast());
        let mut network = Network::new(NetworkConditions {
            drop_rate: 0.0,
            min_latency_ms: 1,
            max_latency_ms: 5,
        });
        let mut nodes: Vec<Node> = (0..3).map(|id| Node::new(id, params.clone())).collect();
        for node in &mut nodes {
            network.connect(node);
        }
        assert_eq!(network.peer_count(), 3);

        let block = Block::random(&mut rand::thread_rng(), params.slot_secs);
        nodes[0]
            .ports()
            .blocks
            .send(block.clone(), topic::BLOCKS)
            .await
            .unwrap();

        let relay = tokio::spawn(network.run());
        for node in &nodes {
            let received = timeout(
                Duration::from_secs(1),
                node.ports().blocks.recv(topic::BLOCKS),
            )
            .await
            .expect("delivery timed out")
            .unwrap();
            assert_eq!(received.hash, block.hash);
        }
        relay.abort();
    }

    #[tokio::test]
    async fn total_loss_delivers_nothing() {
        let params = Arc::new(ChainParams::fast());
        let mut network = Network::new(NetworkConditions {
            drop_rate: 1.0,
            ..NetworkConditions::perfect()
        });
        let mut node = Node::new(0, params);
        network.connect(&mut node);

        let tx = Transaction::random_now(&mut rand::thread_rng());
        network.transaction_sender().send(tx).await.unwrap();
        let relay = tokio::spawn(network.run());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(node.ports().transactions.try_recv().is_none());
        relay.abort();
    }

    #[test]
    fn loopback_port_receives_its_own_messages() {
        let port = Port::loopback();
        futures::executor::block_on(port.send(7u8, "test")).unwrap();
        assert_eq!(port.try_recv(), Some(7));
        assert_eq!(port.try_recv(), None);
    }
}
