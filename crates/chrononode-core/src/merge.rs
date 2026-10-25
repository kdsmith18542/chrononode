use crate::{block::AuxPowInfo, ChronoBlock, Result};
use async_trait::async_trait;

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
