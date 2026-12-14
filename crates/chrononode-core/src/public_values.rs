//! Public values committed by the SP1 dormancy program.
//!
//! The Resurgence hub's `SP1DormancyVerifier` binds a claim to its proof by requiring the
//! proof's public values to equal, byte for byte,
//!
//! ```text
//! abi.encode(bytes32 chainId, string walletAddress, uint64 dormantSinceBlock,
//!            uint64 currentBlock, uint64 thresholdBlocks, address recipient)
//! ```
//!
//! where `chainId` is the chain name as right-padded ASCII (ethers
//! `encodeBytes32String("bitcoin")`) and `recipient` is the EVM address that receives the
//! reward. This file has no dependencies beyond `hex` and `alloc`, so the guest program
//! includes it directly (`#[path]`) and the host tests the exact same code.

extern crate alloc;

use alloc::vec::Vec;

/// Chain name as a Solidity `bytes32`: ASCII bytes, right-padded with zeros.
pub fn chain_id_bytes32(chain_id: &str) -> Result<[u8; 32], &'static str> {
    let bytes = chain_id.as_bytes();
    if bytes.is_empty() {
        return Err("chain_id is empty");
    }
    if bytes.len() > 32 {
        return Err("chain_id is longer than 32 bytes");
    }
    if !chain_id.is_ascii() {
        return Err("chain_id must be ASCII");
    }
    let mut out = [0u8; 32];
    out[..bytes.len()].copy_from_slice(bytes);
    Ok(out)
}

/// Parse a `0x`-prefixed, 20-byte EVM address. The zero address is rejected because the hub
/// rejects it as a recipient.
pub fn parse_evm_address(address: &str) -> Result<[u8; 20], &'static str> {
    let hex_part = address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))
        .ok_or("recipient must start with 0x")?;
    if hex_part.len() != 40 {
        return Err("recipient must be 20 bytes (40 hex characters)");
    }
    let mut out = [0u8; 20];
    hex::decode_to_slice(hex_part, &mut out).map_err(|_| "recipient is not valid hex")?;
    if out == [0u8; 20] {
        return Err("recipient must not be the zero address");
    }
    Ok(out)
}

fn u64_word(value: u64) -> [u8; 32] {
    let mut word = [0u8; 32];
    word[24..].copy_from_slice(&value.to_be_bytes());
    word
}

/// ABI-encode the dormancy claim exactly as `SP1DormancyVerifier.expectedPublicValues` does.
pub fn encode_dormancy_public_values(
    chain_id: &str,
    wallet_address: &str,
    dormant_since_block: u64,
    current_block: u64,
    threshold_blocks: u64,
    recipient: &str,
) -> Result<Vec<u8>, &'static str> {
    let chain = chain_id_bytes32(chain_id)?;
    let recipient = parse_evm_address(recipient)?;
    let wallet = wallet_address.as_bytes();
    if wallet.is_empty() {
        return Err("wallet address is empty");
    }

    // Six head words; the string is dynamic, so its head word is the offset to its tail.
    const HEAD_WORDS: u64 = 6;
    let padded_len = wallet.len().div_ceil(32) * 32;
    let mut out = Vec::with_capacity(32 * 7 + padded_len);

    out.extend_from_slice(&chain);
    out.extend_from_slice(&u64_word(HEAD_WORDS * 32));
    out.extend_from_slice(&u64_word(dormant_since_block));
    out.extend_from_slice(&u64_word(current_block));
    out.extend_from_slice(&u64_word(threshold_blocks));
    let mut recipient_word = [0u8; 32];
    recipient_word[12..].copy_from_slice(&recipient);
    out.extend_from_slice(&recipient_word);

    // Tail: string length, then the bytes padded to a whole word.
    out.extend_from_slice(&u64_word(wallet.len() as u64));
    out.extend_from_slice(wallet);
    out.resize(32 * 7 + padded_len, 0);
    Ok(out)
}

/// ABI-encode the v2 public values exactly as `SP1DormancyVerifierV2.expectedPublicValuesV2` does:
///
/// ```text
/// abi.encode(bytes32 chainId, string walletAddress, uint64 dormantSinceBlock,
///            uint64 currentBlock, uint64 thresholdBlocks, address recipient,
///            bytes32 tipHash, bytes32 activityRoot, uint64 lastActivity, uint64 firstSeen)
/// ```
#[allow(clippy::too_many_arguments)] // mirrors the Solidity ABI one field per argument
pub fn encode_dormancy_public_values_v2(
    chain_id: &str,
    wallet_address: &str,
    dormant_since_block: u64,
    current_block: u64,
    threshold_blocks: u64,
    recipient: &str,
    tip_hash: &[u8; 32],
    activity_root: &[u8; 32],
    last_activity: u64,
    first_seen: u64,
) -> Result<Vec<u8>, &'static str> {
    let chain = chain_id_bytes32(chain_id)?;
    let recipient = parse_evm_address(recipient)?;
    let wallet = wallet_address.as_bytes();
    if wallet.is_empty() {
        return Err("wallet address is empty");
    }
    if wallet.len() > 128 {
        return Err("wallet address is longer than 128 bytes");
    }
    if tip_hash == &[0u8; 32] || activity_root == &[0u8; 32] {
        return Err("tip hash and activity root must be non-zero");
    }

    // Ten head words; the string is dynamic, so its head word is the offset to its tail.
    const HEAD_WORDS: u64 = 10;
    let padded_len = wallet.len().div_ceil(32) * 32;
    let mut out = Vec::with_capacity(32 * 11 + padded_len);

    out.extend_from_slice(&chain);
    out.extend_from_slice(&u64_word(HEAD_WORDS * 32));
    out.extend_from_slice(&u64_word(dormant_since_block));
    out.extend_from_slice(&u64_word(current_block));
    out.extend_from_slice(&u64_word(threshold_blocks));
    let mut recipient_word = [0u8; 32];
    recipient_word[12..].copy_from_slice(&recipient);
    out.extend_from_slice(&recipient_word);
    out.extend_from_slice(tip_hash);
    out.extend_from_slice(activity_root);
    out.extend_from_slice(&u64_word(last_activity));
    out.extend_from_slice(&u64_word(first_seen));

    // Tail: string length, then the bytes padded to a whole word.
    out.extend_from_slice(&u64_word(wallet.len() as u64));
    out.extend_from_slice(wallet);
    out.resize(32 * 11 + padded_len, 0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECIPIENT: &str = "0x00000000000000000000000000000000000000aa";

    #[test]
    fn chain_id_is_right_padded_ascii() {
        let id = chain_id_bytes32("bitcoin").unwrap();
        assert_eq!(&id[..7], b"bitcoin");
        assert!(id[7..].iter().all(|b| *b == 0));
        assert!(chain_id_bytes32("").is_err());
        assert!(chain_id_bytes32(&"x".repeat(33)).is_err());
    }

    #[test]
    fn recipient_is_validated() {
        assert!(parse_evm_address(RECIPIENT).is_ok());
        assert!(parse_evm_address("00000000000000000000000000000000000000aa").is_err());
        assert!(parse_evm_address("0x00aa").is_err());
        assert!(parse_evm_address("0xzz000000000000000000000000000000000000aa").is_err());
        assert!(parse_evm_address("0x0000000000000000000000000000000000000000").is_err());
    }

    /// Expected bytes computed with ethers v6:
    /// AbiCoder.defaultAbiCoder().encode(
    ///   ["bytes32","string","uint64","uint64","uint64","address"],
    ///   [encodeBytes32String("bitcoin"), "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa",
    ///    100000, 850000, 26280, "0x00000000000000000000000000000000000000aa"])
    #[test]
    fn matches_solidity_abi_encode() {
        let encoded = encode_dormancy_public_values(
            "bitcoin",
            "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa",
            100_000,
            850_000,
            26_280,
            RECIPIENT,
        )
        .unwrap();
        let expected = concat!(
            "626974636f696e00000000000000000000000000000000000000000000000000",
            "00000000000000000000000000000000000000000000000000000000000000c0",
            "00000000000000000000000000000000000000000000000000000000000186a0",
            "00000000000000000000000000000000000000000000000000000000000cf850",
            "00000000000000000000000000000000000000000000000000000000000066a8",
            "00000000000000000000000000000000000000000000000000000000000000aa",
            "0000000000000000000000000000000000000000000000000000000000000022",
            "3141317a5031655035514765666932444d505466544c35534c6d763744697666",
            "4e61000000000000000000000000000000000000000000000000000000000000",
        );
        assert_eq!(hex::encode(&encoded), expected);
    }

    #[test]
    fn rejects_missing_recipient() {
        assert!(encode_dormancy_public_values("bitcoin", "addr", 1, 2, 1, "").is_err());
    }

    /// Shared golden vector with Resurgence-Protocol `test/ZkPublicValuesVector.test.js`.
    /// SP1DormancyVerifier rejects a claim unless keccak256(public values) equals the hash of
    /// `expectedPublicValues(...)`, so both repos pin the same bytes and hash. If either side
    /// changes, update both together.
    #[test]
    fn matches_resurgence_golden_vector() {
        use sha3::{Digest, Keccak256};

        let encoded = encode_dormancy_public_values(
            "bitcoin",
            "bc1qexamplewallettest000000000000000000000",
            800_000,
            850_000,
            144,
            "0x1234567890AbcdEF1234567890aBcdef12345678",
        )
        .unwrap();

        assert_eq!(encoded.len(), 288);
        // Second head word: offset of the dynamic wallet string.
        assert_eq!(
            hex::encode(&encoded[32..64]),
            "00000000000000000000000000000000000000000000000000000000000000c0"
        );
        // Sixth head word: the reward recipient, so the proof covers it.
        assert_eq!(
            hex::encode(&encoded[160..192]),
            "0000000000000000000000001234567890abcdef1234567890abcdef12345678"
        );
        assert_eq!(
            hex::encode(Keccak256::digest(&encoded)),
            "ac0bd894506a94d562fba4477a741743be5750f0a7cefee7b5be30124a68ca00"
        );
    }
    #[test]
    fn v2_public_values_match_the_canonical_vector() {
        let tip = [0x11u8; 32];
        let root = [0x22u8; 32];
        let values = encode_dormancy_public_values_v2(
            "bitcoin",
            "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq",
            800000,
            800010,
            10,
            "0x99220419A29220ab0A2CDE25bF2C9ACBEddeEB1E",
            &tip,
            &root,
            790000,
            1000,
        )
        .unwrap();
        assert_eq!(values.len(), 416);
        assert_eq!(
            crate::smt::keccak256(&values),
            [
                0x41, 0xf5, 0xa3, 0x17, 0x18, 0x53, 0x3f, 0x97, 0x1f, 0x22, 0xb4, 0x1a, 0x7e, 0xea,
                0x67, 0x19, 0x62, 0xa4, 0x58, 0xc5, 0xe3, 0x35, 0x81, 0xfe, 0x41, 0xc1, 0x01, 0xe7,
                0xf7, 0x40, 0x23, 0x04,
            ]
        );
        assert!(encode_dormancy_public_values_v2(
            "bitcoin",
            "",
            1,
            2,
            3,
            "0x00000000000000000000000000000000000000aa",
            &tip,
            &root,
            1,
            1
        )
        .is_err());
        assert!(encode_dormancy_public_values_v2(
            "bitcoin",
            &"x".repeat(129),
            1,
            2,
            3,
            "0x00000000000000000000000000000000000000aa",
            &tip,
            &root,
            1,
            1
        )
        .is_err());
    }
}
