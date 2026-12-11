# forksim

[![CI](https://github.com/hridambasu/forksim/actions/workflows/ci.yml/badge.svg)](https://github.com/hridambasu/forksim/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](Cargo.toml)

**An asynchronous proof-of-work blockchain simulator in Rust.** `forksim` runs a network of
full nodes in one process, connects them through a simulated gossip network with latency and
packet loss, feeds them a steady stream of transactions and measures how quickly and how
completely they converge on a single chain.

Turn the knobs (node count, block interval, block size, latency, loss) and watch forks
appear, propagate and get resolved, with the numbers to show for it.

## Highlights

- **Role-based full node.** Each node is composed of six async roles (proposer, miner,
  verifier, synchronizer, mempool service, fork resolver), each a trait whose run loop is a
  provided method. The concrete node implements only the transport and storage operations.
- **Longest-chain fork choice** maintained incrementally on insert, with a hash tie-break that
  makes the result independent of block arrival order.
- **Simulated hash power.** Blocks carry real, verifiable SHA-256 proof of work, while block
  discovery is modelled as a Poisson process weighted by each node's hash share. Miners
  restart on the new tip whenever it changes.
- **Out-of-order delivery and catch-up.** Orphan blocks are parked until their parent
  arrives; missing parents are requested from peers, so late joiners resynchronise on their own.
- **Finality-depth pruning** of forks that can no longer win.
- **Mempool with in-flight tracking.** Transactions proposed in a block that lost the race
  are automatically retried until they are included or expire.
- **Measurements.** Convergence score, tip agreement, stale-block rate, inclusion rate and
  duplicate-inclusion checks, with pass/fail thresholds.
- **Tested.** 50+ tests: unit tests (including order-independence checks on random block
  trees), end-to-end simulations and a late-joiner sync test, all run in CI.

## Quick start

```sh
git clone https://github.com/hridambasu/forksim
cd forksim
cargo run --release
```

That runs five nodes for 60 seconds over a network with 12–70 ms latency and 0.5% loss.
Some variations:

```sh
# A hostile network: high latency, 5% loss, and every node's block tree at the end
cargo run --release -- --latency-ms 150-700 --drop-rate 0.05 --trees

# Faster blocks than the network can propagate: watch the stale rate climb
cargo run --release -- --block-interval-ms 250 --latency-ms 50-300

# More load than the chain can carry, then enough block space to carry it
cargo run --release -- --nodes 3 --tx-interval-ms 5
cargo run --release -- --nodes 3 --tx-interval-ms 5 --block-size 512

# Larger network, slower blocks
cargo run --release -- --nodes 12 --duration 180 --preset conservative
```

## Sample output

Every slot, each node reports its height, tip, number of leaves and mempool. Here nodes 0 and
2 have not yet heard of the block at height 15 the others are building on:

```text
── t+ 30s
  node 0   height   14  tip 00fd5fb5347081cd  leaves  1  orphans  0  mempool   11 queued   39 in flight
  node 1   height   15  tip 005979ded857c03a  leaves  1  orphans  0  mempool   10 queued   40 in flight
  node 2   height   14  tip 00fd5fb5347081cd  leaves  1  orphans  0  mempool   10 queued   41 in flight
  node 3   height   15  tip 005979ded857c03a  leaves  1  orphans  0  mempool   11 queued   40 in flight
  node 4   height   15  tip 005979ded857c03a  leaves  1  orphans  0  mempool    9 queued   39 in flight
```

The run ends with a summary and an acceptance check:

```text
Simulation summary
  nodes              5
  duration           60s (client stops at 56s)
  network            0.5% loss, 12-70 ms latency
  transactions       1120 submitted
  convergence score  1.0000
  tip agreement      5/5 nodes share the same tip
  stale blocks       0.0% on average

  node  height  leaves  trunk  mined  imported   stale  requests  included  dupes
     0      37       1     38      7        37    0.0%         1    100.0%      0
     1      37       1     38      8        37    0.0%         0    100.0%      0
     2      37       1     38      6        37    0.0%         0    100.0%      0
     3      37       1     38      6        37    0.0%         0    100.0%      0
     4      37       1     38     11        37    0.0%         0    100.0%      0

PASS  all acceptance thresholds met
```

With `--trees`, each node's block tree is printed with the main chain as a spine and forks
indented under the block they branch from. This is the end of node 0's tree after 30 seconds
of 500 ms blocks over a 150–700 ms, 5%-loss network:

```text
  24  00c431941e457417   18 txs
  25  002cdf03f1ca8b86   11 txs
  26  006959724e9a2833    9 txs
      ╰─   27  00f16beaeaafa070   20 txs  fork
  27  00ad0276d2351072   16 txs
      ╰─   28  00db71646932e6e1   14 txs  fork
  28  00a40b9b1a866f15   15 txs
  29  0031a09334108a9a   24 txs  ◀ tip
```

Nearly a third of the blocks in that run went stale, yet all five nodes still finished on the
same tip with every transaction included.

## How it works

```mermaid
flowchart LR
    client([client]) -- transactions --> net

    subgraph net ["gossip network (latency and loss per delivery)"]
        direction TB
        t1[transactions]
        t2[proposals]
        t3[blocks]
        t4[block requests / responses]
    end

    subgraph node ["full node (one of N)"]
        direction TB
        mp[MempoolService] --> pool[(mempool)]
        pool --> pr[Proposer]
        mi[Miner] --> ch[(block tree)]
        ve[Verifier] --> ch
        sy[Synchronizer] --> ch
        fr[ForkResolver] --> ch
    end

    t1 --> mp
    pr --> t2 --> mi
    mi --> t3 --> ve
    ve -- missing parent --> t4 --> sy
```

1. A client gossips transactions; every node's **mempool service** admits them.
2. Each **proposer** pops the oldest includable transactions and publishes a proposal.
3. Each **miner** merges the proposals it has received into a block template and "searches"
   for a block for an exponentially distributed time whose mean is the block interval divided
   by its hash share. If its tip changes first, it restarts on the new tip. When the search
   succeeds it seals the template with real proof of work, imports it and gossips it.
4. Each **verifier** validates incoming blocks (structure, slot, timestamp, proof of work) and
   inserts them into the block tree. A block whose parent is unknown becomes an orphan and the
   **synchronizer** requests the parent from peers.
5. The block tree tracks the tip under the longest-chain rule. Periodically the **fork
   resolver** prunes branches below the finality depth.
6. At the end, the simulation compares every node's main chain.

The [design notes](docs/DESIGN.md) cover each of these in depth, including why block
discovery is simulated rather than brute-forced, the fork-choice tie-break, the invariant
that prevents double inclusion and the limits of the model.

### Metrics

| Metric | Meaning |
|---|---|
| **convergence score** | One minus the normalised edit distance between every pair of main chains. `1.0` means all nodes agree. |
| **tip agreement** | How many nodes share the most common tip when the run ends. |
| **stale** | Fraction of the blocks a node accepted that are not on its final main chain: wasted work. |
| **included** | Fraction of client transactions on the node's main chain. |
| **dupes** | Transactions included twice on the main chain. Always expected to be zero. |
| **trunk** | Length of the main chain up to its first unresolved fork. |

A run passes when convergence is at least 0.9, every node includes at least 75% of
transactions, every node's trunk covers all but a logarithmic tail of its chain, and no
transaction is included twice. Use `--strict` to turn a failure into a non-zero exit code.

## Experiments

Some observations from single 60–90 second runs. Each run produces only a few dozen blocks,
so exact numbers vary noticeably between runs; repeat a configuration a few times before
drawing conclusions from small differences.

**Block interval against latency.** With five nodes over a 50–300 ms network, shortening the
target block interval from 1 s to 250 ms raised the stale-block rate from about 6% to about
20%. Blocks found while a competitor is still propagating are wasted, which is why
proof-of-work chains keep block intervals long relative to network latency.

**Throughput is block space.** Three nodes receiving 200 transactions per second with
128-transaction blocks included about 60% of them, matching capacity: 53 blocks × 128 ≈ 6,800 of
about 11,100. With `--block-size 512` the same load was fully included.

**Loss and latency are survivable.** At 150–700 ms latency, 5% loss and 500 ms blocks, about
30% of blocks went stale, but orphan handling and parent requests still brought every node to
the same tip.

## Command-line options

```text
Usage: forksim [OPTIONS]

  -n, --nodes <NODES>                  Number of full nodes [default: 5]
  -d, --duration <DURATION>            How long to run, in seconds [default: 60]
  -i, --tx-interval-ms <MS>            Milliseconds between client transactions [default: 50]
      --drain <SECS>                   Stop submitting this long before the end [default: two slots]
      --preset <fast|conservative>     Chain parameter preset [default: fast]
      --slot-secs <SECS>               Slot length
      --difficulty <N>                 Proof-of-work difficulty in leading hex zeros
      --block-interval-ms <MS>         Network-wide target time between blocks
      --block-size <N>                 Maximum transactions per block
      --finality-depth <N>             Blocks below the tip after which forks are pruned
      --drop-rate <P>                  Probability a single delivery is lost [default: 0.005]
      --latency-ms <MIN-MAX>           One-way latency range [default: 12-70]
      --perfect-network                Lossless, zero-latency network
  -q, --quiet                          Hide per-slot progress
      --trees                          Print every node's block tree at the end
      --strict                         Exit non-zero if the run misses its thresholds
      --no-color                       Disable colored output
```

Set `RUST_LOG=forksim=debug` to log rejected blocks, block requests and pruning, or
`forksim=trace` to also log every mined block.

### Presets

| Parameter | `fast` | `conservative` |
|---|---|---|
| block interval | 1 s | 8 s |
| slot | 2 s | 8 s |
| difficulty (hex zeros) | 2 | 4 |
| block size | 128 | 1,024 |
| transaction expiry / lookback | 8 s / 4 slots | 64 s / 8 slots |
| fork resolution | every 2 slots, depth 3 | every 2 slots, depth 6 |

## Using the library

```rust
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
```

This program is in [`examples/custom_network.rs`](examples/custom_network.rs); run it with
`cargo run --release --example custom_network`.

The building blocks are usable on their own too: `Blockchain` is a synchronous block tree
with fork choice and pruning, `Node` can be driven role by role, and `Network` can connect
any number of nodes.

## Project layout

```text
src/
├── main.rs         command-line interface
├── lib.rs          crate root and re-exports
├── transaction.rs  transactions and contract-call payloads
├── block.rs        blocks, transaction root, proof of work
├── validation.rs   stateless block checks
├── params.rs       chain parameters, presets and invariants
├── chain.rs        block tree, fork choice, orphans, pruning
├── mempool.rs      FIFO pool with in-flight tracking
├── node.rs         role traits and the channel-based full node
├── network.rs      in-process gossip hub with latency and loss
├── client.rs       transaction submitters
├── simulation.rs   end-to-end runs and reports
├── metrics.rs      convergence, inclusion and stale-rate metrics
└── render.rs       terminal block-tree renderer
tests/
├── simulation.rs   single-node, realistic and lossy network runs
└── sync.rs         a late joiner catching up through block requests
examples/
└── custom_network.rs  driving a simulation from code
docs/
└── DESIGN.md       design notes and limitations
```

## Development

```sh
cargo test                                   # unit and integration tests (about a minute)
cargo test --lib                             # unit tests only (seconds)
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The integration tests run real simulations for 15–30 seconds each.

## License

Released under the [MIT License](LICENSE).
