//! Command-line front end for running simulations.

use clap::{Parser, ValueEnum};
use colored::Colorize;
use forksim::render::render_tree;
use forksim::simulation::{self, SimulationConfig, Thresholds};
use forksim::{ChainParams, NetworkConditions};
use std::process::ExitCode;
use std::time::Duration;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Preset {
    /// One-second blocks, two-second slots and trivial difficulty, for local runs.
    Fast,
    /// Eight-second blocks and slots, higher difficulty and larger blocks.
    Conservative,
}

/// Simulate a proof-of-work network and measure how well the nodes agree.
#[derive(Debug, Parser)]
#[command(name = "forksim", version, about, long_about = None)]
struct Cli {
    /// Number of full nodes.
    #[arg(short, long, default_value_t = 5)]
    nodes: usize,

    /// How long to run, in seconds.
    #[arg(short, long, default_value_t = 60)]
    duration: u64,

    /// Milliseconds between client transactions.
    #[arg(short = 'i', long, default_value_t = 50)]
    tx_interval_ms: u64,

    /// Seconds before the end at which the client stops submitting.
    /// Defaults to two slots.
    #[arg(long)]
    drain: Option<u64>,

    /// Chain parameter preset; individual flags below override it.
    #[arg(long, value_enum, default_value_t = Preset::Fast)]
    preset: Preset,

    /// Slot length in seconds.
    #[arg(long)]
    slot_secs: Option<u64>,

    /// Proof-of-work difficulty in leading hex zeros.
    #[arg(long)]
    difficulty: Option<usize>,

    /// Network-wide target time between blocks, in milliseconds.
    #[arg(long)]
    block_interval_ms: Option<u64>,

    /// Maximum transactions per block.
    #[arg(long)]
    block_size: Option<usize>,

    /// Blocks below the tip after which forks are pruned.
    #[arg(long)]
    finality_depth: Option<u64>,

    /// Probability that a single message delivery is lost.
    #[arg(long, default_value_t = 0.005)]
    drop_rate: f64,

    /// One-way latency range in milliseconds, as MIN-MAX.
    #[arg(long, default_value = "12-70", value_parser = parse_range)]
    latency_ms: (u64, u64),

    /// Use a lossless, zero-latency network (overrides --drop-rate and --latency-ms).
    #[arg(long)]
    perfect_network: bool,

    /// Hide the per-slot progress lines.
    #[arg(short, long)]
    quiet: bool,

    /// Print every node's block tree at the end.
    #[arg(long)]
    trees: bool,

    /// Exit with a failure status if the run misses the acceptance thresholds.
    #[arg(long)]
    strict: bool,

    /// Disable colored output.
    #[arg(long)]
    no_color: bool,
}

fn parse_range(text: &str) -> Result<(u64, u64), String> {
    let (low, high) = text
        .split_once('-')
        .ok_or_else(|| format!("expected MIN-MAX, got `{text}`"))?;
    let parse = |part: &str| {
        part.trim()
            .parse::<u64>()
            .map_err(|err| format!("`{part}`: {err}"))
    };
    let (low, high) = (parse(low)?, parse(high)?);
    if low > high {
        return Err(format!("minimum {low} is greater than maximum {high}"));
    }
    Ok((low, high))
}

impl Cli {
    fn config(&self) -> SimulationConfig {
        let mut params = match self.preset {
            Preset::Fast => ChainParams::fast(),
            Preset::Conservative => ChainParams::conservative(),
        };
        if let Some(slot_secs) = self.slot_secs {
            params.slot_secs = slot_secs;
        }
        if let Some(difficulty) = self.difficulty {
            params.difficulty = difficulty;
        }
        if let Some(interval) = self.block_interval_ms {
            params.block_interval_ms = interval;
        }
        if let Some(block_size) = self.block_size {
            params.block_size = block_size;
        }
        if let Some(depth) = self.finality_depth {
            params.finality_depth = depth;
        }

        let network = if self.perfect_network {
            NetworkConditions::perfect()
        } else {
            NetworkConditions {
                drop_rate: self.drop_rate,
                min_latency_ms: self.latency_ms.0,
                max_latency_ms: self.latency_ms.1,
            }
        };

        SimulationConfig {
            nodes: self.nodes,
            duration: Duration::from_secs(self.duration),
            transaction_interval: Duration::from_millis(self.tx_interval_ms.max(1)),
            drain: Duration::from_secs(self.drain.unwrap_or(2 * params.slot_secs)),
            params,
            network,
            progress: !self.quiet,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.no_color {
        colored::control::set_override(false);
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();

    if !(0.0..=1.0).contains(&cli.drop_rate) {
        eprintln!("error: --drop-rate must be between 0 and 1");
        return ExitCode::FAILURE;
    }

    let report = match simulation::run(cli.config()).await {
        Ok(report) => report,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };

    if cli.trees {
        for (id, chain) in report.chains.iter().enumerate() {
            println!("\n{}", format!("Node {id}").magenta().bold().underline());
            print!("{}", render_tree(chain));
        }
    }

    println!("\n{report}");
    match report.check(&Thresholds::default()) {
        Ok(()) => {
            println!("\n{}", "PASS  all acceptance thresholds met".green().bold());
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("\n{}", format!("FAIL  {error}").red().bold());
            if cli.strict {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_latency_ranges() {
        assert_eq!(parse_range("12-70"), Ok((12, 70)));
        assert_eq!(parse_range("0-0"), Ok((0, 0)));
        assert!(parse_range("70-12").is_err());
        assert!(parse_range("fast").is_err());
    }

    #[test]
    fn cli_is_well_formed() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
