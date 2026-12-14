use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSourceType {
    FullNode,
    PrunedNode,
    LightClient,
    PublicRpc,
    OfficialExplorerApi,
    ThirdPartyExplorerApi,
    MultiSource,
    ZkVmProof,
    ManualReview,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DormancyStatus {
    Active,
    Dormant,
    Unknown,
}

fn default_proof_type() -> String {
    "ed25519".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DormancyProof {
    pub version: String,
    pub chain_id: String,
    pub address: String,
    pub dormant_since_block: u64,
    pub current_block: u64,
    pub threshold_blocks: u64,
    pub signer_pubkey: Option<String>,
    pub signature: Option<String>,
    pub evm_wallet: Option<String>,
    /// Legacy claim type index (matches LegacyClaimType in Resurgence). The
    /// scan path uses 5 (PublicRpcEvidenceProof); zk proofs use 8.
    #[serde(default)]
    pub claim_type: u8,
    #[serde(default = "default_proof_type")]
    pub proof_type: String, // "ed25519" or "sp1_groth16"
    pub zk_proof: Option<String>, // Hex-encoded on-chain SP1 Groth16 proof bytes
    pub zk_proof_bincode: Option<String>, // Optional full proof struct for off-chain verification
    pub public_inputs: Option<String>, // Hex-encoded public inputs/commitments
    #[serde(default)]
    pub confidence_tier: u8,
    /// zk proof version: 0/1 = legacy v1, 2 = checkpoint-anchored v2.
    #[serde(default)]
    pub zk_proof_version: u8,
    /// BaaLS-signed v2 activity checkpoint (only set for v2 proofs).
    #[serde(default)]
    pub checkpoint: Option<crate::dormancy_v2::ZkCheckpoint>,
    /// EIP-712 checkpoint signature (`0x`-prefixed hex): 65-byte EOA or EIP-1271 Safe blob, only for v2.
    #[serde(default)]
    pub checkpoint_signature: Option<String>,
    /// Canonical `keccak256(bytes(wallet))` for v2 proof JSON consumers.
    #[serde(default)]
    pub source_address_hash: Option<String>,
    /// Canonical `proofHashV2` binding the checkpoint tip/root for v2 proof JSON consumers.
    #[serde(default)]
    pub proof_hash_v2: Option<String>,
    /// 256 SMT siblings (leaf-to-root) for v2 proof JSON consumers.
    #[serde(default)]
    pub activity_proof: Option<Vec<String>>,
}

impl DormancyProof {
    pub fn message_to_sign(&self) -> Vec<u8> {
        let mut msg = Vec::new();
        msg.extend_from_slice(self.version.as_bytes());
        msg.push(b':');
        msg.extend_from_slice(self.chain_id.as_bytes());
        msg.push(b':');
        msg.extend_from_slice(self.address.as_bytes());
        msg.push(b':');
        msg.extend_from_slice(&self.dormant_since_block.to_be_bytes());
        msg.extend_from_slice(&self.current_block.to_be_bytes());
        msg.extend_from_slice(&self.threshold_blocks.to_be_bytes());
        msg
    }

    pub fn sign(&mut self, keypair: &crate::signing::OperatorKeypair) {
        let msg = self.message_to_sign();
        let sig = keypair.sign(&msg);
        self.signer_pubkey = Some(hex::encode(keypair.verifying_key_bytes()));
        self.signature = Some(hex::encode(sig.to_bytes()));
    }

    pub fn verify(&self) -> bool {
        let (pubkey_hex, sig_hex) = match (&self.signer_pubkey, &self.signature) {
            (Some(p), Some(s)) => (p, s),
            _ => return false,
        };
        let pubkey_bytes = match hex::decode(pubkey_hex) {
            Ok(b) => b,
            Err(_) => return false,
        };
        let sig_bytes = match hex::decode(sig_hex) {
            Ok(b) => b,
            Err(_) => return false,
        };
        let pubkey_arr: [u8; 32] = match pubkey_bytes.try_into() {
            Ok(a) => a,
            Err(_) => return false,
        };
        let sig_arr: [u8; 64] = match sig_bytes.try_into() {
            Ok(a) => a,
            Err(_) => return false,
        };
        let msg = self.message_to_sign();
        crate::signing::verify_signature(&pubkey_arr, &sig_arr, &msg)
    }

    /// Returns true when the dormancy window satisfies the configured threshold.
    pub fn meets_dormancy_threshold(&self) -> bool {
        self.current_block >= self.dormant_since_block
            && self.current_block.saturating_sub(self.dormant_since_block) >= self.threshold_blocks
    }
}
