//! Persistent v2 activity SMT store for ChronoNode.
//!
//! The tree itself is rebuilt deterministically from a compact leaf file on load (wallet ->
//! lastActivity/firstSeen). `index-activity` advances the archive coverage block by block and
//! writes the file atomically in batches (`--flush-every`, default 1000 blocks) and at
//! completion, so an interrupted run resumes at `indexed_height + 1` from the last flushed
//! block. The SMT root and inclusion proofs are produced by the shared
//! `chrononode_core::activity_index::SparseMerkleTree` implementation used by the v2 tests and
//! guest.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrononode_core::activity_index::{proof_from_leaves, root_from_leaves, SparseMerkleTree};
use chrononode_core::smt::{activity_key, activity_leaf, canonicalize_address};
use chrononode_core::{ChronoBlock, Result};
use serde::{Deserialize, Serialize};

use crate::archive::pipeline::extra_addresses;
use crate::index::IndexBackend;

pub const ACTIVITY_INDEX_VERSION: u32 = 1;

/// Inclusion proof result: (leaf entry, 256 siblings leaf-to-root, SMT root).
pub type ActivityProof = (ActivityEntry, Vec<[u8; 32]>, [u8; 32]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub last_activity: u64,
    pub first_seen: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredActivityIndex {
    pub version: u32,
    pub chain_id: String,
    pub indexed_from_height: Option<u64>,
    pub indexed_height: Option<u64>,
    pub leaves: BTreeMap<String, ActivityEntry>,
    #[serde(default)]
    pub updated_at: u64,
    /// Cached SMT root for the current leaves; cleared whenever `record` changes a leaf.
    #[serde(default)]
    pub cached_root: Option<String>,
}

impl StoredActivityIndex {
    pub fn new(chain_id: &str) -> Self {
        Self {
            version: ACTIVITY_INDEX_VERSION,
            chain_id: chain_id.to_string(),
            indexed_from_height: None,
            indexed_height: None,
            leaves: BTreeMap::new(),
            updated_at: 0,
            cached_root: None,
        }
    }

    pub fn path_for_chain(chain_id: &str) -> PathBuf {
        crate::settings::data_dir_for(chain_id).join("activity_index.json")
    }

    pub fn load_for_chain(chain_id: &str) -> Result<Self> {
        Self::load_from_path(chain_id, &Self::path_for_chain(chain_id))
    }

    pub fn load_from_path(chain_id: &str, path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::new(chain_id));
        }
        let raw = std::fs::read(path)?;
        let store: Self = serde_json::from_slice(&raw).map_err(|e| {
            chrononode_core::CoreError::Storage(format!(
                "activity index {} is corrupt: {}",
                path.display(),
                e
            ))
        })?;
        if store.version != ACTIVITY_INDEX_VERSION {
            return Err(chrononode_core::CoreError::Storage(format!(
                "activity index {} has unsupported version {}",
                path.display(),
                store.version
            )));
        }
        if store.chain_id != chain_id {
            return Err(chrononode_core::CoreError::Storage(format!(
                "activity index {} belongs to chain {}, not {}",
                path.display(),
                store.chain_id,
                chain_id
            )));
        }
        Ok(store)
    }

    pub fn save_for_chain(&mut self, chain_id: &str) -> Result<()> {
        let path = Self::path_for_chain(chain_id);
        self.save_to_path(&path)
    }

    pub fn save_to_path(&mut self, path: &Path) -> Result<()> {
        self.updated_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let bytes = serde_json::to_vec(self).map_err(|e| {
            chrononode_core::CoreError::Storage(format!("serialize activity index: {}", e))
        })?;
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn coverage(&self) -> Option<(u64, u64)> {
        match (self.indexed_from_height, self.indexed_height) {
            (Some(from), Some(to)) => Some((from, to)),
            _ => None,
        }
    }

    pub fn leaf_count(&self) -> usize {
        self.leaves.len()
    }

    /// Record one activity height for an already-canonical wallet.
    fn record_canonical(&mut self, canonical: String, height: u64) {
        let entry = self
            .leaves
            .entry(canonical)
            .and_modify(|e| {
                e.first_seen = e.first_seen.min(height);
                e.last_activity = e.last_activity.max(height);
            })
            .or_insert(ActivityEntry {
                last_activity: height,
                first_seen: height,
            });
        let _ = entry;
        self.cached_root = None;
    }

    /// Record one activity height for a canonical wallet.
    pub fn record(&mut self, chain_id: &str, wallet: &str, height: u64) -> Result<()> {
        let canonical = canonicalize_address(chain_id, wallet)
            .map_err(|e| chrononode_core::CoreError::Adapter(format!("invalid wallet: {}", e)))?;
        self.record_canonical(canonical, height);
        Ok(())
    }

    pub fn get_entry(&self, chain_id: &str, wallet: &str) -> Result<Option<ActivityEntry>> {
        let canonical = canonicalize_address(chain_id, wallet)
            .map_err(|e| chrononode_core::CoreError::Adapter(format!("invalid wallet: {}", e)))?;
        Ok(self.leaves.get(&canonical).copied())
    }

    pub fn tree(&self) -> SparseMerkleTree {
        let mut tree = SparseMerkleTree::new();
        for (wallet, entry) in &self.leaves {
            tree.insert(
                &self.chain_id,
                wallet,
                entry.last_activity,
                entry.first_seen,
            );
        }
        tree
    }

    pub fn root(&self) -> [u8; 32] {
        let mut entries = Vec::with_capacity(self.leaves.len());
        for (wallet, entry) in &self.leaves {
            if let Ok(key) = activity_key(&self.chain_id, wallet) {
                entries.push((key, activity_leaf(entry.last_activity, entry.first_seen)));
            }
        }
        root_from_leaves(entries)
    }

    pub fn root_hex(&self) -> String {
        format!("0x{}", hex::encode(self.root()))
    }

    /// Return the cached root when available; otherwise compute it once and cache it in-memory.
    /// Callers that want cross-process caching persist the index with `save_to_path` / `save_for_chain`.
    pub fn cached_root_hex(&mut self) -> String {
        if let Some(root) = &self.cached_root {
            return root.clone();
        }
        let root = self.root_hex();
        self.cached_root = Some(root.clone());
        root
    }

    /// Inclusion proof for a canonical wallet: (entry, 256 siblings leaf-to-root, root).
    /// Computes the path directly from sorted leaves (O(n) memory) instead of building the
    /// 256n-node in-memory tree, which is too large for multi-million-leaf indexes.
    pub fn prove(
        &self,
        chain_id: &str,
        wallet: &str,
    ) -> std::result::Result<ActivityProof, String> {
        let canonical = canonicalize_address(chain_id, wallet)?;
        let entry = self
            .leaves
            .get(&canonical)
            .copied()
            .ok_or_else(|| format!("wallet {} is not in the activity index", canonical))?;
        let target_key = activity_key(chain_id, &canonical)?;
        let entries: Vec<([u8; 32], [u8; 32])> = self
            .leaves
            .iter()
            .filter_map(|(wallet, entry)| {
                activity_key(chain_id, wallet)
                    .ok()
                    .map(|key| (key, activity_leaf(entry.last_activity, entry.first_seen)))
            })
            .collect();
        let (siblings, root) = proof_from_leaves(entries, &target_key)?;
        Ok((entry, siblings, root))
    }
}

fn plausible_wallet(chain_id: &str, address: &str) -> bool {
    if address.is_empty() || address.len() > 128 {
        return false;
    }
    if address.trim() != address || address.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    match chain_id {
        "bitcoin" => {
            let lower = address.to_ascii_lowercase();
            address.starts_with('1') || address.starts_with('3') || lower.starts_with("bc1")
        }
        "dogecoin" => !address.contains(':') && !address.eq_ignore_ascii_case("coinbase"),
        _ => !address.contains(':'),
    }
}

/// Collect candidate wallets touched by one transaction, plus spent outpoints whose inputs had
/// no prevout address and therefore still need a UTXO-table fallback lookup.
fn collect_tx_candidates(
    chain_id: &str,
    tx: &chrononode_core::ChronoTx,
) -> (Vec<String>, Vec<(String, u32)>) {
    let mut candidates: Vec<String> = Vec::new();
    // UTXO `sender` is an outpoint or "coinbase", not a wallet. Its input owners are
    // captured from prevout below.
    if !matches!(chain_id, "bitcoin" | "dogecoin") {
        let sender = chrononode_core::zkvm::bytes_to_address(chain_id, &tx.sender);
        if plausible_wallet(chain_id, &sender) {
            candidates.push(sender);
        }
    }
    let recipient = chrononode_core::zkvm::bytes_to_address(chain_id, &tx.recipient);
    if plausible_wallet(chain_id, &recipient) {
        candidates.push(recipient);
    }
    let (outputs, input_owners, unresolved_outpoints) = extra_addresses(tx);
    candidates.extend(outputs);
    candidates.extend(input_owners);
    (candidates, unresolved_outpoints)
}

/// Update `store` with every input and output address active in `block`.
pub async fn index_block_activity(
    store: &mut StoredActivityIndex,
    chain_id: &str,
    height: u64,
    block: &ChronoBlock,
    index: Option<&dyn IndexBackend>,
) -> Result<()> {
    let mut candidates: Vec<String> = Vec::new();
    for tx in &block.transactions {
        let (mut tx_candidates, unresolved_outpoints) = collect_tx_candidates(chain_id, tx);
        // Backstop for archives that predate prevout capture: resolve only spent outpoints
        // whose inputs did not already carry an owner address.
        if let Some(index) = index {
            for (prev_txid, prev_vout) in unresolved_outpoints {
                if let Ok(Some(owner)) = index
                    .get_utxo_address(chain_id, &prev_txid, prev_vout)
                    .await
                {
                    if plausible_wallet(chain_id, &owner) {
                        tx_candidates.push(owner);
                    }
                }
            }
        }
        candidates.extend(tx_candidates);
    }
    candidates.sort();
    candidates.dedup();
    for wallet in candidates {
        // Ignore malformed/non-address script hex; a real output parser already captured
        // every valid address, and the guest requires canonical 1..=128-byte strings.
        let Ok(canonical) = canonicalize_address(chain_id, &wallet) else {
            continue;
        };
        store.record_canonical(canonical, height);
    }
    Ok(())
}

/// Advance coverage metadata for one indexed block.
pub fn advance_coverage(store: &mut StoredActivityIndex, height: u64) {
    match store.indexed_height {
        Some(existing) => {
            if height > existing {
                store.indexed_height = Some(height);
            }
        }
        None => {
            store.indexed_from_height = Some(height);
            store.indexed_height = Some(height);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrononode_core::activity_index::SparseMerkleTree;
    use chrononode_core::{ChronoBlock, ChronoTx};

    fn block_with_esplora_tx(height: u64) -> ChronoBlock {
        ChronoBlock {
            schema_version: 1,
            chain_id: "bitcoin".to_string(),
            height,
            block_hash: vec![height as u8; 32],
            prev_hash: vec![0u8; 32],
            timestamp: 1_797_200_000 + height,
            block_model: "Utxo".to_string(),
            hash_algorithm: "sha256d".to_string(),
            transactions: vec![ChronoTx {
                tx_hash: vec![height as u8; 32],
                sender: b"prevtx:0".to_vec(),
                recipient: b"bc1qrecipient0000000000000000000000000000".to_vec(),
                amount: 1000,
                nonce: 0,
                payload: vec![],
                gas_limit: 0,
                gas_used: 0,
                extra_data: serde_json::to_vec(&serde_json::json!({
                    "vin": [{
                        "txid": "aa",
                        "vout": 0,
                        "prevout": { "scriptpubkey_address": "1InputOwner" }
                    }],
                    "vout": [
                        { "value": 1000, "scriptpubkey_address": "bc1qrecipient0000000000000000000000000000" },
                        { "value": 2000, "scriptpubkey_address": "BC1QUPPER000000000000000000000000000000000" }
                    ]
                }))
                .unwrap(),
            }],
            events: vec![],
            extra_data: vec![],
        }
    }

    #[tokio::test]
    async fn indexes_outputs_and_prevout_inputs_and_roundtrips() {
        let mut store = StoredActivityIndex::new("bitcoin");
        let block = block_with_esplora_tx(100);
        index_block_activity(&mut store, "bitcoin", 100, &block, None)
            .await
            .unwrap();
        advance_coverage(&mut store, 100);
        assert_eq!(store.leaf_count(), 3);
        assert_eq!(store.coverage(), Some((100, 100)));
        // bech32 uppercase is canonicalized to lowercase, so it shares the first leaf.
        assert!(store
            .leaves
            .contains_key("bc1qrecipient0000000000000000000000000000"));
        assert!(store.leaves.contains_key("1InputOwner"));
        assert!(store
            .leaves
            .contains_key("bc1qupper000000000000000000000000000000000"));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("activity_index.json");
        store.save_to_path(&path).unwrap();
        let loaded = StoredActivityIndex::load_from_path("bitcoin", &path).unwrap();
        assert_eq!(loaded.coverage(), Some((100, 100)));
        assert_eq!(loaded.root(), store.root());

        let (entry, proof, root) = loaded.prove("bitcoin", "1InputOwner").unwrap();
        assert_eq!(entry.last_activity, 100);
        assert_eq!(entry.first_seen, 100);
        assert_eq!(proof.len(), 256);
        assert_eq!(root, loaded.root());
    }

    #[test]
    fn record_keeps_first_seen_and_updates_last_activity() {
        let mut store = StoredActivityIndex::new("bitcoin");
        store
            .record("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa", 150)
            .unwrap();
        store
            .record("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa", 120)
            .unwrap();
        let entry = store
            .get_entry("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa")
            .unwrap()
            .unwrap();
        assert_eq!(
            entry,
            ActivityEntry {
                last_activity: 150,
                first_seen: 120
            }
        );
    }

    #[test]
    fn collect_tx_candidates_only_queries_missing_prevout_addresses() {
        let mut block = block_with_esplora_tx(100);
        block.transactions[0].extra_data = serde_json::to_vec(&serde_json::json!({
            "vin": [
                {
                    "txid": "aa",
                    "vout": 0,
                    "prevout": { "scriptpubkey_address": "1ResolvedInput" }
                },
                { "txid": "bb", "vout": 1, "prevout": { "scriptPubKey": {} } },
                { "txid": "cc", "vout": 2 }
            ],
            "vout": [
                { "value": 1000, "scriptpubkey_address": "bc1qrecipient0000000000000000000000000000" }
            ]
        }))
        .unwrap();
        let (candidates, unresolved) = collect_tx_candidates("bitcoin", &block.transactions[0]);
        assert!(candidates.contains(&"1ResolvedInput".to_string()));
        assert_eq!(
            unresolved,
            vec![("bb".to_string(), 1), ("cc".to_string(), 2)]
        );
    }

    #[tokio::test]
    async fn cached_root_is_persisted_and_invalidated() {
        let mut store = StoredActivityIndex::new("bitcoin");
        let block = block_with_esplora_tx(100);
        index_block_activity(&mut store, "bitcoin", 100, &block, None)
            .await
            .unwrap();
        advance_coverage(&mut store, 100);
        let root = store.cached_root_hex();
        assert_eq!(store.cached_root.as_deref(), Some(root.as_str()));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("activity_index.json");
        store.save_to_path(&path).unwrap();
        let mut loaded = StoredActivityIndex::load_from_path("bitcoin", &path).unwrap();
        assert_eq!(loaded.cached_root.as_deref(), Some(root.as_str()));
        assert_eq!(loaded.cached_root_hex(), root);

        loaded.record("bitcoin", "1NewWallet", 101).unwrap();
        assert!(loaded.cached_root.is_none());
        assert_ne!(loaded.cached_root_hex(), root);
        assert!(loaded.cached_root.is_some());
    }

    #[test]
    fn root_matches_the_shared_reference_tree() {
        let mut store = StoredActivityIndex::new("bitcoin");
        store
            .record(
                "bitcoin",
                "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq",
                790_000,
            )
            .unwrap();
        // Manually set first_seen to match the single-leaf golden vector (790000, 1000).
        store
            .leaves
            .get_mut("bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq")
            .unwrap()
            .first_seen = 1_000;
        let mut reference = SparseMerkleTree::new();
        reference.insert(
            "bitcoin",
            "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq",
            790_000,
            1_000,
        );
        assert_eq!(store.root(), reference.root());
        assert_eq!(
            hex::encode(store.root()),
            "e1b0feea8a2857de5ba18f698f2cf22930899fc1fc763481fcd4632607e0589d"
        );
    }
}
