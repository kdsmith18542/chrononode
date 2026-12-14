//! Shared v2 dormancy guest input and validation.
//!
//! The SP1 v2 guest includes this module directly, and the host uses it to build and test
//! inputs. The claim is proven against a BaaLS-signed checkpoint and a 256-depth sparse
//! activity proof; there is no block scan and no `dormancySeconds`/`confidenceTier` input.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::public_values::encode_dormancy_public_values_v2;
use crate::smt::{
    activity_key, activity_leaf, decode_bytes32_hex, parse_bytes32_hex, verify_activity_proof,
    TREE_DEPTH,
};

pub const MAX_WALLET_BYTES: usize = 128;

/// BaaLS-signed activity checkpoint, matching `SP1DormancyVerifierV2.ZkCheckpoint` and BaaLS
/// `src/checkpoint.rs` field-for-field (snake_case JSON).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ZkCheckpoint {
    pub source_chain_id: String,
    pub tip_height: u64,
    pub tip_hash: String,
    pub indexed_from_height: u64,
    pub indexed_height: u64,
    pub activity_root: String,
    pub checkpoint_time: u64,
    pub nonce: u64,
}

/// Input committed to the v2 guest. JSON field names match the BaaLS/CLI builder.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GuestInputV2 {
    pub source_chain_id: String,
    pub address: String,
    pub dormant_since_block: u64,
    pub current_block: u64,
    pub threshold_blocks: u64,
    pub recipient: String,
    pub tip_hash: String,
    pub activity_root: String,
    pub last_activity: u64,
    pub first_seen: u64,
    /// Exactly 256 sibling hashes, leaf-to-root, `0x`-prefixed lowercase hex.
    pub address_proof: Vec<String>,
}

/// Validate every guest-side invariant and return the exact v2 public-values blob.
///
/// Checks, in order: window, chain/recipient, wallet length/whitespace, tip/root hex,
/// proof length and sibling hex, activity consistency, and the SMT root.
pub fn validate_and_encode(input: &GuestInputV2) -> Result<Vec<u8>, &'static str> {
    if input.current_block < input.dormant_since_block {
        return Err("current_block must be >= dormant_since_block");
    }
    if input.threshold_blocks == 0 {
        return Err("threshold_blocks must be non-zero");
    }
    if input.current_block - input.dormant_since_block < input.threshold_blocks {
        return Err("dormancy window does not satisfy threshold");
    }

    let address = input.address.as_str();
    if address.is_empty() {
        return Err("wallet address is empty");
    }
    if address.len() > MAX_WALLET_BYTES {
        return Err("wallet address is longer than 128 bytes");
    }
    if address.trim() != address || address.chars().any(|c| c.is_whitespace()) {
        return Err("wallet address contains whitespace");
    }

    let tip_hash = parse_bytes32_hex(&input.tip_hash)?;
    let activity_root = parse_bytes32_hex(&input.activity_root)?;

    if input.address_proof.len() != TREE_DEPTH {
        return Err("address proof must contain exactly 256 siblings");
    }
    let mut siblings = Vec::with_capacity(TREE_DEPTH);
    for sibling in &input.address_proof {
        siblings.push(decode_bytes32_hex(sibling)?);
    }

    if input.first_seen == 0 {
        return Err("first_seen must be non-zero (empty leaf)");
    }
    if input.first_seen > input.last_activity {
        return Err("first_seen must be <= last_activity");
    }
    if input.last_activity > input.dormant_since_block {
        return Err("last_activity must be <= dormant_since_block");
    }
    if input.first_seen > input.dormant_since_block {
        return Err("first_seen must be <= dormant_since_block");
    }

    let key = activity_key(&input.source_chain_id, address)?;
    let leaf = activity_leaf(input.last_activity, input.first_seen);
    if !verify_activity_proof(&key, &leaf, &siblings, &activity_root) {
        return Err("activity proof does not match activity_root");
    }

    encode_dormancy_public_values_v2(
        &input.source_chain_id,
        address,
        input.dormant_since_block,
        input.current_block,
        input.threshold_blocks,
        &input.recipient,
        &tip_hash,
        &activity_root,
        input.last_activity,
        input.first_seen,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity_index::SparseMerkleTree;

    const WALLET: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";
    const RECIPIENT: &str = "0x99220419A29220ab0A2CDE25bF2C9ACBEddeEB1E";

    fn fixture() -> (GuestInputV2, [u8; 32]) {
        let mut tree = SparseMerkleTree::new();
        tree.insert("bitcoin", WALLET, 790000, 1000);
        let proof = tree.prove("bitcoin", WALLET).unwrap();
        let root = tree.root();
        let input = GuestInputV2 {
            source_chain_id: "bitcoin".to_string(),
            address: WALLET.to_string(),
            dormant_since_block: 800000,
            current_block: 800010,
            threshold_blocks: 10,
            recipient: RECIPIENT.to_string(),
            tip_hash: format!("0x{}", "11".repeat(32)),
            activity_root: format!("0x{}", hex::encode(root)),
            last_activity: 790000,
            first_seen: 1000,
            address_proof: proof
                .iter()
                .map(|s| format!("0x{}", hex::encode(s)))
                .collect(),
        };
        (input, root)
    }

    #[test]
    fn valid_input_encodes_the_v2_public_values() {
        let (input, root) = fixture();
        let values = validate_and_encode(&input).unwrap();
        assert_eq!(values.len(), 416);
        // The blob's activity root is the tree root.
        assert_eq!(&values[32 * 7..32 * 8], &root[..]);
    }

    #[test]
    fn empty_or_malformed_proofs_fail() {
        let (mut input, _) = fixture();
        let proof = input.address_proof.clone();

        input.address_proof = Vec::new();
        assert!(validate_and_encode(&input).is_err());

        input.address_proof = proof[..255].to_vec();
        assert!(validate_and_encode(&input).is_err());

        let mut too_long = proof.clone();
        too_long.push(proof[0].clone());
        input.address_proof = too_long;
        assert!(validate_and_encode(&input).is_err());

        input.address_proof = proof;
        input.address_proof[0] = "0xzz".to_string();
        assert!(validate_and_encode(&input).is_err());
    }

    #[test]
    fn wrong_sibling_order_fails() {
        let (mut input, _) = fixture();
        input.address_proof.swap(0, 1);
        assert!(validate_and_encode(&input).is_err());
    }

    #[test]
    fn invented_address_and_empty_leaf_fail() {
        let (mut input, _) = fixture();
        input.first_seen = 0;
        assert!(validate_and_encode(&input).is_err());

        let (mut input, _) = fixture();
        input.last_activity = input.dormant_since_block + 1;
        assert!(validate_and_encode(&input).is_err());

        let (mut input, _) = fixture();
        input.first_seen = input.last_activity + 1;
        assert!(validate_and_encode(&input).is_err());

        let (mut input, _) = fixture();
        input.address = "bc1qnotinthetree".to_string();
        assert!(validate_and_encode(&input).is_err());
    }

    #[test]
    fn wrong_tip_or_root_fails() {
        let (mut input, _) = fixture();
        input.activity_root = format!("0x{}", "33".repeat(32));
        assert!(validate_and_encode(&input).is_err());

        let (mut input, _) = fixture();
        input.tip_hash = format!("0x{}", "00".repeat(32));
        assert!(validate_and_encode(&input).is_err());
    }

    #[test]
    fn window_and_recipient_failures_are_rejected() {
        let (mut input, _) = fixture();
        input.current_block = input.dormant_since_block + 9;
        assert!(validate_and_encode(&input).is_err());

        let (mut input, _) = fixture();
        input.threshold_blocks = 0;
        assert!(validate_and_encode(&input).is_err());

        let (mut input, _) = fixture();
        input.recipient = "0x0000000000000000000000000000000000000000".to_string();
        assert!(validate_and_encode(&input).is_err());
    }

    #[test]
    fn wallet_length_and_whitespace_are_rejected() {
        let (mut input, _) = fixture();
        input.address = String::new();
        assert!(validate_and_encode(&input).is_err());

        let (mut input, _) = fixture();
        input.address = "x".repeat(129);
        assert!(validate_and_encode(&input).is_err());

        let (mut input, _) = fixture();
        input.address = format!(" {} ", WALLET);
        assert!(validate_and_encode(&input).is_err());
    }
}
