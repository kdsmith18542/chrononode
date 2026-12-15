use chrononode_core::{CoreConfig, DormancyProof, Result, ZkCheckpoint};
use serde::{Deserialize, Serialize};

/// Unsigned checkpoint request posted to BaaLS `POST /api/v1/oracle/checkpoint`.
#[derive(Debug, Clone, Serialize)]
pub struct CheckpointRequest {
    pub source_chain_id: String,
    pub tip_height: u64,
    pub tip_hash: String,
    pub indexed_from_height: u64,
    pub indexed_height: u64,
    pub activity_root: String,
    pub checkpoint_time: u64,
    pub nonce: u64,
}

/// BaaLS-signed checkpoint response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedCheckpoint {
    pub checkpoint: ZkCheckpoint,
    pub signature: String,
    #[serde(default)]
    pub signer: Option<String>,
    #[serde(default)]
    pub digest: Option<String>,
}

/// Atomically write a signed checkpoint response as pretty JSON (used by `checkpoint-publish
/// --out` for both newly published and skipped-but-refreshed latest checkpoints).
pub fn write_signed_checkpoint_atomic(
    path: &std::path::Path,
    signed: &SignedCheckpoint,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        }
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let json = serde_json::to_string_pretty(signed)
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
    std::fs::write(&tmp, format!("{}\n", json))
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
    std::fs::rename(&tmp, path).map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
    Ok(())
}

/// Ask BaaLS to assign time/nonce and EIP-712 sign a checkpoint for this activity root.
pub async fn request_signed_checkpoint(
    api_url: &str,
    request: &CheckpointRequest,
) -> Result<SignedCheckpoint> {
    let client = reqwest::Client::builder()
        .user_agent("chrononode/0.1")
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_default();
    request_signed_checkpoint_with(&client, api_url, request).await
}

pub async fn request_signed_checkpoint_with(
    client: &reqwest::Client,
    api_url: &str,
    request: &CheckpointRequest,
) -> Result<SignedCheckpoint> {
    let url = format!("{}/api/v1/oracle/checkpoint", api_url.trim_end_matches('/'));
    let resp = client.post(&url).json(request).send().await.map_err(|e| {
        chrononode_core::CoreError::Adapter(format!("BaaLS checkpoint request failed: {}", e))
    })?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(chrononode_core::CoreError::Adapter(format!(
            "BaaLS checkpoint returned {}: {}",
            status, text
        )));
    }
    let signed: SignedCheckpoint = resp.json().await.map_err(|e| {
        chrononode_core::CoreError::Adapter(format!("BaaLS checkpoint parse failed: {}", e))
    })?;
    let returned = &signed.checkpoint;
    if returned.source_chain_id != request.source_chain_id
        || returned.tip_height != request.tip_height
        || returned.indexed_from_height != request.indexed_from_height
        || returned.indexed_height != request.indexed_height
        || !returned.tip_hash.eq_ignore_ascii_case(&request.tip_hash)
        || !returned
            .activity_root
            .eq_ignore_ascii_case(&request.activity_root)
    {
        return Err(chrononode_core::CoreError::Adapter(
            "BaaLS checkpoint response does not match the requested tip/coverage/root".to_string(),
        ));
    }
    validate_checkpoint_signature_hex(&signed.signature).map_err(|e| {
        chrononode_core::CoreError::Adapter(format!("BaaLS checkpoint signature {}", e))
    })?;
    Ok(signed)
}

/// Read the latest stored checkpoint from BaaLS without creating a new nonce.
///
/// Returns `Ok(None)` when BaaLS responds 404 (no checkpoint persisted yet).
pub async fn fetch_latest_checkpoint(
    api_url: &str,
    chain: &str,
) -> Result<Option<SignedCheckpoint>> {
    let client = reqwest::Client::builder()
        .user_agent("chrononode/0.1")
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap_or_default();
    fetch_latest_checkpoint_with(&client, api_url, chain).await
}

pub async fn fetch_latest_checkpoint_with(
    client: &reqwest::Client,
    api_url: &str,
    chain: &str,
) -> Result<Option<SignedCheckpoint>> {
    let url = format!(
        "{}/api/v1/oracle/checkpoint/latest/{}",
        api_url.trim_end_matches('/'),
        chain
    );
    let resp = client.get(&url).send().await.map_err(|e| {
        chrononode_core::CoreError::Adapter(format!(
            "BaaLS latest checkpoint request failed: {}",
            e
        ))
    })?;
    if resp.status().as_u16() == 404 {
        return Ok(None);
    }
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(chrononode_core::CoreError::Adapter(format!(
            "BaaLS latest checkpoint returned {}: {}",
            status, text
        )));
    }
    let signed: SignedCheckpoint = resp.json().await.map_err(|e| {
        chrononode_core::CoreError::Adapter(format!("BaaLS checkpoint parse failed: {}", e))
    })?;
    validate_checkpoint_signature_hex(&signed.signature).map_err(|e| {
        chrononode_core::CoreError::Adapter(format!("BaaLS checkpoint signature {}", e))
    })?;
    Ok(Some(signed))
}

/// Whether a stored checkpoint is recent enough that the publisher should skip this run.
/// `min_interval_seconds == 0` disables throttling.
pub fn checkpoint_within_min_interval(
    checkpoint_time: u64,
    now: u64,
    min_interval_seconds: u64,
) -> bool {
    min_interval_seconds > 0
        && checkpoint_time > 0
        && now >= checkpoint_time
        && now - checkpoint_time < min_interval_seconds
}

/// Accept a 65-byte EOA signature or a variable-length EIP-1271 contract/Safe signature blob
/// (non-empty, even-length hex, at most 4096 bytes).
pub fn validate_checkpoint_signature_hex(signature: &str) -> std::result::Result<(), String> {
    let sig_hex = signature
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    if sig_hex.is_empty()
        || !sig_hex.len().is_multiple_of(2)
        || sig_hex.len() > 8192
        || !sig_hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(
            "must be non-empty hex up to 4096 bytes (65-byte EOA or EIP-1271 blob)".to_string(),
        );
    }
    Ok(())
}

pub struct BaalsSubmitter {
    client: reqwest::Client,
    api_url: String,
    signing_key: Option<ed25519_dalek::SigningKey>,
}

impl BaalsSubmitter {
    pub fn new(config: &CoreConfig) -> Self {
        let api_url = config
            .attestation
            .baals_api_url
            .clone()
            .unwrap_or_else(|| "http://localhost:18080".to_string());

        let signing_key = config.attestation.baals_key_path.as_ref().and_then(|path| {
            let bytes = std::fs::read(path).ok()?;
            let seed: [u8; 32] = bytes.try_into().ok()?;
            Some(ed25519_dalek::SigningKey::from_bytes(&seed))
        });

        let mut builder = reqwest::Client::builder().user_agent("chrononode/0.1");
        if config.attestation.baals_tls_skip_verify {
            builder = builder.danger_accept_invalid_certs(true);
        }
        Self {
            client: builder.build().unwrap_or_default(),
            api_url: api_url.trim_end_matches('/').to_string(),
            signing_key,
        }
    }

    pub fn is_configured(&self) -> bool {
        self.signing_key.is_some()
    }

    pub async fn submit_dormancy_proof(
        &self,
        proof: &DormancyProof,
        index: &dyn crate::index::IndexBackend,
    ) -> Result<Option<String>> {
        let chain_id = &proof.chain_id;
        let address = &proof.address;
        let dormant_since = proof.dormant_since_block;

        if !proof.meets_dormancy_threshold() {
            return Err(chrononode_core::CoreError::Adapter(
                "dormancy threshold not satisfied".to_string(),
            ));
        }

        if index
            .attestation_exists(chain_id, address, dormant_since)
            .await?
        {
            tracing::info!(
                "Attestation already exists for {} on {} dormant since block {}",
                address,
                chain_id,
                dormant_since
            );
            return Ok(None);
        }

        let mut signed_proof = proof.clone();
        if signed_proof.signature.is_none() {
            let key = self.signing_key.as_ref().ok_or_else(|| {
                chrononode_core::CoreError::Internal("BaaLS signing key not configured".to_string())
            })?;
            let keypair = chrononode_core::signing::OperatorKeypair::from_seed(&key.to_bytes());
            signed_proof.sign(&keypair);
        }

        let url = format!("{}/api/v1/oracle/attest", self.api_url);

        let resp = self
            .client
            .post(&url)
            .json(&signed_proof)
            .send()
            .await
            .map_err(|e| {
                chrononode_core::CoreError::Adapter(format!("BaaLS submit failed: {}", e))
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            index
                .record_attestation(chain_id, address, dormant_since, None, "failed")
                .await?;
            return Err(chrononode_core::CoreError::Adapter(format!(
                "BaaLS submit returned {}: {}",
                status, text
            )));
        }

        let response: serde_json::Value = resp.json().await.map_err(|e| {
            chrononode_core::CoreError::Adapter(format!("BaaLS response parse failed: {}", e))
        })?;

        let attestation = response.get("attestation").ok_or_else(|| {
            chrononode_core::CoreError::Adapter(
                "BaaLS response missing attestation field".to_string(),
            )
        })?;

        let baals_sig = attestation
            .get("baals_signature")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                chrononode_core::CoreError::Adapter(
                    "BaaLS attestation missing baals_signature".to_string(),
                )
            })?
            .to_string();

        index
            .record_attestation(
                chain_id,
                address,
                dormant_since,
                Some(&baals_sig),
                "submitted",
            )
            .await?;

        tracing::info!(
            "Submitted dormancy attestation for {} on {} (baals_sig: {})",
            address,
            chain_id,
            baals_sig
        );

        Ok(Some(baals_sig))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{self, IndexBackend};
    use chrononode_core::{CoreConfig, DormancyProof};
    use std::sync::Once;

    static INIT: Once = Once::new();

    fn init_logging() {
        INIT.call_once(|| {
            let _ = tracing_subscriber::fmt().with_env_filter("off").try_init();
        });
    }

    async fn test_index() -> (Box<dyn IndexBackend>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.db");
        let index = index::open_index(index::IndexKind::Sqlite, &db_path, "")
            .await
            .unwrap();
        (index, dir)
    }

    fn test_config() -> CoreConfig {
        CoreConfig::default()
    }

    fn test_proof() -> DormancyProof {
        DormancyProof {
            version: "chrononode:dormancy:v1".to_string(),
            chain_id: "bitcoin".to_string(),
            address: "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa".to_string(),
            dormant_since_block: 500_000,
            current_block: 526_280,
            threshold_blocks: 26_280,
            signer_pubkey: None,
            signature: None,
            evm_wallet: None,
            claim_type: 0,
            proof_type: "ed25519".to_string(),
            zk_proof: None,
            zk_proof_bincode: None,
            public_inputs: None,
            confidence_tier: 1,
            zk_proof_version: 0,
            checkpoint: None,
            checkpoint_signature: None,
            source_address_hash: None,
            proof_hash_v2: None,
            activity_proof: None,
        }
    }

    #[test]
    fn test_new_with_no_config() {
        let config = CoreConfig::default();
        let submitter = BaalsSubmitter::new(&config);
        assert!(!submitter.is_configured());
    }

    #[test]
    fn test_new_with_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("baals.key");
        let keypair = chrononode_core::OperatorKeypair::generate();
        let seed = keypair.signing_key_bytes();
        std::fs::write(&key_path, seed).unwrap();

        let mut config = CoreConfig::default();
        config.attestation.baals_key_path = Some(key_path.to_string_lossy().to_string());

        let submitter = BaalsSubmitter::new(&config);
        assert!(submitter.is_configured());
    }

    #[tokio::test]
    async fn test_submit_skips_when_attestation_exists() {
        init_logging();
        let config = test_config();
        let submitter = BaalsSubmitter::new(&config);
        let (index, _dir) = test_index().await;
        let proof = test_proof();

        index
            .record_attestation(
                &proof.chain_id,
                &proof.address,
                proof.dormant_since_block,
                Some("fake_tx"),
                "submitted",
            )
            .await
            .unwrap();

        let result = submitter
            .submit_dormancy_proof(&proof, index.as_ref())
            .await
            .unwrap();
        assert!(
            result.is_none(),
            "should skip when attestation already exists"
        );
    }

    #[tokio::test]
    async fn test_submit_fails_without_key() {
        init_logging();
        let config = test_config();
        let submitter = BaalsSubmitter::new(&config);
        let (index, _dir) = test_index().await;
        let proof = test_proof();

        let result = submitter
            .submit_dormancy_proof(&proof, index.as_ref())
            .await;
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("signing key not configured"));
    }

    #[tokio::test]
    async fn test_submit_success() {
        init_logging();
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("baals.key");
        let keypair = chrononode_core::OperatorKeypair::generate();
        let seed = keypair.signing_key_bytes();
        std::fs::write(&key_path, seed).unwrap();

        let mut mock_server = mockito::Server::new_async().await;
        let mock = mock_server
            .mock("POST", "/api/v1/oracle/attest")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"status":"ok","attestation":{"baals_signature":"abc123def456"}}"#)
            .create_async()
            .await;

        let mut config = CoreConfig::default();
        config.attestation.baals_api_url = Some(mock_server.url());
        config.attestation.baals_key_path = Some(key_path.to_string_lossy().to_string());

        let submitter = BaalsSubmitter::new(&config);
        assert!(submitter.is_configured());

        let (index, _dir) = test_index().await;
        let proof = test_proof();

        let result = submitter
            .submit_dormancy_proof(&proof, index.as_ref())
            .await
            .unwrap();
        assert_eq!(result, Some("abc123def456".to_string()));

        mock.assert_async().await;

        let recorded = index.list_attestations(&proof.chain_id).await.unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, proof.address);
    }

    #[tokio::test]
    async fn checkpoint_client_attaches_the_server_signature() {
        init_logging();
        let mut server = mockito::Server::new_async().await;
        let request = CheckpointRequest {
            source_chain_id: "bitcoin".to_string(),
            tip_height: 800_010,
            tip_hash: format!("0x{}", "11".repeat(32)),
            indexed_from_height: 0,
            indexed_height: 800_010,
            activity_root: format!("0x{}", "22".repeat(32)),
            checkpoint_time: 0,
            nonce: 0,
        };
        let body = serde_json::json!({
            "checkpoint": {
                "source_chain_id": "bitcoin",
                "tip_height": 800010,
                "tip_hash": format!("0x{}", "11".repeat(32)),
                "indexed_from_height": 0,
                "indexed_height": 800010,
                "activity_root": format!("0x{}", "22".repeat(32)),
                "checkpoint_time": 1765728000u64,
                "nonce": 7
            },
            "signature": format!("0x{}", "33".repeat(65)),
            "signer": "0x00000000000000000000000000000000000000aa"
        });
        let mock = server
            .mock("POST", "/api/v1/oracle/checkpoint")
            .match_body(mockito::Matcher::PartialJson(serde_json::json!({
                "source_chain_id": "bitcoin",
                "tip_height": 800010
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(body.to_string())
            .create_async()
            .await;
        let signed = request_signed_checkpoint(&server.url(), &request)
            .await
            .unwrap();
        assert_eq!(signed.checkpoint.nonce, 7);
        assert_eq!(signed.checkpoint.checkpoint_time, 1_765_728_000);
        assert_eq!(signed.signature.len(), 132);
        mock.assert_async().await;

        // A different tip/root in the response is rejected.
        let bad_body = serde_json::json!({
            "checkpoint": {
                "source_chain_id": "bitcoin",
                "tip_height": 800010,
                "tip_hash": format!("0x{}", "44".repeat(32)),
                "indexed_from_height": 0,
                "indexed_height": 800010,
                "activity_root": format!("0x{}", "22".repeat(32)),
                "checkpoint_time": 1, "nonce": 7
            },
            "signature": format!("0x{}", "33".repeat(65))
        });
        let bad = server
            .mock("POST", "/api/v1/oracle/checkpoint")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(bad_body.to_string())
            .create_async()
            .await;
        assert!(request_signed_checkpoint(&server.url(), &request)
            .await
            .is_err());
        bad.assert_async().await;
    }

    #[tokio::test]
    async fn test_submit_server_error() {
        init_logging();
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("baals.key");
        let keypair = chrononode_core::OperatorKeypair::generate();
        let seed = keypair.signing_key_bytes();
        std::fs::write(&key_path, seed).unwrap();

        let mut mock_server = mockito::Server::new_async().await;
        let mock = mock_server
            .mock("POST", "/api/v1/oracle/attest")
            .with_status(500)
            .with_body("internal error")
            .create_async()
            .await;

        let mut config = CoreConfig::default();
        config.attestation.baals_api_url = Some(mock_server.url());
        config.attestation.baals_key_path = Some(key_path.to_string_lossy().to_string());

        let submitter = BaalsSubmitter::new(&config);
        let (index, _dir) = test_index().await;
        let proof = test_proof();

        let result = submitter
            .submit_dormancy_proof(&proof, index.as_ref())
            .await;
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("500"));

        mock.assert_async().await;

        let recorded = index.list_attestations(&proof.chain_id).await.unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].3, "failed");
    }

    #[tokio::test]
    async fn latest_checkpoint_feed_returns_none_on_404_and_parses_signed_entry() {
        init_logging();
        let mut server = mockito::Server::new_async().await;
        let missing = server
            .mock("GET", "/api/v1/oracle/checkpoint/latest/bitcoin")
            .with_status(404)
            .with_body(r#"{"error":"checkpoint not found"}"#)
            .create_async()
            .await;
        assert!(fetch_latest_checkpoint(&server.url(), "bitcoin")
            .await
            .unwrap()
            .is_none());
        missing.assert_async().await;

        let body = serde_json::json!({
            "checkpoint": {
                "source_chain_id": "bitcoin",
                "tip_height": 800010,
                "tip_hash": format!("0x{}", "11".repeat(32)),
                "indexed_from_height": 0,
                "indexed_height": 800010,
                "activity_root": format!("0x{}", "22".repeat(32)),
                "checkpoint_time": 1765728000u64,
                "nonce": 9
            },
            "signature": format!("0x{}", "33".repeat(130)),
            "signer": "0x00000000000000000000000000000000000000aa"
        });
        let present = server
            .mock("GET", "/api/v1/oracle/checkpoint/latest/bitcoin")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(body.to_string())
            .create_async()
            .await;
        let signed = fetch_latest_checkpoint(&server.url(), "bitcoin")
            .await
            .unwrap()
            .expect("checkpoint present");
        assert_eq!(signed.checkpoint.nonce, 9);
        assert_eq!(signed.signature.len(), 262);
        present.assert_async().await;
    }

    #[test]
    fn write_signed_checkpoint_atomic_roundtrips_and_replaces_stale_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("latest_checkpoint.json");
        let cp = ZkCheckpoint {
            source_chain_id: "bitcoin".to_string(),
            tip_height: 980056,
            tip_hash: format!("0x{}", "11".repeat(32)),
            indexed_from_height: 980044,
            indexed_height: 980056,
            activity_root: format!("0x{}", "22".repeat(32)),
            checkpoint_time: 1_797_292_095,
            nonce: 25,
        };
        let first = SignedCheckpoint {
            checkpoint: cp.clone(),
            signature: format!("0x{}", "33".repeat(130)),
            signer: Some("0x00000000000000000000000000000000000000aa".to_string()),
            digest: Some(format!("0x{}", "44".repeat(32))),
        };
        write_signed_checkpoint_atomic(&path, &first).unwrap();
        let loaded: SignedCheckpoint =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(loaded.checkpoint.nonce, 25);
        assert_eq!(loaded.signature, first.signature);

        let second = SignedCheckpoint {
            checkpoint: ZkCheckpoint {
                nonce: 26,
                checkpoint_time: 1_797_292_395,
                ..cp
            },
            ..first
        };
        write_signed_checkpoint_atomic(&path, &second).unwrap();
        let loaded: SignedCheckpoint =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(loaded.checkpoint.nonce, 26);
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        assert!(!tmp.exists());
    }

    #[test]
    fn checkpoint_min_interval_gate_skips_only_fresh_timestamps() {
        assert!(checkpoint_within_min_interval(1000, 1240, 300));
        assert!(!checkpoint_within_min_interval(1000, 1300, 300));
        assert!(!checkpoint_within_min_interval(0, 1000, 300));
        assert!(!checkpoint_within_min_interval(1000, 1000, 0));
        // A clock rollback or future timestamp must not suppress publishing.
        assert!(!checkpoint_within_min_interval(2000, 1000, 300));
    }

    #[test]
    fn checkpoint_signature_hex_accepts_eoa_and_eip1271_blobs() {
        assert!(validate_checkpoint_signature_hex(&format!("0x{}", "11".repeat(65))).is_ok());
        assert!(validate_checkpoint_signature_hex(&format!("0x{}", "11".repeat(130))).is_ok());
        assert!(validate_checkpoint_signature_hex("0x").is_err());
        assert!(validate_checkpoint_signature_hex("0x123").is_err());
        assert!(validate_checkpoint_signature_hex(&format!("0x{}", "zz".repeat(65))).is_err());
        assert!(validate_checkpoint_signature_hex(&format!("0x{}", "11".repeat(4097))).is_err());
    }
}
