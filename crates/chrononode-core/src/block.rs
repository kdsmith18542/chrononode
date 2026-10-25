use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChronoBlock {
    pub schema_version: u32,
    pub chain_id: String,
    pub height: u64,
    pub block_hash: Vec<u8>,
    pub prev_hash: Vec<u8>,
    pub timestamp: u64,
    pub block_model: String,
    pub hash_algorithm: String,
    pub transactions: Vec<ChronoTx>,
    pub events: Vec<ChronoEvent>,
    pub extra_data: Vec<u8>,
}

impl ChronoBlock {
    pub fn block_hash_hex(&self) -> String {
        hex::encode(&self.block_hash)
    }

    pub fn prev_hash_hex(&self) -> String {
        hex::encode(&self.prev_hash)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChronoTx {
    pub tx_hash: Vec<u8>,
    pub sender: Vec<u8>,
    pub recipient: Vec<u8>,
    pub amount: u64,
    pub nonce: u64,
    pub payload: Vec<u8>,
    pub gas_limit: u64,
    pub gas_used: u64,
    pub extra_data: Vec<u8>,
}

impl ChronoTx {
    pub fn tx_hash_hex(&self) -> String {
        hex::encode(&self.tx_hash)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChronoEvent {
    pub event_type: String,
    pub emitter: Vec<u8>,
    pub tx_index: u64,
    pub event_index: u64,
    pub payload: Vec<u8>,
}

/// Status of a merged-mining link between a parent (e.g. Lucky Lode) and a
/// child (e.g. Trellis) block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStatus {
    /// AuxPow payload parsed from the child block.
    Parsed,
    /// Parent↔child linkage verified (commitment matches).
    Linked,
    /// Parent block's proof-of-work verified.
    PowVerified,
    /// Parent block not present on its chain (reorg/orphan).
    Orphaned,
    /// Inconsistent or suspicious data.
    Anomaly,
}

impl MergeStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            MergeStatus::Parsed => "parsed",
            MergeStatus::Linked => "linked",
            MergeStatus::PowVerified => "pow_verified",
            MergeStatus::Orphaned => "orphaned",
            MergeStatus::Anomaly => "anomaly",
        }
    }
}

/// Auxiliary proof-of-work information embedded in a merged-mined child block.
///
/// ChronoNode's role is evidence and display only: the pool ledger stays the
/// source of truth and nothing here gates payouts, maturity, or pool liveness.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuxPowInfo {
    /// Child chain id (the merged-mined child, e.g. "trellis").
    pub child_chain_id: String,
    /// Child block height.
    pub child_height: u64,
    /// Child block hash.
    pub child_block_hash: Vec<u8>,
    /// Parent chain id (the auxpow host, e.g. "luckylode").
    pub parent_chain_id: String,
    /// Parent block hash committed in the auxpow.
    pub parent_block_hash: Vec<u8>,
    /// Parent block height, if known.
    pub parent_height: Option<u64>,
    /// Merkle commitment root binding child→parent.
    pub commitment_root: Vec<u8>,
    /// Size of the merkle tree.
    pub tree_size: u64,
    /// Merkle branch (list of sibling hashes).
    pub branch: Vec<Vec<u8>>,
    /// Proof type identifier (e.g. "auxpow", "merged").
    pub proof_type: String,
    /// Whether the parent block is present on its chain (false is still valid
    /// evidence; never delete proofs on reorg, only re-mark).
    pub parent_on_chain: bool,
    /// Current merge status.
    pub status: MergeStatus,
    /// Optional SP1 Groth16 proof (hex) attesting parent PoW + commitment.
    pub zk_proof: Option<String>,
    /// Optional public inputs (hex) for the SP1 proof.
    pub public_inputs: Option<String>,
}

/// SP1 proof attesting that a parent block's PoW holds and commits to a
/// child aux_root. Mirror of `DormancyProof` for the merge-mining track.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MergeProof {
    pub version: String,
    pub parent_chain_id: String,
    pub parent_height: u64,
    pub parent_block_hash: String,
    pub child_chain_id: String,
    pub child_height: u64,
    pub aux_root: String,
    pub tree_size: u32,
    pub proof_type: String,
    pub zk_proof: Option<String>,
    pub public_inputs: Option<String>,
}

#[cfg(test)]
mod merge_model_tests {
    use super::*;

    #[test]
    fn merge_status_roundtrips_json() {
        for s in [
            MergeStatus::Parsed,
            MergeStatus::Linked,
            MergeStatus::PowVerified,
            MergeStatus::Orphaned,
            MergeStatus::Anomaly,
        ] {
            let json = serde_json::to_string(&s).unwrap();
            let back: MergeStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(back, s);
        }
    }

    #[test]
    fn auxpow_info_roundtrips_json() {
        let info = AuxPowInfo {
            child_chain_id: "trellis".into(),
            child_height: 42,
            child_block_hash: vec![1, 2, 3],
            parent_chain_id: "luckylode".into(),
            parent_block_hash: vec![4, 5, 6],
            parent_height: Some(100),
            commitment_root: vec![7, 8],
            tree_size: 2,
            branch: vec![vec![9], vec![10]],
            proof_type: "auxpow".into(),
            parent_on_chain: true,
            status: MergeStatus::Linked,
            zk_proof: None,
            public_inputs: None,
        };
        let json = serde_json::to_string(&info).unwrap();
        let back: AuxPowInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(back, info);
    }
}
