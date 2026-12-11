//! A node that joins late must fetch the history it missed from its peers.

use forksim::client::{Client, NetworkClient};
use forksim::node::FullNode;
use forksim::{ChainParams, Network, NetworkConditions, Node, Transaction};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn late_joiner_catches_up_through_block_requests() {
    let params = Arc::new(ChainParams::fast());
    let mut network = Network::new(NetworkConditions {
        drop_rate: 0.0,
        min_latency_ms: 5,
        max_latency_ms: 20,
    });
    let mut veteran = Node::new(0, params.clone());
    let mut newcomer = Node::new(1, params.clone());
    network.connect(&mut veteran);
    network.connect(&mut newcomer);

    let client = NetworkClient::new(network.transaction_sender());
    let relay = tokio::spawn(network.run());
    let load = tokio::spawn(async move {
        loop {
            let transaction = Transaction::random_now(&mut rand::thread_rng());
            client.submit(transaction).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });

    // Phase one: only the veteran runs and builds history.
    let veteran_task = tokio::spawn({
        let veteran = veteran.clone();
        async move { veteran.run().await }
    });
    tokio::time::sleep(Duration::from_secs(8)).await;
    let history = veteran.chain().read().await.height();
    assert!(history >= 3, "veteran only reached height {history}");

    // The newcomer was offline: everything gossiped so far never reached it.
    let ports = newcomer.ports();
    while ports.blocks.try_recv().is_some() {}
    while ports.proposals.try_recv().is_some() {}
    while ports.transactions.try_recv().is_some() {}
    while ports.block_requests.try_recv().is_some() {}
    while ports.block_responses.try_recv().is_some() {}
    assert_eq!(newcomer.chain().read().await.height(), 0);

    // Phase two: the newcomer comes online and hears about new blocks.
    let newcomer_task = tokio::spawn({
        let newcomer = newcomer.clone();
        async move { newcomer.run().await }
    });
    tokio::time::sleep(Duration::from_secs(6)).await;

    let veteran_chain = veteran.chain().read().await.main_chain_hashes();
    let newcomer_chain = newcomer.chain().read().await.main_chain_hashes();
    let newcomer_stats = newcomer.snapshot().await;

    for task in [veteran_task, newcomer_task] {
        task.abort();
    }
    load.abort();
    relay.abort();

    assert!(
        newcomer_stats.blocks_requested > 0,
        "the newcomer should have requested missing blocks"
    );
    assert!(
        newcomer_chain.len() as u64 > history,
        "newcomer reached height {} but history was {history}",
        newcomer_chain.len() - 1
    );
    // Both nodes agree on everything except possibly the block mined in the last moments.
    let shared = newcomer_chain
        .iter()
        .zip(&veteran_chain)
        .take_while(|(a, b)| a == b)
        .count();
    assert!(
        shared + 1 >= veteran_chain.len().min(newcomer_chain.len()),
        "chains diverge after {shared} blocks"
    );
}
