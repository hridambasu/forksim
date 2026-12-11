//! Clients that submit transactions.

use crate::error::{Error, Result};
use crate::network::topic;
use crate::node::{MempoolService, Node};
use crate::transaction::Transaction;
use async_channel::Sender;
use async_trait::async_trait;

/// Something that accepts transactions on behalf of users.
#[async_trait]
pub trait Client: Send + Sync {
    /// Submits a transaction for inclusion.
    async fn submit(&self, transaction: Transaction) -> Result<()>;
}

/// Gossips transactions to every node through a [`Network`](crate::network::Network).
#[derive(Debug, Clone)]
pub struct NetworkClient {
    sender: Sender<Transaction>,
}

impl NetworkClient {
    /// Wraps a sender obtained from [`Network::transaction_sender`](crate::network::Network::transaction_sender).
    pub fn new(sender: Sender<Transaction>) -> Self {
        Self { sender }
    }
}

#[async_trait]
impl Client for NetworkClient {
    async fn submit(&self, transaction: Transaction) -> Result<()> {
        self.sender
            .send(transaction)
            .await
            .map_err(|_| Error::ChannelClosed(topic::TRANSACTIONS))
    }
}

/// Writes transactions straight into one node's mempool, bypassing the network.
#[derive(Clone)]
pub struct LocalClient {
    node: Node,
}

impl LocalClient {
    /// A client for `node`.
    pub fn new(node: Node) -> Self {
        Self { node }
    }
}

#[async_trait]
impl Client for LocalClient {
    async fn submit(&self, transaction: Transaction) -> Result<()> {
        self.node.admit(transaction).await;
        Ok(())
    }
}
