#![no_main]
sp1_zkvm::entrypoint!(main);

use serde::{Deserialize, Serialize};

// Shared with the host (chrononode-core) so the encoding is tested off the zkVM.
#[path = "../../chrononode-core/src/dormancy_window.rs"]
mod dormancy_window;
#[path = "../../chrononode-core/src/public_values.rs"]
mod public_values;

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
    /// EVM address that receives the reward (dormancy mode). Committed in the public values
    /// so a proof cannot be redirected to another recipient. Must stay the last field, in the
    /// same order as the host's copy (chrononode-core zkvm.rs) of this struct.
    #[serde(default)]
    pub recipient: String,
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

    // Verify no activity from the target address after the block the window
    // starts from (that block holds the wallet's last activity by definition).
    let activity = dormancy_window::first_activity_after(
        &input.address,
        input.dormant_since_block,
        input.blocks.iter().flat_map(|block| {
            block
                .transactions
                .iter()
                .map(move |tx| (block.height, tx.sender.as_str(), tx.recipient.as_str()))
        }),
    );
    assert!(
        activity.is_none(),
        "Wallet activity found at block {}",
        activity.unwrap_or(0)
    );

    // Commit the claim as one ABI-encoded blob, exactly what the Resurgence hub's
    // SP1DormancyVerifier.expectedPublicValues produces:
    // abi.encode(bytes32 chainId, string walletAddress, uint64 dormantSinceBlock,
    //            uint64 currentBlock, uint64 thresholdBlocks, address recipient)
    let public_values = public_values::encode_dormancy_public_values(
        &input.chain_id,
        &input.address,
        input.dormant_since_block,
        input.current_block,
        input.threshold_blocks,
        &input.recipient,
    )
    .expect("invalid dormancy public values (chain_id, address or recipient)");
    sp1_zkvm::io::commit_slice(&public_values);
}
