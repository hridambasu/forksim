//! End-to-end simulations: several full nodes, a network between them and a client
//! submitting a steady stream of transactions.

use crate::chain::Blockchain;
use crate::client::{Client, NetworkClient};
use crate::error::{Error, Result};
use crate::metrics;
use crate::network::{Network, NetworkConditions};
use crate::node::{FullNode, Node, NodeSnapshot};
use crate::params::ChainParams;
use crate::transaction::Transaction;
use colored::Colorize;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::{interval, Instant, MissedTickBehavior};

/// What to simulate.
#[derive(Debug, Clone)]
pub struct SimulationConfig {
    /// Number of full nodes.
    pub nodes: usize,
    /// Total wall-clock running time.
    pub duration: Duration,
    /// Delay between client transactions.
    pub transaction_interval: Duration,
    /// The client stops submitting this long before the end, so the final transactions
    /// have a fair chance to be included before the run is measured.
    pub drain: Duration,
    /// Consensus parameters shared by every node.
    pub params: ChainParams,
    /// Link quality between nodes.
    pub network: NetworkConditions,
    /// Print a status line per node every slot.
    pub progress: bool,
}

impl Default for SimulationConfig {
    fn default() -> Self {
        let params = ChainParams::fast();
        Self {
            nodes: 5,
            duration: Duration::from_secs(60),
            transaction_interval: Duration::from_millis(50),
            drain: Duration::from_secs(2 * params.slot_secs),
            params,
            network: NetworkConditions::realistic(),
            progress: false,
        }
    }
}

/// Acceptance thresholds for a simulation run.
#[derive(Debug, Clone, PartialEq)]
pub struct Thresholds {
    /// Minimum [`metrics::convergence_score`] across all main chains.
    pub min_convergence: f64,
    /// Minimum fraction of submitted transactions on every node's main chain.
    pub min_inclusion: f64,
    /// Require every node's trunk to be tall (see [`Blockchain::is_trunk_tall`]).
    pub require_tall_trunks: bool,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            min_convergence: 0.9,
            min_inclusion: 0.75,
            require_tall_trunks: true,
        }
    }
}

/// End-of-run measurements for one node.
#[derive(Debug, Clone)]
pub struct NodeReport {
    pub snapshot: NodeSnapshot,
    /// Length of the conflict-free prefix of the main chain.
    pub trunk: usize,
    pub trunk_is_tall: bool,
    /// Fraction of submitted transactions on this node's main chain.
    pub inclusion_rate: f64,
    /// Transactions appearing more than once on this node's main chain.
    pub duplicate_inclusions: usize,
    /// Fraction of the blocks this node accepted that ended up off the main chain.
    pub stale_rate: f64,
}

/// The outcome of a simulation.
#[derive(Debug, Clone)]
pub struct SimulationReport {
    pub config: SimulationConfig,
    /// Transactions the client submitted.
    pub submitted: usize,
    /// Agreement between all main chains, in `[0, 1]`.
    pub convergence: f64,
    /// Fraction of nodes sharing the most common tip.
    pub tip_agreement: f64,
    pub nodes: Vec<NodeReport>,
    /// Each node's final chain, in node order.
    pub chains: Vec<Blockchain>,
}

impl SimulationReport {
    /// Lowest inclusion rate across nodes.
    pub fn min_inclusion_rate(&self) -> f64 {
        self.nodes
            .iter()
            .map(|node| node.inclusion_rate)
            .fold(f64::INFINITY, f64::min)
    }

    /// Mean stale-block rate across nodes.
    pub fn mean_stale_rate(&self) -> f64 {
        if self.nodes.is_empty() {
            return 0.0;
        }
        self.nodes.iter().map(|node| node.stale_rate).sum::<f64>() / self.nodes.len() as f64
    }

    /// Whether every node's trunk is tall.
    pub fn all_trunks_tall(&self) -> bool {
        self.nodes.iter().all(|node| node.trunk_is_tall)
    }

    /// Checks the run against `thresholds`.
    pub fn check(&self, thresholds: &Thresholds) -> Result<()> {
        if self.convergence < thresholds.min_convergence {
            return Err(Error::CheckFailed(format!(
                "convergence {:.3} is below {:.3}",
                self.convergence, thresholds.min_convergence
            )));
        }
        let inclusion = self.min_inclusion_rate();
        if inclusion < thresholds.min_inclusion {
            return Err(Error::CheckFailed(format!(
                "inclusion rate {:.1}% is below {:.1}%",
                inclusion * 100.0,
                thresholds.min_inclusion * 100.0
            )));
        }
        if thresholds.require_tall_trunks && !self.all_trunks_tall() {
            return Err(Error::CheckFailed(
                "at least one node has unresolved forks deep in its chain".into(),
            ));
        }
        if let Some(node) = self.nodes.iter().find(|n| n.duplicate_inclusions > 0) {
            return Err(Error::CheckFailed(format!(
                "node {} included {} transactions twice",
                node.snapshot.id, node.duplicate_inclusions
            )));
        }
        Ok(())
    }
}

impl fmt::Display for SimulationReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let config = &self.config;
        let shared_tip = (self.tip_agreement * self.nodes.len() as f64).round() as usize;
        writeln!(f, "{}", "Simulation summary".bold().underline())?;
        writeln!(f, "  nodes              {}", config.nodes)?;
        writeln!(
            f,
            "  duration           {}s (client stops at {}s)",
            config.duration.as_secs(),
            config.duration.saturating_sub(config.drain).as_secs()
        )?;
        writeln!(
            f,
            "  network            {:.1}% loss, {}-{} ms latency",
            config.network.drop_rate * 100.0,
            config.network.min_latency_ms,
            config.network.max_latency_ms
        )?;
        writeln!(f, "  transactions       {} submitted", self.submitted)?;
        writeln!(f, "  convergence score  {:.4}", self.convergence)?;
        writeln!(
            f,
            "  tip agreement      {shared_tip}/{} nodes share the same tip",
            self.nodes.len()
        )?;
        writeln!(
            f,
            "  stale blocks       {:.1}% on average",
            self.mean_stale_rate() * 100.0
        )?;
        writeln!(f)?;
        writeln!(
            f,
            "  {:>4}  {:>6}  {:>6}  {:>5}  {:>5}  {:>8}  {:>6}  {:>8}  {:>8}  {:>5}",
            "node",
            "height",
            "leaves",
            "trunk",
            "mined",
            "imported",
            "stale",
            "requests",
            "included",
            "dupes"
        )?;
        for node in &self.nodes {
            let s = &node.snapshot;
            writeln!(
                f,
                "  {:>4}  {:>6}  {:>6}  {:>5}  {:>5}  {:>8}  {:>5.1}%  {:>8}  {:>7.1}%  {:>5}",
                s.id,
                s.height,
                s.leaves,
                node.trunk,
                s.blocks_mined,
                s.blocks_imported,
                node.stale_rate * 100.0,
                s.blocks_requested,
                node.inclusion_rate * 100.0,
                node.duplicate_inclusions,
            )?;
        }
        Ok(())
    }
}

/// Runs a simulation to completion and measures the result.
pub async fn run(config: SimulationConfig) -> Result<SimulationReport> {
    config.params.validate()?;
    if config.nodes == 0 {
        return Err(Error::InvalidParams(
            "a simulation needs at least one node".into(),
        ));
    }

    let params = Arc::new(config.params.clone());
    let mut network = Network::new(config.network.clone());
    let nodes: Vec<Node> = (0..config.nodes)
        .map(|id| {
            let mut node = Node::new(id, params.clone()).with_hash_share(1.0 / config.nodes as f64);
            network.connect(&mut node);
            node
        })
        .collect();
    let client = NetworkClient::new(network.transaction_sender());
    let submitted = Arc::new(Mutex::new(Vec::<Transaction>::new()));

    let started = Instant::now();
    let load_until = started + config.duration.saturating_sub(config.drain);

    let run_nodes = futures::future::try_join_all(nodes.iter().map(|node| node.run()));
    let load = async {
        let mut ticker = interval(config.transaction_interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if Instant::now() >= load_until {
                std::future::pending::<()>().await;
            }
            let transaction = Transaction::random_now(&mut rand::thread_rng());
            submitted.lock().await.push(transaction.clone());
            client.submit(transaction).await?;
        }
        #[allow(unreachable_code)]
        Ok::<(), Error>(())
    };
    let progress = async {
        if !config.progress {
            std::future::pending::<()>().await;
        }
        let mut ticker = interval(params.slot_duration());
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            print_progress(&nodes, started.elapsed()).await;
        }
        #[allow(unreachable_code)]
        Ok::<(), Error>(())
    };

    let outcome = tokio::time::timeout(config.duration, async {
        tokio::try_join!(run_nodes, network.run(), load, progress)
    })
    .await;
    if let Ok(Err(error)) = outcome {
        return Err(error);
    }

    let submitted = submitted.lock().await.clone();
    let mut chains = Vec::with_capacity(nodes.len());
    let mut reports = Vec::with_capacity(nodes.len());
    for node in &nodes {
        let snapshot = node.snapshot().await;
        let snapshot_imported = snapshot.blocks_imported;
        let chain = node.chain().read().await.clone();
        reports.push(NodeReport {
            snapshot,
            trunk: chain.trunk().len(),
            trunk_is_tall: chain.is_trunk_tall(),
            inclusion_rate: metrics::inclusion_rate(&chain, &submitted),
            duplicate_inclusions: metrics::duplicate_inclusions(&chain),
            stale_rate: metrics::stale_rate(snapshot_imported, chain.height()),
        });
        chains.push(chain);
    }
    let main_chains: Vec<Vec<String>> = chains.iter().map(Blockchain::main_chain_hashes).collect();

    Ok(SimulationReport {
        convergence: metrics::convergence_score(&main_chains),
        tip_agreement: metrics::tip_agreement(&main_chains),
        submitted: submitted.len(),
        nodes: reports,
        chains,
        config,
    })
}

async fn print_progress(nodes: &[Node], elapsed: Duration) {
    println!(
        "{}",
        format!("── t+{:>3}s ", elapsed.as_secs()).blue().bold()
    );
    for node in nodes {
        let s = node.snapshot().await;
        println!(
            "  node {:<2}  height {:>4}  tip {}  leaves {:>2}  orphans {:>2}  mempool {:>4} queued {:>4} in flight",
            s.id,
            s.height,
            crate::block::short(&s.tip).cyan(),
            s.leaves,
            s.orphans,
            s.mempool_queued,
            s.mempool_in_flight
        );
    }
}
