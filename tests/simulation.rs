//! End-to-end simulations. Each runs for real wall-clock time.

use forksim::simulation::{self, SimulationConfig, Thresholds};
use forksim::{ChainParams, NetworkConditions};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn single_node_includes_every_transaction() {
    let report = simulation::run(SimulationConfig {
        nodes: 1,
        duration: Duration::from_secs(15),
        transaction_interval: Duration::from_millis(75),
        network: NetworkConditions::perfect(),
        ..SimulationConfig::default()
    })
    .await
    .unwrap();

    println!("{report}");
    report.check(&Thresholds::default()).unwrap();
    let node = &report.nodes[0];
    assert!(
        node.snapshot.height > 5,
        "chain barely grew: {}",
        node.snapshot.height
    );
    assert!(report.chains[0].is_resolved(), "a lone miner never forks");
}

#[tokio::test(flavor = "multi_thread")]
async fn network_converges_on_one_chain() {
    let report = simulation::run(SimulationConfig {
        nodes: 5,
        duration: Duration::from_secs(30),
        transaction_interval: Duration::from_millis(50),
        network: NetworkConditions::realistic(),
        ..SimulationConfig::default()
    })
    .await
    .unwrap();

    println!("{report}");
    report.check(&Thresholds::default()).unwrap();
    assert!(
        report.convergence > 0.95,
        "convergence {}",
        report.convergence
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn lossy_network_still_converges() {
    let report = simulation::run(SimulationConfig {
        nodes: 5,
        duration: Duration::from_secs(30),
        transaction_interval: Duration::from_millis(50),
        network: NetworkConditions {
            drop_rate: 0.05,
            min_latency_ms: 100,
            max_latency_ms: 400,
        },
        params: ChainParams::fast(),
        ..SimulationConfig::default()
    })
    .await
    .unwrap();

    println!("{report}");
    report.check(&Thresholds::default()).unwrap();
}
