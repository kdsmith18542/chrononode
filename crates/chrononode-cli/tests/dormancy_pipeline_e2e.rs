//! End-to-end dormancy loop for the focus chains (luckylode, baals):
//! ingest through the real archive pipeline → watch-list activity
//! recording (hex-keyed) → raw-address lookup → dormancy classification →
//! signed DormancyProof verification.
//!
//! This locks the address key-space bridge: `watch add` stores raw address
//! strings while the ingest loop records activity under hex-encoded adapter
//! bytes. Both directions must match.

use std::sync::Arc;

use chrononode_cli::archive::pipeline::ArchivePipeline;
use chrononode_cli::index::sqlite::SqliteIndex;
use chrononode_cli::storage::local_fs::LocalFsBackend;
use chrononode_core::{
    BlockModel, ChainAdapter, ChronoBlock, ChronoTx, CoreConfig, DormancyProof, OperatorKeypair,
    Result,
};
use tempfile::TempDir;

struct OneBlockAdapter {
    chain_id: String,
    block: ChronoBlock,
}

#[async_trait::async_trait]
impl ChainAdapter for OneBlockAdapter {
    fn chain_id(&self) -> &str {
        &self.chain_id
    }
    fn display_name(&self) -> &str {
        "one-block test adapter"
    }
    fn block_model(&self) -> BlockModel {
        BlockModel::Utxo
    }
    async fn latest_height(&self) -> Result<u64> {
        Ok(self.block.height)
    }
    async fn fetch_block(&self, height: u64) -> Result<ChronoBlock> {
        assert_eq!(height, self.block.height);
        Ok(self.block.clone())
    }
    async fn fetch_block_by_hash(&self, _hash: &[u8]) -> Result<ChronoBlock> {
        Ok(self.block.clone())
    }
}

/// luckylode coinbase paying a UTF-8 game address (verusd-family shape).
fn luckylode_block() -> ChronoBlock {
    let recipient = "RAddrFinder";
    let extra = serde_json::json!({
        "vin": [{ "coinbase": "03...", "sequence": 4294967295u64 }],
        "vout": [
            { "value": 1.25, "n": 0, "scriptPubKey": { "addresses": [recipient] } }
        ]
    });
    ChronoBlock {
        schema_version: 1,
        chain_id: "luckylode".to_string(),
        height: 10,
        block_hash: vec![0x10; 32],
        prev_hash: vec![0x0f; 32],
        timestamp: 1_700_000_000,
        block_model: "Utxo".to_string(),
        hash_algorithm: "emberhash".to_string(),
        transactions: vec![ChronoTx {
            tx_hash: vec![0xaa; 32],
            sender: b"coinbase".to_vec(),
            recipient: recipient.as_bytes().to_vec(),
            amount: 125_000_000,
            nonce: 0,
            payload: vec![],
            gas_limit: 0,
            gas_used: 0,
            extra_data: serde_json::to_vec(&extra).unwrap(),
        }],
        events: vec![],
        extra_data: vec![],
    }
}

/// baals app-ledger transfer between hex-encoded wallet keys.
fn baals_block() -> ChronoBlock {
    ChronoBlock {
        schema_version: 1,
        chain_id: "baals".to_string(),
        height: 5,
        block_hash: vec![0x20; 32],
        prev_hash: vec![0x1f; 32],
        timestamp: 1_700_000_010,
        block_model: "Account".to_string(),
        hash_algorithm: "sha256".to_string(),
        transactions: vec![ChronoTx {
            tx_hash: vec![0xbb; 32],
            sender: vec![0x11; 32],
            recipient: vec![0xde; 32],
            amount: 500,
            nonce: 1,
            payload: vec![],
            gas_limit: 21000,
            gas_used: 0,
            extra_data: vec![],
        }],
        events: vec![],
        extra_data: vec![],
    }
}

async fn run_dormancy_loop(
    chain: &str,
    block: ChronoBlock,
    watched_address: &str,
    expected_last_tx: &str,
) {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("e2e.db");
    let pipeline_index: Box<dyn chrononode_cli::index::IndexBackend> =
        Box::new(SqliteIndex::open(&db_path).await.unwrap());
    // Second connection on the same SQLite file for assertions.
    let index: Arc<dyn chrononode_cli::index::IndexBackend> =
        Arc::new(SqliteIndex::open(&db_path).await.unwrap());
    let data_path = tmp.path().join("data");
    let storage: Arc<dyn chrononode_core::StorageBackend> =
        Arc::new(LocalFsBackend::new(data_path.to_str().unwrap()));
    let adapter: Arc<dyn ChainAdapter> = Arc::new(OneBlockAdapter {
        chain_id: chain.to_string(),
        block: block.clone(),
    });

    let config = CoreConfig::default();
    let pipeline = ArchivePipeline::with_config(adapter, storage, pipeline_index, config);

    // User watches the raw address string (watch add / watch import form).
    index
        .add_watched_address(chain, watched_address, 0, Some("e2e"), None)
        .await
        .unwrap();

    // Real ingest path: block row + txs + UTXO set + the watch-list
    // activity loop in pipeline.rs.
    pipeline.archive_block(block.height).await.unwrap();

    // The pipeline probes the watch list with hex-encoded adapter bytes;
    // that must hit the raw-string watch entry.
    let hex_key = hex::encode(&block.transactions[0].recipient);
    assert!(
        index.is_address_watched(chain, &hex_key).await.unwrap(),
        "hex probe must match raw watch entry {watched_address}"
    );

    // The dormancy scan looks activity up by the raw watch string; that
    // must hit the hex-keyed activity rows.
    let last_seen = index.get_last_seen(chain, watched_address).await.unwrap();
    let (height, tx) = last_seen.expect("activity must be visible via raw address");
    assert_eq!(height, block.height);
    assert_eq!(tx, expected_last_tx);

    // Dormancy classification at the threshold, then a signed proof.
    let threshold = 26280u64;
    let current_height = block.height + threshold;
    index
        .set_dormant(
            chain,
            watched_address,
            block.height,
            threshold,
            current_height,
        )
        .await
        .unwrap();
    let status = index
        .get_dormancy_status(chain, watched_address)
        .await
        .unwrap();
    assert_eq!(status, Some((block.height, threshold, current_height)));

    let keypair = OperatorKeypair::generate();
    let mut proof = DormancyProof {
        version: "chrononode:dormancy:v1".to_string(),
        chain_id: chain.to_string(),
        address: watched_address.to_string(),
        dormant_since_block: block.height,
        current_block: current_height,
        threshold_blocks: threshold,
        signer_pubkey: None,
        signature: None,
        evm_wallet: None,
        claim_type: 0,
        proof_type: "ed25519".to_string(),
        zk_proof: None,
        zk_proof_bincode: None,
        public_inputs: None,
        confidence_tier: 0,

        zk_proof_version: 0,
        checkpoint: None,
        checkpoint_signature: None,
        source_address_hash: None,
        proof_hash_v2: None,
        activity_proof: None,
    };
    proof.sign(&keypair);
    assert!(proof.verify(), "signed dormancy proof must verify");

    // Address evidence over the same archive sees the activity too.
    let evidence =
        chrononode_cli::archive_evidence::ArchiveAddressEvidence::new(chain, index.clone());
    use chrononode_core::address_evidence::AddressEvidenceAdapter;
    let activity = evidence
        .get_last_activity(watched_address)
        .await
        .expect("evidence")
        .expect("has activity");
    assert_eq!(activity.last_seen_block, Some(block.height));
}

#[tokio::test]
async fn luckylode_dormancy_loop_ingest_to_proof() {
    run_dormancy_loop(
        "luckylode",
        luckylode_block(),
        "RAddrFinder",
        &"aa".repeat(32),
    )
    .await;
}

#[tokio::test]
async fn baals_dormancy_loop_ingest_to_proof() {
    // Watch list form: 0x-prefixed uppercase hex; activity is keyed by the
    // lowercase hex the ingest loop writes.
    let watched = format!("0x{}", "DE".repeat(32));
    run_dormancy_loop("baals", baals_block(), &watched, &"bb".repeat(32)).await;
}
