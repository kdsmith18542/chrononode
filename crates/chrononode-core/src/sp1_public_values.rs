//! Encoding of the SP1 dormancy public values.
//!
//! The hub's `SP1DormancyVerifier._checkClaim` hashes the proof's public values and compares them
//! to `keccak256(abi.encode(chainId, walletAddress, dormantSinceBlock, currentBlock,
//! thresholdBlocks, recipient))`. The guest program must therefore commit exactly those bytes,
//! as one blob, including the recipient.
//!
//! The guest crate (`chrononode-zkvm-program`) is excluded from this workspace and builds only
//! with the SP1 toolchain, so it cannot be unit-tested here. It carries an identical copy of
//! `encode_dormancy_public_values`; the tests below pin the encoding against a vector produced by
//! Solidity, so a change on either side that breaks compatibility fails here.

/// Solidity `abi.encode(bytes32, string, uint64, uint64, uint64, address)`.
///
/// Head: chainId | offset(0xc0) | dormantSinceBlock | currentBlock | thresholdBlocks | recipient
/// Tail: string length, then the UTF-8 bytes right-padded to a 32-byte boundary.
pub fn encode_dormancy_public_values(
    chain_id: &str,
    wallet_address: &str,
    dormant_since_block: u64,
    current_block: u64,
    threshold_blocks: u64,
    recipient: &str,
) -> Vec<u8> {
    fn word_u64(v: u64) -> [u8; 32] {
        let mut w = [0u8; 32];
        w[24..].copy_from_slice(&v.to_be_bytes());
        w
    }

    let mut chain_word = [0u8; 32];
    let chain_bytes = chain_id.as_bytes();
    assert!(chain_bytes.len() <= 32, "chain_id longer than bytes32");
    chain_word[..chain_bytes.len()].copy_from_slice(chain_bytes);

    let recipient_raw = hex::decode(recipient.trim_start_matches("0x")).expect("recipient hex");
    assert_eq!(recipient_raw.len(), 20, "recipient must be a 20-byte address");
    let mut recipient_word = [0u8; 32];
    recipient_word[12..].copy_from_slice(&recipient_raw);

    let wallet_bytes = wallet_address.as_bytes();
    let padded_len = wallet_bytes.len().div_ceil(32) * 32;

    let mut out = Vec::with_capacity(224 + padded_len);
    out.extend_from_slice(&chain_word);
    out.extend_from_slice(&word_u64(192));
    out.extend_from_slice(&word_u64(dormant_since_block));
    out.extend_from_slice(&word_u64(current_block));
    out.extend_from_slice(&word_u64(threshold_blocks));
    out.extend_from_slice(&recipient_word);
    out.extend_from_slice(&word_u64(wallet_bytes.len() as u64));
    out.extend_from_slice(wallet_bytes);
    out.resize(224 + padded_len, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::encode_dormancy_public_values;

    /// Produced by ethers (Solidity ABI) for
    /// abi.encode(encodeBytes32String("bitcoin"), "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa",
    ///            100000, 850000, 262800, 0x201624cBa366250D08bCdA95e6eF64151687A447).
    const GOLDEN: &str = "626974636f696e0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000c000000000000000000000000000000000000000000000000000000000000186a000000000000000000000000000000000000000000000000000000000000cf8500000000000000000000000000000000000000000000000000000000000040290000000000000000000000000201624cba366250d08bcda95e6ef64151687a44700000000000000000000000000000000000000000000000000000000000000223141317a5031655035514765666932444d505466544c35534c6d7637446976664e61000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn encodes_exactly_like_solidity() {
        let got = encode_dormancy_public_values(
            "bitcoin",
            "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa",
            100_000,
            850_000,
            262_800,
            "0x201624cBa366250D08bCdA95e6eF64151687A447",
        );
        assert_eq!(hex::encode(&got), GOLDEN);
        assert_eq!(got.len(), 288);
    }

    #[test]
    fn recipient_is_in_the_last_head_word() {
        let got = encode_dormancy_public_values(
            "bitcoin",
            "abc",
            1,
            2,
            1,
            "0x201624cBa366250D08bCdA95e6eF64151687A447",
        );
        // 6 head words, then length + one padded word
        assert_eq!(got.len(), 192 + 64);
        assert_eq!(&got[160..172], &[0u8; 12]);
        assert_eq!(
            hex::encode(&got[172..192]),
            "201624cba366250d08bcda95e6ef64151687a447"
        );
        // tail length == 3, right-padded
        assert_eq!(got[223], 3);
        assert_eq!(&got[224..227], b"abc");
    }
}
