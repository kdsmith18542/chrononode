//! Lucky Lode dormancy: a wallet that spends its coins is active.
//!
//! UTXO inputs name `txid:vout`, not addresses, so before these checks a
//! wallet that was paid long ago and emptied recently still read as dormant.

use std::sync::Arc;

use chrononode_cli::index::sqlite::{ArchivedBlockInsert, SqliteIndex};
use chrononode_cli::index::IndexBackend;
use chrononode_core::ChronoTx;
use tempfile::TempDir;

const CHAIN: &str = "luckylode";
const WALLET: &str = "LWatchedWalletAddressxxxxxxxxxxxxx";

async fn setup(tmp: &TempDir) -> Arc<SqliteIndex> {
    let index = Arc::new(SqliteIndex::open(&tmp.path().join("ll.db")).await.unwrap());
    index
        .register_chain(CHAIN, CHAIN, "luckylode", "Utxo")
        .await
        .unwrap();
    index
}

async fn archive(index: &SqliteIndex, height: u64, txs: Vec<ChronoTx>) {
    let hash = [height as u8; 32];
    let prev = [(height - 1) as u8; 32];
    let hash_hex = hex::encode(hash);
    index
        .archive_block_atomic(
            &ArchivedBlockInsert {
                chain_id: CHAIN,
                height,
                block_hash: &hash,
                block_hash_hex: &hash_hex,
                prev_hash: &prev,
                storage_backend: "local_fs",
                storage_pointer: &format!("ptr-{height}"),
                timestamp: 1_700_000_000 + height,
                byte_size: 100,
            },
            &txs,
            &[],
        )
        .await
        .unwrap();
    index.update_ingest_state(CHAIN, height).await.unwrap();
}

fn tx(hash: u8, vin: serde_json::Value, outputs: &[&str]) -> ChronoTx {
    let vout: Vec<_> = outputs
        .iter()
        .enumerate()
        .map(|(n, addr)| {
            serde_json::json!({ "value": 1.0, "n": n, "scriptPubKey": { "addresses": [addr] } })
        })
        .collect();
    ChronoTx {
        tx_hash: vec![hash; 32],
        sender: b"outpoint".to_vec(),
        recipient: outputs
            .first()
            .map(|a| a.as_bytes().to_vec())
            .unwrap_or_default(),
        amount: 100_000_000,
        nonce: 0,
        payload: vec![],
        gas_limit: 0,
        gas_used: 0,
        extra_data: serde_json::to_vec(&serde_json::json!({ "vin": vin, "vout": vout })).unwrap(),
    }
}

/// Paid at block 10, spent at block 500: last seen must be 500, not 10.
async fn paid_then_spent(index: &SqliteIndex) {
    let funding = tx(0xaa, serde_json::json!([{ "coinbase": "03" }]), &[WALLET]);
    archive(index, 10, vec![funding]).await;
    archive(index, 11, vec![]).await;
    let spend = tx(
        0xbb,
        serde_json::json!([{ "txid": hex::encode([0xaa; 32]), "vout": 0 }]),
        &["LSomeoneElsexxxxxxxxxxxxxxxxxxxxxx"],
    );
    archive(index, 500, vec![spend]).await;
}

#[tokio::test]
async fn spending_counts_as_activity_for_last_seen() {
    let tmp = TempDir::new().unwrap();
    let index = setup(&tmp).await;
    paid_then_spent(&index).await;

    let (height, tx_hash) = index.get_last_seen(CHAIN, WALLET).await.unwrap().unwrap();
    assert_eq!(
        height, 500,
        "the spend at 500 is the wallet's last activity"
    );
    assert_eq!(
        tx_hash,
        hex::encode([0xbb; 32]),
        "points at the spending tx"
    );
}

#[tokio::test]
async fn spent_outpoint_resolves_to_its_owner() {
    let tmp = TempDir::new().unwrap();
    let index = setup(&tmp).await;
    paid_then_spent(&index).await;

    let owner = index
        .get_utxo_address(CHAIN, &hex::encode([0xaa; 32]), 0)
        .await
        .unwrap();
    assert_eq!(owner.as_deref(), Some(WALLET));
    assert_eq!(
        index
            .get_utxo_address(CHAIN, &hex::encode([0xaa; 32]), 7)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn proof_inputs_name_the_spending_wallet() {
    let tmp = TempDir::new().unwrap();
    let index = setup(&tmp).await;
    paid_then_spent(&index).await;

    let spend = tx(
        0xbb,
        serde_json::json!([{ "txid": hex::encode([0xaa; 32]), "vout": 0 }]),
        &[
            "LSomeoneElsexxxxxxxxxxxxxxxxxxxxxx",
            "LChangexxxxxxxxxxxxxxxxxxxxxxxxxxx",
        ],
    );
    let summaries = chrononode_cli::proof_inputs::tx_summaries(index.as_ref(), CHAIN, &spend)
        .await
        .unwrap();
    assert!(
        summaries.iter().any(|s| s.sender == WALLET),
        "the guest must see the wallet as a sender of its spend"
    );
    assert!(summaries
        .iter()
        .any(|s| s.recipient == "LChangexxxxxxxxxxxxxxxxxxxxxxxxxxx"));
    // Lucky Lode addresses stay readable, not hex.
    assert_eq!(summaries[0].recipient, "LSomeoneElsexxxxxxxxxxxxxxxxxxxxxx");
}
