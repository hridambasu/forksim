//! Runs a custom simulation through the library API.
//!
//! ```sh
//! cargo run --release --example custom_network
//! ```

use forksim::simulation::{self, SimulationConfig, Thresholds};
use forksim::{ChainParams, NetworkConditions};
use std::time::Duration;

#[tokio::main]
async fn main() -> forksim::Result<()> {
    let report = simulation::run(SimulationConfig {
        nodes: 8,
        duration: Duration::from_secs(90),
        network: NetworkConditions {
            drop_rate: 0.02,
            min_latency_ms: 40,
            max_latency_ms: 250,
        },
        params: ChainParams {
            block_interval_ms: 500,
            ..ChainParams::fast()
        },
        ..SimulationConfig::default()
    })
    .await?;

    println!("{report}");
    report.check(&Thresholds::default())
}
