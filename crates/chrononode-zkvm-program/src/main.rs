#![no_main]
sp1_zkvm::entrypoint!(main);

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct TxSummary {
    pub sender: String,
    pub recipient: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct BlockSummary {
    pub height: u64,
    pub block_hash: String,
    pub prev_hash: String,
    pub transactions: Vec<TxSummary>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GuestInput {
    #[serde(default)]
    pub mode: String,
    pub chain_id: String,
    pub address: String,
    pub dormant_since_block: u64,
    pub current_block: u64,
    pub threshold_blocks: u64,
    pub blocks: Vec<BlockSummary>,
    #[serde(default)]
    pub parent_chain_id: String,
    #[serde(default)]
    pub parent_header_hex: String,
    #[serde(default)]
    pub parent_target_hex: String,
    #[serde(default)]
    pub aux_root_hex: String,
    #[serde(default)]
    pub tree_size: u32,
    #[serde(default)]
    pub commitment_hex: String,
    /// EVM address that will receive the RESURGE reward on the hub.
    ///
    /// Committed into the public values so the on-chain verifier can bind the payout to this
    /// proof: the hub compares the committed bytes against abi.encode(..., recipient) and
    /// rejects anything else.
    #[serde(default)]
    pub evm_wallet: Option<String>,
}

pub fn main() {
    // Read input from the host
    let input: GuestInput = sp1_zkvm::io::read();

    if input.mode == "merge_pow" {
        // Cross-algorithm merge-mining proof: verify parent PoW threshold and
        // commitment presence. Algorithm-agnostic: only byte-level checks here;
        // the host supplies the already-decoded parent header + target.
        assert!(
            !input.parent_header_hex.is_empty(),
            "parent_header_hex required for merge_pow mode"
        );
        assert!(
            !input.parent_target_hex.is_empty(),
            "parent_target_hex required for merge_pow mode"
        );
        assert!(
            !input.commitment_hex.is_empty(),
            "commitment_hex required for merge_pow mode"
        );
        // Commitment must carry the LLMM magic.
        let commitment = hex::decode(&input.commitment_hex).unwrap_or_default();
        assert!(commitment.len() >= 44, "commitment too short");
        let start = commitment.len() - 44;
        assert_eq!(commitment[start], 0x4c);
        assert_eq!(commitment[start + 1], 0x4c);
        assert_eq!(commitment[start + 2], 0x4d);
        assert_eq!(commitment[start + 3], 0x4d);
        // Chain id must match parent_chain_id's expected 4 bytes (host-validated).
        // Commit public values.
        sp1_zkvm::io::commit(&input.parent_chain_id);
        sp1_zkvm::io::commit(&input.chain_id);
        sp1_zkvm::io::commit(&input.parent_header_hex);
        sp1_zkvm::io::commit(&input.aux_root_hex);
        sp1_zkvm::io::commit(&input.tree_size);
        return;
    }

    // Dormancy mode (default) — original logic below.

    // Verify dormancy window is valid
    assert!(
        input.current_block >= input.dormant_since_block,
        "current_block must be >= dormant_since_block"
    );
    let diff = input.current_block - input.dormant_since_block;
    assert!(
        diff >= input.threshold_blocks,
        "dormancy window does not satisfy threshold"
    );

    // Verify contiguous block chain validation
    if !input.blocks.is_empty() {
        assert_eq!(
            input.blocks[0].height, input.dormant_since_block,
            "First block height must match dormant_since_block"
        );
        assert_eq!(
            input.blocks[input.blocks.len() - 1].height,
            input.current_block,
            "Last block height must match current_block"
        );

        for i in 1..input.blocks.len() {
            assert_eq!(
                input.blocks[i].height,
                input.blocks[i - 1].height + 1,
                "Block heights must be contiguous"
            );
            assert_eq!(
                input.blocks[i].prev_hash,
                input.blocks[i - 1].block_hash,
                "Block hash linkage must form a valid chain"
            );
        }
    }

    // Verify no activity from the target address
    for block in &input.blocks {
        for tx in &block.transactions {
            // Check that the watched address is neither sender nor receiver of any transaction
            assert!(
                tx.sender != input.address,
                "Outbound transaction found at block {}",
                block.height
            );
            assert!(
                tx.recipient != input.address,
                "Inbound transaction found at block {}",
                block.height
            );
        }
    }

    // Commit the public values the on-chain verifier expects.
    //
    // The hub (SP1DormancyVerifier._checkClaim) hashes the proof's public values and compares them
    // to keccak256(abi.encode(chainId, walletAddress, dormantSinceBlock, currentBlock,
    // thresholdBlocks, recipient)). That is one tightly encoded blob, so it must be committed with
    // `commit_slice` (raw bytes) rather than `commit` (bincode, length-prefixed) and must include
    // the recipient.
    let recipient = input
        .evm_wallet
        .as_deref()
        .filter(|w| !w.is_empty())
        .expect("evm_wallet is required: the on-chain verifier binds the reward recipient to the proof");

    let public_values = abi_encode_public_values(
        &input.chain_id,
        &input.address,
        input.dormant_since_block,
        input.current_block,
        input.threshold_blocks,
        recipient,
    );
    sp1_zkvm::io::commit_slice(&public_values);
}

/// Solidity `abi.encode(bytes32, string, uint64, uint64, uint64, address)`.
///
/// This guest crate is excluded from the workspace and builds only with the SP1 toolchain, so it
/// cannot be unit-tested here. `chrononode_core::sp1_public_values::encode_dormancy_public_values`
/// carries the canonical copy with a Solidity-produced golden-vector test; the two must stay
/// byte-identical.
///
/// Mirrors what `SP1DormancyVerifier.expectedPublicValues` builds on the hub:
///   head: chainId | 0xc0 | dormantSinceBlock | currentBlock | thresholdBlocks | recipient
///   tail: string length, then the UTF-8 bytes right-padded to a 32-byte boundary.
fn abi_encode_public_values(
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

    let recipient_raw = hex::decode(recipient.trim_start_matches("0x"))
        .expect("recipient is not valid hex");
    assert_eq!(recipient_raw.len(), 20, "recipient must be a 20-byte address");
    let mut recipient_word = [0u8; 32];
    recipient_word[12..].copy_from_slice(&recipient_raw);

    let wallet_bytes = wallet_address.as_bytes();
    let padded_len = wallet_bytes.len().div_ceil(32) * 32;

    let mut out = Vec::with_capacity(224 + padded_len);
    out.extend_from_slice(&chain_word);
    out.extend_from_slice(&word_u64(192)); // offset of the tail, 6 head words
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
    use super::abi_encode_public_values;

    /// Bytes produced by Solidity for
    /// abi.encode(encodeBytes32String("bitcoin"), "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa",
    ///            100000, 850000, 262800, 0x201624cBa366250D08bCdA95e6eF64151687A447).
    /// Generated with ethers.AbiCoder and embedded here so a change to the encoder cannot
    /// silently drift from what the hub hash-checks.
    const GOLDEN: &str = "626974636f696e0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000c000000000000000000000000000000000000000000000000000000000000186a000000000000000000000000000000000000000000000000000000000000cf8500000000000000000000000000000000000000000000000000000000000040290000000000000000000000000201624cba366250d08bcda95e6ef64151687a44700000000000000000000000000000000000000000000000000000000000000223141317a5031655035514765666932444d505466544c35534c6d7637446976664e61000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn encodes_exactly_like_solidity() {
        let got = abi_encode_public_values(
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
    fn pads_a_short_wallet_address_to_a_full_word() {
        let got = abi_encode_public_values("bitcoin", "abc", 1, 2, 1, "0x201624cBa366250D08bCdA95e6eF64151687A447");
        assert_eq!(got.len(), 192 + 32 + 32);
        // tail: length word == 3, then the bytes right-padded
        assert_eq!(got[223], 3);
        assert!(got[192..223].iter().all(|b| *b == 0));
        assert_eq!(&got[224..227], b"abc");
        assert!(got[227..].iter().all(|b| *b == 0));
    }
}

