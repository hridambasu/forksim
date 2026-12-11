//! # forksim
//!
//! An asynchronous proof-of-work blockchain simulator.
//!
//! `forksim` runs a configurable number of full nodes inside one process, connects them
//! through a simulated gossip network with latency and packet loss, drives them with a
//! stream of client transactions and measures how well their views of the chain converge.
//!
//! ## Building blocks
//!
//! - [`transaction`] and [`block`]: data types, hashing and proof of work.
//! - [`validation`]: the checks applied to blocks received from peers.
//! - [`chain`]: the block tree, longest-chain fork choice, orphans and pruning.
//! - [`mempool`]: the pending-transaction pool with in-flight tracking.
//! - [`node`]: the full node, split into proposer, miner, verifier, synchronizer,
//!   mempool and fork-resolution roles.
//! - [`network`]: an in-process broadcast network with configurable link quality.
//! - [`simulation`] and [`metrics`]: end-to-end runs and the measurements taken on them.
//! - [`render`]: a terminal view of a node's block tree.
//!
//! ## Example
//!
//! ```no_run
//! use forksim::simulation::{self, SimulationConfig, Thresholds};
//! use std::time::Duration;
//!
//! # async fn example() -> forksim::Result<()> {
//! let report = simulation::run(SimulationConfig {
//!     nodes: 5,
//!     duration: Duration::from_secs(30),
//!     ..SimulationConfig::default()
//! })
//! .await?;
//!
//! println!("{report}");
//! report.check(&Thresholds::default())?;
//! # Ok(())
//! # }
//! ```

pub mod block;
pub mod chain;
pub mod client;
pub mod error;
pub mod mempool;
pub mod metrics;
pub mod network;
pub mod node;
pub mod params;
pub mod render;
pub mod simulation;
pub mod transaction;
pub mod validation;

pub use block::Block;
pub use chain::{Blockchain, Insertion};
pub use error::{Error, Result};
pub use mempool::Mempool;
pub use network::{Network, NetworkConditions};
pub use node::{FullNode, Node};
pub use params::ChainParams;
pub use transaction::Transaction;

/// Current Unix time in whole seconds.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}
