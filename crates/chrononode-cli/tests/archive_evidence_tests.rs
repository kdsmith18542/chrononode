use std::sync::Arc;

use chrononode_cli::archive_evidence::ArchiveAddressEvidence;
use chrononode_cli::index::sqlite::{ArchivedBlockInsert, SqliteIndex};
use chrononode_core::address_evidence::AddressEvidenceAdapter;
use chrononode_core::ChronoTx;
use tempfile::TempDir;

async fn setup_index(tmp: &TempDir) -> Arc<SqliteIndex> {
    let db_path = tmp.path().join("test_evidence.db");
    Arc::new(SqliteIndex::open(&db_path).await.unwrap())
}

async fn register_chain(index: &SqliteIndex, chain: &str) {
    index
        .register_chain(chain, chain, "mock", "Utxo")
        .await
        .unwrap();
}

/// Archive a block through the real ingest path (block row + txs + UTXO
/// set in one transaction) and advance the ingest tip.
async fn archive_block(
    index: &SqliteIndex,
    chain: &str,
    height: u64,
    timestamp: u64,
    txs: Vec<ChronoTx>,
) {
    let hash = [height as u8; 32];
    let prev = [(height - 1) as u8; 32];
    let hash_hex = hex::encode(hash);
    index
        .archive_block_atomic(
            &ArchivedBlockInsert {
                chain_id: chain,
                height,
                block_hash: &hash,
                block_hash_hex: &hash_hex,
                prev_hash: &prev,
                storage_backend: "local_fs",
                storage_pointer: &format!("ptr-{height}"),
                timestamp,
                byte_size: 100,
            },
            &txs,
            &[],
        )
        .await
        .unwrap();
    index.update_ingest_state(chain, height).await.unwrap();
}

/// luckylode-style coinbase: recipient is the UTF-8 address bytes, and the
/// tx extra_data carries verusd `vin`/`vout` JSON with `addresses[]`.
fn luckylode_coinbase(tx_hash: u8, recipient: &str, value: f64) -> ChronoTx {
    let extra = serde_json::json!({
        "vin": [{ "coinbase": "03...", "sequence": 4294967295u64 }],
        "vout": [
            { "value": value, "n": 0,
              "scriptPubKey": { "addresses": [recipient] } }
        ]
    });
    ChronoTx {
        tx_hash: vec![tx_hash; 32],
        sender: b"coinbase".to_vec(),
        recipient: recipient.as_bytes().to_vec(),
        amount: (value * 100_000_000.0).round() as u64,
        nonce: 0,
        payload: vec![],
        gas_limit: 0,
        gas_used: 0,
        extra_data: serde_json::to_vec(&extra).unwrap(),
    }
}

/// Batched payout: the tx-level recipient is the first output while the
/// watched address lands in a later vout (pool payouts, jackpot claims).
fn luckylode_batch(tx_hash: u8, first: &str, later: &[(&str, f64)]) -> ChronoTx {
    let mut vout = vec![serde_json::json!(
        { "value": 1.0, "n": 0,
          "scriptPubKey": { "addresses": [first] } }
    )];
    for (i, (addr, value)) in later.iter().enumerate() {
        vout.push(serde_json::json!(
            { "value": value, "n": i + 1,
              "scriptPubKey": { "addresses": [addr] } }
        ));
    }
    let extra = serde_json::json!({
        "vin": [{ "txid": "00".repeat(32), "vout": 0, "sequence": 4294967295u64 }],
        "vout": vout,
    });
    ChronoTx {
        tx_hash: vec![tx_hash; 32],
        sender: b"poolwallet".to_vec(),
        recipient: first.as_bytes().to_vec(),
        amount: 100_000_000,
        nonce: 0,
        payload: vec![],
        gas_limit: 0,
        gas_used: 0,
        extra_data: serde_json::to_vec(&extra).unwrap(),
    }
}

/// baals-style tx: sender/recipient are raw hex-decoded bytes.
fn baals_tx(tx_hash: u8, from: &str, to: &str, amount: u64) -> ChronoTx {
    ChronoTx {
        tx_hash: vec![tx_hash; 32],
        sender: hex::decode(from).unwrap(),
        recipient: hex::decode(to).unwrap(),
        amount,
        nonce: 0,
        payload: vec![],
        gas_limit: 0,
        gas_used: 0,
        extra_data: vec![],
    }
}

#[tokio::test]
async fn luckylode_summary_and_utxos_from_archive() {
    let tmp = TempDir::new().unwrap();
    let index = setup_index(&tmp).await;
    register_chain(&index, "luckylode").await;
    archive_block(
        &index,
        "luckylode",
        1,
        1_700_000_000,
        vec![luckylode_coinbase(0xaa, "RAddrFinder", 1.2)],
    )
    .await;
    archive_block(&index, "luckylode", 2, 1_700_000_100, vec![]).await;

    let evidence = ArchiveAddressEvidence::new("luckylode", index.clone());
    let summary = evidence
        .get_address_summary("RAddrFinder")
        .await
        .expect("summary");

    assert_eq!(summary.chain_id, "luckylode");
    assert_eq!(summary.tx_count, 1);
    assert_eq!(summary.last_seen_block, Some(1));
    assert_eq!(summary.balance_satoshis, 120_000_000); // 1.2 coins from the UTXO set
    assert_eq!(summary.last_txid.as_deref(), Some(&"aa".repeat(32)[..]));

    let utxos = evidence.get_utxos("RAddrFinder").await.expect("utxos");
    assert_eq!(utxos.len(), 1);
    assert_eq!(utxos[0].value_satoshis, 120_000_000);
    assert_eq!(utxos[0].vout, 0);
}

#[tokio::test]
async fn luckylode_txs_and_activity() {
    let tmp = TempDir::new().unwrap();
    let index = setup_index(&tmp).await;
    register_chain(&index, "luckylode").await;
    archive_block(
        &index,
        "luckylode",
        1,
        1_700_000_000,
        vec![luckylode_coinbase(0xaa, "RAddrFinder", 1.0)],
    )
    .await;
    archive_block(
        &index,
        "luckylode",
        2,
        1_700_000_100,
        vec![luckylode_coinbase(0xbb, "RAddrFinder", 2.0)],
    )
    .await;

    let evidence = ArchiveAddressEvidence::new("luckylode", index.clone());

    let txs = evidence
        .get_address_txs("RAddrFinder", 10)
        .await
        .expect("txs");
    assert_eq!(txs.len(), 2);
    // Newest first.
    assert_eq!(txs[0].txid, "bb".repeat(32));
    assert_eq!(txs[0].block_height, Some(2));
    assert_eq!(txs[0].value_satoshis, 200_000_000); // incoming
    assert_eq!(txs[1].value_satoshis, 100_000_000);

    let activity = evidence
        .get_last_activity("RAddrFinder")
        .await
        .expect("activity");
    let activity = activity.expect("has activity");
    assert_eq!(activity.last_seen_block, Some(2));
    assert_eq!(activity.last_txid.as_deref(), Some(&"bb".repeat(32)[..]));
    assert_eq!(activity.last_seen_timestamp, Some(1_700_000_100));
    assert_eq!(activity.current_height, 2);

    // Activity after the first tx resolves to the second.
    let newer = evidence
        .get_activity_after("RAddrFinder", &"aa".repeat(32))
        .await
        .expect("after")
        .expect("newer activity exists");
    assert_eq!(newer.last_seen_block, Some(2));
}

#[tokio::test]
async fn luckylode_transfer_verification() {
    let tmp = TempDir::new().unwrap();
    let index = setup_index(&tmp).await;
    register_chain(&index, "luckylode").await;
    archive_block(
        &index,
        "luckylode",
        1,
        1_700_000_000,
        vec![luckylode_coinbase(0xaa, "RAddrFinder", 1.0)],
    )
    .await;

    let evidence = ArchiveAddressEvidence::new("luckylode", index.clone());

    let good = evidence
        .verify_transfer_tx(&"aa".repeat(32), "RAddrFinder")
        .await
        .expect("verify");
    assert!(good.confirmed);
    assert!(good.matched_expected_to);
    assert_eq!(good.amount_satoshis, 100_000_000);

    let bad = evidence
        .verify_transfer_tx(&"aa".repeat(32), "RSomeoneElse")
        .await
        .expect("verify");
    assert!(bad.confirmed);
    assert!(!bad.matched_expected_to);

    let missing = evidence
        .verify_transfer_tx(&"ff".repeat(32), "RAddrFinder")
        .await
        .expect("verify");
    assert!(!missing.confirmed);
}

#[tokio::test]
async fn baals_hex_addresses_match_via_index_keys() {
    let tmp = TempDir::new().unwrap();
    let index = setup_index(&tmp).await;
    register_chain(&index, "baals").await;
    // baals wire addresses are hex strings; the adapter stores the decoded
    // bytes and the index hex-encodes them again.
    archive_block(
        &index,
        "baals",
        1,
        1_700_000_000,
        vec![baals_tx(0x11, "aabbcc", "ddeeff", 500)],
    )
    .await;

    let evidence = ArchiveAddressEvidence::new("baals", index.clone());

    // Lookup by 0x-prefixed uppercase hex must still hit the lowercase index key.
    let summary = evidence
        .get_address_summary("0xdDeEfF")
        .await
        .expect("summary");
    assert_eq!(summary.tx_count, 1);

    let txs = evidence.get_address_txs("0xdDeEfF", 5).await.expect("txs");
    assert_eq!(txs.len(), 1);
    assert_eq!(txs[0].value_satoshis, 500); // incoming

    let activity = evidence
        .get_last_activity("0xdDeEfF")
        .await
        .expect("activity");
    assert!(activity.is_some());
}

#[tokio::test]
async fn activity_log_takes_precedence() {
    let tmp = TempDir::new().unwrap();
    let index = setup_index(&tmp).await;
    register_chain(&index, "luckylode").await;
    archive_block(
        &index,
        "luckylode",
        1,
        1_700_000_000,
        vec![luckylode_coinbase(0xaa, "RAddrFinder", 1.0)],
    )
    .await;
    archive_block(&index, "luckylode", 2, 1_700_000_100, vec![]).await;
    // Dormancy scanner recorded newer activity for the watched address.
    index
        .record_activity("luckylode", "RAddrFinder", 2, &"cc".repeat(32))
        .await
        .unwrap();

    let evidence = ArchiveAddressEvidence::new("luckylode", index.clone());
    let activity = evidence
        .get_last_activity("RAddrFinder")
        .await
        .expect("activity")
        .expect("has activity");
    assert_eq!(activity.last_seen_block, Some(2));
    assert_eq!(activity.last_txid.as_deref(), Some(&"cc".repeat(32)[..]));
}

#[tokio::test]
async fn luckylode_batched_payout_later_vout() {
    let tmp = TempDir::new().unwrap();
    let index = setup_index(&tmp).await;
    register_chain(&index, "luckylode").await;
    archive_block(
        &index,
        "luckylode",
        5,
        1_700_000_500,
        vec![luckylode_batch(
            0xcc,
            "RFirstOutput",
            &[("RLaterVout", 2.5)],
        )],
    )
    .await;

    let evidence = ArchiveAddressEvidence::new("luckylode", index.clone());

    // The later vout is invisible to the first-output-only tx index, but
    // the evidence layer must still report it.
    let txs = evidence
        .get_address_txs("RLaterVout", 10)
        .await
        .expect("txs");
    assert_eq!(txs.len(), 1);
    assert_eq!(txs[0].txid, "cc".repeat(32));
    assert_eq!(txs[0].block_height, Some(5));
    assert_eq!(txs[0].value_satoshis, 250_000_000);

    let summary = evidence
        .get_address_summary("RLaterVout")
        .await
        .expect("summary");
    assert_eq!(summary.tx_count, 1);
    assert_eq!(summary.last_seen_block, Some(5));
    assert_eq!(summary.last_txid.as_deref(), Some(&"cc".repeat(32)[..]));

    let verified = evidence
        .verify_transfer_tx(&"cc".repeat(32), "RLaterVout")
        .await
        .expect("verify");
    assert!(verified.confirmed);
    assert!(verified.matched_expected_to);
    assert_eq!(verified.amount_satoshis, 250_000_000);
    assert_eq!(verified.to_address, "RLaterVout");

    // The sender of the batch is not the watched address: no false match.
    let bad = evidence
        .verify_transfer_tx(&"cc".repeat(32), "RNobody")
        .await
        .expect("verify");
    assert!(bad.confirmed);
    assert!(!bad.matched_expected_to);
}
