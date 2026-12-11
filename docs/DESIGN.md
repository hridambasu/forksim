# Design notes

This document explains the main decisions behind `forksim`, the trade-offs they involve and
what the simulator deliberately leaves out.

## Goals

`forksim` exists to make the behaviour of a Nakamoto-style chain observable on one machine:
how often nodes fork, how quickly they reconverge, and what network latency, packet loss,
block interval and block size do to those numbers. Everything is in-process and runs in real
time, so a run of a minute or two is enough to see the effects.

Non-goals: transaction execution, signature checking, economic incentives and peer-to-peer
topology. Each is discussed under [limitations](#limitations).

## A node is a set of roles

A full node is written as six small traits rather than one large type:

| Trait            | Loop                                                                    |
|------------------|-------------------------------------------------------------------------|
| `Proposer`       | pop transactions from the mempool, publish proposals                    |
| `Miner`          | merge proposals into a template, mine it on the tip, publish the block  |
| `Verifier`       | validate incoming blocks, insert them, request missing parents          |
| `Synchronizer`   | answer block requests, import responses                                 |
| `MempoolService` | admit gossiped transactions, requeue stale in-flight ones               |
| `ForkResolver`   | prune forks below the finality depth                                    |

Each trait declares the operations it needs and provides its `run_*` loop as a default
method, so the control flow of a role reads top to bottom in one place while the transport
and storage details live in the implementation. `FullNode::run` joins every loop with
`try_join!`; a failure in any role (in practice a closed channel) stops the node.

The concrete `Node` implements all six roles over channels. Swapping in a different transport
or a mock for testing means implementing the narrow trait methods, not rewriting the loops.

### Shared state and locking

A node shares its chain behind a `tokio::sync::RwLock` and its mempool behind a `Mutex`. No
code path holds one of these locks while acquiring the other, and none holds a lock across
a network send, which rules out lock-order deadlocks between roles. Mining, the only CPU-bound
step, runs on a blocking thread via `spawn_blocking`.

Chain parameters are immutable and shared as `Arc<ChainParams>`, so reading them never
contends with anything.

## Blocks and proof of work

A block header commits to the timestamp, slot, parent hash, a transaction root and the
nonce. The transaction root is a SHA-256 hash over the hashes of the block's transactions
(which are kept in a `BTreeSet`, so their order is canonical). Mining therefore rehashes only
the header for each nonce rather than every transaction.

Difficulty is the number of leading hex zeros in the header hash, so each unit of difficulty
multiplies the expected work by 16. Verification recomputes the hash from the block's
contents and checks the prefix; a block whose stored hash merely *looks* right fails the
first check.

### Simulated hash power

Real proof of work at a meaningful difficulty would make a laptop simulation either very slow
or dominated by CPU scheduling noise. Instead, difficulty is kept low so blocks still carry
genuine, verifiable work, and *when* a node finds a block is modelled separately.

Block discovery in proof of work is a Poisson process: each hash is an independent trial, so
the waiting time to the next success is exponentially distributed and memoryless. A node
holding share `s` of the network's hash power, with a network-wide target interval `T`,
waits `Exp(mean = T / s)` before its block is "found". The first of `n` equal miners to
succeed then arrives after `Exp(mean = T)`, which is exactly the network-wide behaviour of a
real chain.

Memorylessness is also what makes restarts correct. When a miner's tip changes mid-search it
abandons its template and samples a fresh delay on the new tip; because the exponential
distribution has no memory, that is statistically identical to a real miner switching its
template and continuing to hash.

## Fork choice

The tip is the block with the greatest height. Ties go to the lexicographically smallest
hash.

The tie-break matters more than it looks. A common alternative is "first seen wins", which
makes the outcome depend on arrival order, and different nodes see different orders. With a
hash-based tie-break, any two nodes that hold the same set of blocks select the same tip,
whatever order those blocks arrived in. This is checked by a property-style test that inserts
random block trees in shuffled order and compares the resulting main chains.

The tip is maintained incrementally. Inserting a block can only create one new candidate (the
block itself, plus any orphans it connects), so the chain compares each newly attached block
against the current tip in constant time instead of rescanning all leaves.

Height is used rather than accumulated work because difficulty is fixed. With a difficulty
adjustment, the same structure would compare cumulative work instead.

## Orphans and synchronisation

A block can arrive before its parent: latency is sampled per delivery, so messages reorder,
and some deliveries are dropped. Such blocks are parked in an orphan pool keyed by the
missing parent's hash, and the node broadcasts a request for that parent. Any peer holding
the parent answers, and when the parent is inserted the chain attaches every orphan waiting
on it, recursively.

Requests are rate-limited per hash (one per slot), so a burst of orphans with the same
missing parent does not flood the network. The orphan pool is capped, evicting its oldest
entries, and pruning discards orphans older than the finalized block.

A node that was offline catches up the same way: the first new block it hears about is an
orphan, its parent arrives as an orphan too, and the requests walk backwards until they reach
a block the node already has. The `late_joiner_catches_up_through_block_requests` test
exercises this path.

## Finality and pruning

Every few slots a node prunes forks that can no longer win. With finality depth `k`, the main
chain block at height `tip - k` is treated as final. Any branch that forks off at or below
that height is removed; branches that fork above it are kept, because a short competing
branch near the tip may still overtake the current one.

The *trunk* is the prefix of the main chain from genesis up to the first block with more than
one child. After pruning, everything below the finalized block is trunk, so a healthy node's
trunk covers all but the last few blocks. The simulation checks this with
`trunk >= main - 2 * floor(log2(main))`.

## Transaction lifecycle

```text
client ──gossip──▶ mempool queue ──pop──▶ in flight ──▶ proposal ──▶ block template ──▶ block
                        ▲                     │
                        └──── requeue after ──┘
                             mempool_reentry_secs
```

* **Admission.** Gossiped transactions are deduplicated and expired ones are refused.
* **Proposal.** The proposer pops the oldest transactions, drops any that expired or are
  already on the main chain, and publishes a proposal.
* **In flight.** Popped transactions are not deleted: a proposal can lose to another node's
  block. Transactions that have been in flight for `mempool_reentry_secs` go back to the
  front of the queue and are proposed again.
* **Template.** A miner merges every proposal waiting for it into one template, keeping the
  oldest includable transactions up to the block size, and refreshes the template with any
  proposals that arrive while it is mining.

Two parameters must agree for transactions never to be included twice. Checking whether a
transaction is already on chain walks back `query_slots` slots from the tip, and a
transaction can only be included while it is younger than `transaction_expiry_secs`. If the
expiry were longer than the lookback window, a transaction could age out of the duplicate
check while still being includable. `ChainParams::validate` rejects that configuration, and
every simulation counts duplicate inclusions as a failure.

## Network model

Each gossip topic (proposals, blocks, block requests, block responses, transactions) is a
hub: nodes publish to a shared ingress channel and the hub relays every message to every
subscriber, the sender included. Every individual delivery is dropped with probability
`drop_rate`, otherwise delayed by a latency drawn uniformly from the configured range. Because
deliveries are independent, two nodes can see two messages in opposite orders.

A fresh node's ports are loopbacks, so a single node runs without any network at all, and the
unit tests exercise roles directly against their own inboxes.

## Measuring convergence

* **Convergence score.** For every pair of nodes, the edit distance between their main chains
  is normalised by the longer chain's length, the largest distance two chains can have. The
  score is one minus the summed ratio: `1.0` when all nodes agree, `0.0` when chains share
  nothing. Because main chains share long prefixes, the score is forgiving of disagreement at
  the tip: two 40-block chains that differ only in their last block score `0.975`.
* **Tip agreement.** The fraction of nodes sharing the most common tip. This is the strict
  counterpart to the convergence score: it only measures agreement at the moment the run ends.
* **Stale rate.** The fraction of blocks a node accepted that are not on its final main chain.
  This is the classic orphan rate and is the most direct measure of wasted work.
* **Inclusion rate.** The fraction of client transactions on a node's main chain at the end.

## Effects worth exploring

**Block interval versus latency.** The probability that a block is still propagating when a
competing block is found is roughly `latency / interval`. Shrinking `--block-interval-ms`
towards the network latency raises the stale rate sharply; this is the core reason
proof-of-work chains choose long block intervals.

**Block size.** Larger blocks raise throughput, since capacity is `block_size / interval`
transactions per second, and fewer, fuller blocks are needed for the same load. In a real
network larger blocks also take longer to transmit and validate, which widens the window in
which competing blocks appear. The simulator's latency does not grow with message size, so
here larger blocks are almost free; adding a bandwidth term to the network model would
expose the trade-off.

**Genesis.** Every node constructs the same genesis block locally, and validation refuses any
parentless block from the network. Without a shared, fixed root, two nodes could each accept
a different first block and would have no common ancestor to converge on.

## Limitations

* **No execution or signatures.** Transactions carry contract-call payloads that are hashed and
  gossiped but never executed, and signatures are random bytes. Validity is about structure
  and proof of work only.
* **Full-mesh broadcast.** Every message reaches every node through one hub. There is no peer
  selection, partial connectivity or eclipse scenario.
* **Fixed difficulty.** There is no difficulty adjustment; the block rate is set directly.
* **Honest miners only.** Selfish mining, withholding and invalid-block flooding are not
  modelled, although the role traits make adversarial miners straightforward to add.
* **Size-independent latency.** Message delay does not depend on message size.
