use crate::{block::AuxPowInfo, block::MergeStatus, ChronoBlock, CoreError, Result};
use async_trait::async_trait;

/// `(chain_id, aux_root, tree_size)` decoded from a block's `auxpow_commitment`.
pub type CommitmentFields = (Vec<u8>, Vec<u8>, u64);

/// Adapter capable of parsing and verifying merged-mining (auxpow) links
/// between a parent chain and a child chain.
#[async_trait]
pub trait MergeAdapter: Send + Sync {
    /// Chain id this adapter serves (child chain).
    fn chain_id(&self) -> &str;

    /// Parse an auxpow link out of a child block, if present.
    async fn parse_auxpow(&self, block: &ChronoBlock) -> Result<Option<AuxPowInfo>>;

    /// Verify that the parent↔child linkage (commitment) holds.
    async fn verify_linkage(&self, info: &AuxPowInfo) -> Result<bool>;

    /// Optional plugin: verify the parent block's proof-of-work.
    async fn verify_pow(&self, _info: &AuxPowInfo) -> Result<bool> {
        Ok(false)
    }
}

/// Child chain id served by [`TrellisMergeAdapter`].
pub const TRELLIS_CHILD_CHAIN: &str = "trellis";

/// Proof-type tags accepted as merged-mining evidence by
/// [`TrellisMergeAdapter::verify_linkage`].
pub const AUXPOW_PROOF_TYPES: [&str; 2] = ["auxpow", "merged"];

/// Upper bound on AuxPoW tree sizes. Mirrors the coinbase-commitment parsers
/// in the parent adapters, which reject `tree_size == 0 || tree_size > 64`.
pub const MAX_AUXPOW_TREE_SIZE: u64 = 64;

/// Minimal real merged-mining adapter for the Trellis child chain.
///
/// Parent (luckylode/bitcoin) adapters embed an `auxpow_commitment` object
/// (`chain_id`/`aux_root` hex plus `tree_size`) in the parent block's
/// `extra_data`, and the CLI merge-verify flow records the same shape in the
/// index. This adapter parses that commitment out of a block and checks
/// linkage: commitment equality plus parent-hash match
/// ([`TrellisMergeAdapter::verify_against_block`]) and well-formedness
/// ([`TrellisMergeAdapter::verify_linkage`]).
///
/// Two-stage semantics, matching [`MergeStatus`]: [`parse_auxpow`] yields
/// `Parsed` evidence (the parent hash may not be embedded in the child
/// block); once the parent hash is known the row can advance to `Linked`.
/// Nothing here gates payouts or pool liveness — ChronoNode is evidence and
/// display only for merge-mining.
pub struct TrellisMergeAdapter {
    parent_chain_id: String,
}

impl TrellisMergeAdapter {
    /// Serve Trellis child blocks merge-mined into `parent_chain_id`
    /// (e.g. `"luckylode"`).
    pub fn new(parent_chain_id: impl Into<String>) -> Self {
        Self {
            parent_chain_id: parent_chain_id.into(),
        }
    }

    /// Parent chain this adapter checks links against.
    pub fn parent_chain_id(&self) -> &str {
        &self.parent_chain_id
    }

    /// Decode the `auxpow_commitment` object from a block's `extra_data`.
    ///
    /// Returns `(chain_id, aux_root, tree_size)`, or `None` when the block
    /// carries no commitment (non-merged block). Errors only on malformed
    /// JSON or non-hex fields.
    pub fn parse_commitment_extra_data(block: &ChronoBlock) -> Result<Option<CommitmentFields>> {
        if block.extra_data.is_empty() {
            return Ok(None);
        }
        let extra: serde_json::Value = serde_json::from_slice(&block.extra_data).map_err(|e| {
            CoreError::Adapter(format!("merge: invalid block extra_data JSON: {e}"))
        })?;
        let commitment = match extra.get("auxpow_commitment") {
            Some(c) => c,
            None => return Ok(None),
        };
        let chain_id_hex = commitment
            .get("chain_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let aux_root_hex = commitment
            .get("aux_root")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let tree_size = commitment
            .get("tree_size")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if chain_id_hex.is_empty() || aux_root_hex.is_empty() {
            return Ok(None);
        }
        let chain_id = hex::decode(chain_id_hex)
            .map_err(|e| CoreError::Adapter(format!("merge: bad chain_id hex: {e}")))?;
        let aux_root = hex::decode(aux_root_hex)
            .map_err(|e| CoreError::Adapter(format!("merge: bad aux_root hex: {e}")))?;
        Ok(Some((chain_id, aux_root, tree_size)))
    }

    /// Optional parent-hash reference embedded in a child block's
    /// `extra_data` (`"parent_block_hash"` hex). `None` when absent.
    pub fn parse_parent_ref_extra_data(block: &ChronoBlock) -> Result<Option<Vec<u8>>> {
        if block.extra_data.is_empty() {
            return Ok(None);
        }
        let extra: serde_json::Value = serde_json::from_slice(&block.extra_data).map_err(|e| {
            CoreError::Adapter(format!("merge: invalid block extra_data JSON: {e}"))
        })?;
        let hex_str = extra
            .get("parent_block_hash")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if hex_str.is_empty() {
            return Ok(None);
        }
        hex::decode(hex_str)
            .map(Some)
            .map_err(|e| CoreError::Adapter(format!("merge: bad parent_block_hash hex: {e}")))
    }

    /// Re-parse `block` and check commitment equality plus parent-hash match
    /// against a recorded `info`: same child (chain/height/hash) and the
    /// block's embedded `aux_root` equals `info.commitment_root`. When the
    /// block embeds a parent reference it must equal
    /// `info.parent_block_hash`.
    pub fn verify_against_block(&self, block: &ChronoBlock, info: &AuxPowInfo) -> Result<bool> {
        if block.chain_id != info.child_chain_id || block.height != info.child_height {
            return Ok(false);
        }
        if block.block_hash != info.child_block_hash {
            return Ok(false);
        }
        let Some((_, aux_root, _)) = Self::parse_commitment_extra_data(block)? else {
            return Ok(false);
        };
        if aux_root != info.commitment_root {
            return Ok(false);
        }
        if let Some(parent_ref) = Self::parse_parent_ref_extra_data(block)? {
            if parent_ref != info.parent_block_hash {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Expected Merkle-branch length for a tree of `tree_size` leaves:
    /// `ceil(log2(tree_size))`, i.e. the bit-length of `tree_size - 1`.
    fn expected_branch_len(tree_size: u64) -> usize {
        if tree_size <= 1 {
            0
        } else {
            (u64::BITS - (tree_size - 1).leading_zeros()) as usize
        }
    }
}

#[async_trait]
impl MergeAdapter for TrellisMergeAdapter {
    fn chain_id(&self) -> &str {
        TRELLIS_CHILD_CHAIN
    }

    async fn parse_auxpow(&self, block: &ChronoBlock) -> Result<Option<AuxPowInfo>> {
        if block.chain_id != TRELLIS_CHILD_CHAIN {
            return Ok(None);
        }
        let Some((chain_id, aux_root, tree_size)) = Self::parse_commitment_extra_data(block)?
        else {
            return Ok(None);
        };
        let extra: serde_json::Value = serde_json::from_slice(&block.extra_data).map_err(|e| {
            CoreError::Adapter(format!("merge: invalid block extra_data JSON: {e}"))
        })?;
        let parent_block_hash = extra
            .get("parent_block_hash")
            .and_then(|v| v.as_str())
            .map(hex::decode)
            .transpose()
            .map_err(|e| CoreError::Adapter(format!("merge: bad parent_block_hash hex: {e}")))?
            .unwrap_or_default();
        let parent_height = extra.get("parent_height").and_then(|v| v.as_u64());
        let branch = match extra.get("branch").and_then(|v| v.as_array()) {
            Some(items) => items
                .iter()
                .map(|v| {
                    v.as_str()
                        .ok_or_else(|| {
                            CoreError::Adapter("merge: branch entry not a hex string".into())
                        })
                        .and_then(|s| {
                            hex::decode(s).map_err(|e| {
                                CoreError::Adapter(format!("merge: bad branch hex: {e}"))
                            })
                        })
                })
                .collect::<Result<Vec<_>>>()?,
            None => Vec::new(),
        };
        let proof_type = extra
            .get("proof_type")
            .and_then(|v| v.as_str())
            .unwrap_or("auxpow")
            .to_string();
        let parent_on_chain = extra
            .get("parent_on_chain")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let _ = chain_id;
        Ok(Some(AuxPowInfo {
            child_chain_id: block.chain_id.clone(),
            child_height: block.height,
            child_block_hash: block.block_hash.clone(),
            parent_chain_id: self.parent_chain_id.clone(),
            parent_block_hash,
            parent_height,
            commitment_root: aux_root,
            tree_size,
            branch,
            proof_type,
            parent_on_chain,
            status: MergeStatus::Parsed,
            zk_proof: None,
            public_inputs: None,
        }))
    }

    async fn verify_linkage(&self, info: &AuxPowInfo) -> Result<bool> {
        if info.child_chain_id != TRELLIS_CHILD_CHAIN {
            return Ok(false);
        }
        if info.parent_chain_id != self.parent_chain_id {
            return Ok(false);
        }
        if info.child_block_hash.is_empty() {
            return Ok(false);
        }
        // Parent hash must be a full 32-byte digest.
        if info.parent_block_hash.len() != 32 {
            return Ok(false);
        }
        // Commitment must be a full 32-byte Merkle root.
        if info.commitment_root.len() != 32 {
            return Ok(false);
        }
        if info.tree_size == 0 || info.tree_size > MAX_AUXPOW_TREE_SIZE {
            return Ok(false);
        }
        if !AUXPOW_PROOF_TYPES.contains(&info.proof_type.as_str()) {
            return Ok(false);
        }
        // An empty branch is accepted (commitment recorded, path not yet
        // supplied); a supplied branch must be exactly one 32-byte sibling
        // per tree level.
        if !info.branch.is_empty() {
            if info.branch.len() != Self::expected_branch_len(info.tree_size) {
                return Ok(false);
            }
            if info.branch.iter().any(|s| s.len() != 32) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod trellis_merge_tests {
    use super::*;

    fn child_block_with_commitment(
        aux_root_hex: &str,
        parent_hash_hex: Option<&str>,
    ) -> ChronoBlock {
        let mut extra = serde_json::json!({
            "auxpow_commitment": {
                "chain_id": hex::encode("trl!"),
                "aux_root": aux_root_hex,
                "tree_size": 4,
            },
            "branch": [hex::encode(vec![1u8; 32]), hex::encode(vec![2u8; 32])],
            "proof_type": "auxpow",
        });
        if let Some(ph) = parent_hash_hex {
            extra["parent_block_hash"] = serde_json::json!(ph);
        }
        ChronoBlock {
            schema_version: 1,
            chain_id: TRELLIS_CHILD_CHAIN.to_string(),
            height: 42,
            block_hash: vec![9u8; 32],
            prev_hash: vec![8u8; 32],
            timestamp: 1_700_000_000,
            block_model: "Utxo".to_string(),
            hash_algorithm: "sha256d".to_string(),
            transactions: vec![],
            events: vec![],
            extra_data: serde_json::to_vec(&extra).unwrap(),
        }
    }

    fn well_formed_info() -> AuxPowInfo {
        AuxPowInfo {
            child_chain_id: TRELLIS_CHILD_CHAIN.into(),
            child_height: 42,
            child_block_hash: vec![9u8; 32],
            parent_chain_id: "luckylode".into(),
            parent_block_hash: vec![7u8; 32],
            parent_height: Some(100),
            commitment_root: vec![6u8; 32],
            tree_size: 4,
            branch: vec![vec![1u8; 32], vec![2u8; 32]],
            proof_type: "auxpow".into(),
            parent_on_chain: true,
            status: MergeStatus::Parsed,
            zk_proof: None,
            public_inputs: None,
        }
    }

    #[tokio::test]
    async fn parse_returns_none_without_commitment() {
        let adapter = TrellisMergeAdapter::new("luckylode");
        let block = ChronoBlock {
            schema_version: 1,
            chain_id: TRELLIS_CHILD_CHAIN.to_string(),
            height: 1,
            block_hash: vec![1u8; 32],
            prev_hash: vec![0u8; 32],
            timestamp: 1,
            block_model: "Utxo".to_string(),
            hash_algorithm: "sha256d".to_string(),
            transactions: vec![],
            events: vec![],
            extra_data: serde_json::to_vec(&serde_json::json!({})).unwrap(),
        };
        assert!(adapter.parse_auxpow(&block).await.unwrap().is_none());

        // Foreign child chains are not ours.
        let mut other = block.clone();
        other.chain_id = "bitcoin".to_string();
        other.extra_data = serde_json::to_vec(&serde_json::json!({
            "auxpow_commitment": {"chain_id": "00", "aux_root": "00", "tree_size": 2}
        }))
        .unwrap();
        assert!(adapter.parse_auxpow(&other).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn parse_builds_info_from_child_block() {
        let adapter = TrellisMergeAdapter::new("luckylode");
        let aux_root = hex::encode(vec![6u8; 32]);
        let parent_hash = hex::encode(vec![7u8; 32]);
        let block = child_block_with_commitment(&aux_root, Some(&parent_hash));
        let info = adapter
            .parse_auxpow(&block)
            .await
            .unwrap()
            .expect("commitment present");
        assert_eq!(info.child_chain_id, TRELLIS_CHILD_CHAIN);
        assert_eq!(info.parent_chain_id, "luckylode");
        assert_eq!(info.commitment_root, vec![6u8; 32]);
        assert_eq!(info.parent_block_hash, vec![7u8; 32]);
        assert_eq!(info.tree_size, 4);
        assert_eq!(info.branch.len(), 2);
        assert_eq!(info.status, MergeStatus::Parsed);
    }

    #[tokio::test]
    async fn linkage_accepts_well_formed_and_rejects_malformed() {
        let adapter = TrellisMergeAdapter::new("luckylode");
        assert!(adapter.verify_linkage(&well_formed_info()).await.unwrap());

        // Wrong child chain.
        let mut bad = well_formed_info();
        bad.child_chain_id = "bitcoin".to_string();
        assert!(!adapter.verify_linkage(&bad).await.unwrap());

        // Wrong parent chain for this adapter instance.
        let mut bad = well_formed_info();
        bad.parent_chain_id = "bitcoin".to_string();
        assert!(!adapter.verify_linkage(&bad).await.unwrap());

        // Short commitment root.
        let mut bad = well_formed_info();
        bad.commitment_root = vec![6u8; 16];
        assert!(!adapter.verify_linkage(&bad).await.unwrap());

        // Short parent hash.
        let mut bad = well_formed_info();
        bad.parent_block_hash = vec![7u8; 20];
        assert!(!adapter.verify_linkage(&bad).await.unwrap());

        // Bad tree size.
        let mut bad = well_formed_info();
        bad.tree_size = 0;
        assert!(!adapter.verify_linkage(&bad).await.unwrap());
        let mut bad = well_formed_info();
        bad.tree_size = MAX_AUXPOW_TREE_SIZE + 1;
        assert!(!adapter.verify_linkage(&bad).await.unwrap());

        // Unknown proof type.
        let mut bad = well_formed_info();
        bad.proof_type = "pow".to_string();
        assert!(!adapter.verify_linkage(&bad).await.unwrap());

        // Branch length must match ceil(log2(tree_size)) = 2 for size 4.
        let mut bad = well_formed_info();
        bad.branch = vec![vec![1u8; 32]];
        assert!(!adapter.verify_linkage(&bad).await.unwrap());

        // Empty branch is accepted (commitment recorded, path pending).
        let mut ok = well_formed_info();
        ok.branch = vec![];
        assert!(adapter.verify_linkage(&ok).await.unwrap());
    }

    #[tokio::test]
    async fn against_block_checks_commitment_equality() {
        let adapter = TrellisMergeAdapter::new("luckylode");
        let aux_root = hex::encode(vec![6u8; 32]);
        let parent_hash = hex::encode(vec![7u8; 32]);
        let block = child_block_with_commitment(&aux_root, Some(&parent_hash));
        let mut info = well_formed_info();
        assert!(adapter.verify_against_block(&block, &info).unwrap());

        // Commitment mismatch.
        info.commitment_root = vec![0u8; 32];
        assert!(!adapter.verify_against_block(&block, &info).unwrap());

        // Parent-hash mismatch.
        let mut info = well_formed_info();
        info.parent_block_hash = vec![0u8; 32];
        assert!(!adapter.verify_against_block(&block, &info).unwrap());

        // Different child block.
        let mut other = block.clone();
        other.block_hash = vec![0u8; 32];
        assert!(!adapter.verify_against_block(&other, &info).unwrap());
    }
}
