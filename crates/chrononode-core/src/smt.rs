//! Sparse Merkle tree primitives shared by ChronoNode and the SP1 guest.
//!
//! The tree is fixed at depth 256. Keys are
//! `keccak256(abi.encode(bytes32 sourceChainId, string canonicalWallet))`; leaves are
//! `keccak256(abi.encode(uint64 lastActivity, uint64 firstSeen))`. Empty subtree hashes are
//! `E[0] = bytes32(0)`, `E[i+1] = keccak256(E[i] || E[i])`. See docs/zk-plan-v2.md §3.
//!
//! This module is `no_std` + `alloc` so the guest can include it directly. The mutable tree
//! lives in `activity_index.rs` (host-only).

extern crate alloc;

use alloc::vec::Vec;

use sha3::{Digest, Keccak256};

pub const TREE_DEPTH: usize = 256;

/// Keccak-256 of `data`.
pub fn keccak256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Keccak256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&out);
    hash
}

fn u64_word(value: u64) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[24..].copy_from_slice(&value.to_be_bytes());
    word
}

/// Canonical wallet representation used by the SMT and one-claim key.
///
/// Bitcoin bech32/bech32m strings are lowercased; mixed-case bech32 is rejected instead of
/// silently rewritten. Base58 strings (Bitcoin legacy, Dogecoin) stay case-sensitive. Every
/// chain trims surrounding whitespace and rejects empty, overlong or embedded-whitespace values.
/// Must match BaaLS `canonicalize_wallet` and the claim builder.
pub fn canonicalize_address(chain_id: &str, address: &str) -> Result<String, &'static str> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err("wallet address is empty");
    }
    if trimmed.len() > 128 {
        return Err("wallet address is longer than 128 bytes");
    }
    if trimmed.chars().any(|c| c.is_whitespace()) {
        return Err("wallet address contains whitespace");
    }
    let lower = trimmed.to_ascii_lowercase();
    if chain_id.eq_ignore_ascii_case("bitcoin") && lower.starts_with("bc1") {
        let has_lower = trimmed.chars().any(|c| c.is_ascii_lowercase());
        let has_upper = trimmed.chars().any(|c| c.is_ascii_uppercase());
        if has_lower && has_upper {
            return Err("mixed-case bech32 address is not canonical");
        }
        return Ok(lower);
    }
    Ok(trimmed.to_string())
}

/// `abi.encode(uint64 lastActivity, uint64 firstSeen)`.
pub fn activity_leaf(last_activity: u64, first_seen: u64) -> [u8; 32] {
    let mut encoded = [0u8; 64];
    encoded[..32].copy_from_slice(&u64_word(last_activity));
    encoded[32..].copy_from_slice(&u64_word(first_seen));
    keccak256(&encoded)
}

/// `keccak256(abi.encode(bytes32 sourceChainId, string canonicalWallet))`.
pub fn activity_key(chain_id: &str, canonical_wallet: &str) -> Result<[u8; 32], &'static str> {
    let chain = crate::public_values::chain_id_bytes32(chain_id)?;
    if canonical_wallet.is_empty() {
        return Err("wallet address is empty");
    }
    if canonical_wallet.len() > 128 {
        return Err("wallet address is longer than 128 bytes");
    }

    let wallet = canonical_wallet.as_bytes();
    let padded = wallet.len().div_ceil(32) * 32;
    // head: bytes32 chain + offset (0x40); tail: length + padded wallet.
    let mut encoded = Vec::with_capacity(96 + padded);
    encoded.extend_from_slice(&chain);
    encoded.extend_from_slice(&u64_word(64));
    encoded.extend_from_slice(&u64_word(wallet.len() as u64));
    encoded.extend_from_slice(wallet);
    encoded.resize(96 + padded, 0);
    Ok(keccak256(&encoded))
}

/// Empty subtree hashes `E[0..=256]`.
pub fn empty_hashes() -> [[u8; 32]; TREE_DEPTH + 1] {
    let mut out = [[0u8; 32]; TREE_DEPTH + 1];
    for i in 0..TREE_DEPTH {
        let mut pair = [0u8; 64];
        pair[..32].copy_from_slice(&out[i]);
        pair[32..].copy_from_slice(&out[i]);
        out[i + 1] = keccak256(&pair);
    }
    out
}

/// Bit `i` of a key, MSB-first (`i = 0` is the most significant bit).
pub fn key_bit(key: &[u8; 32], i: usize) -> u8 {
    (key[i / 8] >> (7 - (i % 8))) & 1
}

fn hash_pair(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut pair = [0u8; 64];
    pair[..32].copy_from_slice(left);
    pair[32..].copy_from_slice(right);
    keccak256(&pair)
}

/// Verify a 256-sibling leaf-to-root proof. Empty siblings must carry the correct `E[d]`
/// value (they are not encoded as zero); the guest rejects a proof whose root does not match.
pub fn verify_activity_proof(
    key: &[u8; 32],
    leaf: &[u8; 32],
    siblings: &[[u8; 32]],
    root: &[u8; 32],
) -> bool {
    if siblings.len() != TREE_DEPTH || leaf == &[0u8; 32] || root == &[0u8; 32] {
        return false;
    }
    let mut hash = *leaf;
    for (i, sibling) in siblings.iter().enumerate() {
        // siblings[0] is the leaf-level sibling, so it consumes the least significant key bit
        // (bit 255). Walking leaf-to-root therefore consumes key bits MSB-first in reverse.
        hash = if key_bit(key, TREE_DEPTH - 1 - i) == 0 {
            hash_pair(&hash, sibling)
        } else {
            hash_pair(sibling, &hash)
        };
    }
    hash == *root
}

/// Decode a `0x`-prefixed 32-byte hex value (zero allowed; used for proof siblings).
pub fn decode_bytes32_hex(value: &str) -> Result<[u8; 32], &'static str> {
    let hex_part = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .ok_or("hash must start with 0x")?;
    if hex_part.len() != 64 {
        return Err("hash must be 32 bytes (64 hex characters)");
    }
    let mut out = [0u8; 32];
    hex::decode_to_slice(hex_part, &mut out).map_err(|_| "hash is not valid hex")?;
    Ok(out)
}

/// Parse a `0x`-prefixed 32-byte hex value; rejects the zero hash.
pub fn parse_bytes32_hex(value: &str) -> Result<[u8; 32], &'static str> {
    let out = decode_bytes32_hex(value)?;
    if out == [0u8; 32] {
        return Err("hash must not be zero");
    }
    Ok(out)
}

/// `keccak256(bytes(canonicalWallet))`, the canonical `sourceAddressHash`.
pub fn source_address_hash(canonical_wallet: &str) -> [u8; 32] {
    keccak256(canonical_wallet.as_bytes())
}

/// Canonical `proofHashV2`:
/// `keccak256(abi.encode(bytes32 sourceChainId, string canonicalWallet, uint64 dormantSince,
/// uint64 current, uint64 threshold, bytes32 tipHash, bytes32 activityRoot))`.
pub fn proof_hash_v2(
    chain_id: &str,
    canonical_wallet: &str,
    dormant_since: u64,
    current: u64,
    threshold: u64,
    tip_hash: &[u8; 32],
    activity_root: &[u8; 32],
) -> Result<[u8; 32], &'static str> {
    let chain = crate::public_values::chain_id_bytes32(chain_id)?;
    if canonical_wallet.is_empty() {
        return Err("wallet address is empty");
    }
    let wallet = canonical_wallet.as_bytes();
    let padded = wallet.len().div_ceil(32) * 32;
    // head: 7 words (bytes32 chain, string offset, three u64, tip, root) = 224 bytes.
    let mut encoded = Vec::with_capacity(224 + padded + 32);
    encoded.extend_from_slice(&chain);
    encoded.extend_from_slice(&u64_word(224));
    encoded.extend_from_slice(&u64_word(dormant_since));
    encoded.extend_from_slice(&u64_word(current));
    encoded.extend_from_slice(&u64_word(threshold));
    encoded.extend_from_slice(tip_hash);
    encoded.extend_from_slice(activity_root);
    encoded.extend_from_slice(&u64_word(wallet.len() as u64));
    encoded.extend_from_slice(wallet);
    encoded.resize(224 + padded + 32, 0);
    Ok(keccak256(&encoded))
}

#[cfg(test)]
mod tests {
    use super::*;

    // From test/vectors/zk-v2-vectors.json (JS/Solidity canonical vector).
    const WALLET: &str = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";
    const SOURCE_HASH: &str = "664749bc041993bf56b9e8b233b9ddcc8abc7742f5a82f015a0d2256e0869a91";
    const PROOF_HASH: &str = "8afcef3b6c6875bd40e0ec2687ec94eb26f3ec7de52b345c252f984cb6410dcc";

    fn hex32(s: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        hex::decode_to_slice(s, &mut out).unwrap();
        out
    }

    #[test]
    fn source_address_hash_matches_the_canonical_vector() {
        assert_eq!(source_address_hash(WALLET), hex32(SOURCE_HASH));
    }

    #[test]
    fn proof_hash_v2_matches_the_canonical_vector() {
        let tip = hex32(&"11".repeat(32));
        let root = hex32(&"22".repeat(32));
        let hash = proof_hash_v2("bitcoin", WALLET, 800000, 800010, 10, &tip, &root).unwrap();
        assert_eq!(hash, hex32(PROOF_HASH));
    }

    #[test]
    fn canonicalize_matches_baals_and_the_claim_builder() {
        // Bech32 is case-insensitive, so uppercase and lowercase map to the same key.
        assert_eq!(
            canonicalize_address("bitcoin", "BC1QAR0SRRR7XFKVY5L643LYDNW9RE59GTZZWF5MDQ").unwrap(),
            WALLET
        );
        assert_eq!(canonicalize_address("bitcoin", WALLET).unwrap(), WALLET);
        // Mixed-case bech32 is rejected, not silently coerced.
        assert!(
            canonicalize_address("bitcoin", "Bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq").is_err()
        );
        // Base58 stays case-sensitive.
        let b58 = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";
        assert_eq!(canonicalize_address("bitcoin", b58).unwrap(), b58);
        assert_eq!(
            canonicalize_address("dogecoin", "DFundooostash7QQQq").unwrap(),
            "DFundooostash7QQQq"
        );
        assert!(canonicalize_address("bitcoin", "").is_err());
        assert!(canonicalize_address("bitcoin", " bc1q ").is_ok());
        assert!(canonicalize_address("bitcoin", "bc1q x").is_err());
        assert!(canonicalize_address("bitcoin", &"x".repeat(129)).is_err());
    }

    #[test]
    fn activity_key_is_stable_and_length_checked() {
        let key = activity_key("bitcoin", WALLET).unwrap();
        assert_eq!(key, activity_key("bitcoin", WALLET).unwrap());
        assert!(activity_key("bitcoin", "").is_err());
        assert!(activity_key("bitcoin", &"x".repeat(129)).is_err());
    }

    #[test]
    fn proof_verifies_and_wrong_sibling_fails() {
        let key = activity_key("bitcoin", WALLET).unwrap();
        let leaf = activity_leaf(790000, 1000);
        let empty = empty_hashes();
        // A single non-empty leaf: every sibling is the corresponding empty hash.
        let siblings: Vec<[u8; 32]> = (0..TREE_DEPTH).map(|i| empty[i]).collect();

        // Compute the root by hand through the same path.
        let mut root = leaf;
        for (i, sibling) in siblings.iter().enumerate() {
            root = if key_bit(&key, TREE_DEPTH - 1 - i) == 0 {
                let mut pair = [0u8; 64];
                pair[..32].copy_from_slice(&root);
                pair[32..].copy_from_slice(sibling);
                keccak256(&pair)
            } else {
                let mut pair = [0u8; 64];
                pair[..32].copy_from_slice(sibling);
                pair[32..].copy_from_slice(&root);
                keccak256(&pair)
            };
        }
        assert!(verify_activity_proof(&key, &leaf, &siblings, &root));

        let mut bad = siblings.clone();
        bad[0][0] ^= 1;
        assert!(!verify_activity_proof(&key, &leaf, &bad, &root));
        assert!(!verify_activity_proof(&key, &leaf, &siblings[..255], &root));
        assert!(!verify_activity_proof(&key, &[0u8; 32], &siblings, &root));
    }

    #[test]
    fn zero_hash_and_short_hex_are_rejected() {
        assert!(parse_bytes32_hex(&format!("0x{}", "00".repeat(32))).is_err());
        assert!(parse_bytes32_hex("0x1234").is_err());
        assert!(parse_bytes32_hex(&format!("0x{}", "11".repeat(32))).is_ok());
    }
    #[test]
    fn activity_key_and_leaf_match_independent_ethers_vectors() {
        let key = activity_key("bitcoin", WALLET).unwrap();
        assert_eq!(
            hex::encode(key),
            "e4b37c0b88d70caa3b2695e8644b961a1610ffc51bef88e28a26598cfe5bd84e"
        );
        let leaf = activity_leaf(790_000, 1_000);
        assert_eq!(
            hex::encode(leaf),
            "cb815e86db03074e5dfd5e3afe282177861f4495a5286fe3c8817edd400dd524"
        );
    }
}
