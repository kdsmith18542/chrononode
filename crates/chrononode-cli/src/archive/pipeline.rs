use chrononode_core::{ChainAdapter, ChronoBlock, Result, StorageBackend, StoragePointer};
use std::collections::HashSet;
use std::sync::Arc;

use crate::index::{sqlite::ArchivedBlockInsert, IndexBackend};

use super::cache::CacheLayer;

pub struct ArchivePipeline {
    pub adapter: Arc<tokio::sync::RwLock<Arc<dyn ChainAdapter>>>,
    pub storage: Arc<dyn StorageBackend>,
    pub index: Arc<dyn IndexBackend>,
    pub cache: CacheLayer,
    pub config: chrononode_core::CoreConfig,
}

impl ArchivePipeline {
    pub fn new(
        adapter: Arc<dyn ChainAdapter>,
        storage: Arc<dyn StorageBackend>,
        index: Box<dyn IndexBackend>,
    ) -> Self {
        Self {
            adapter: Arc::new(tokio::sync::RwLock::new(adapter)),
            storage,
            index: Arc::from(index),
            cache: CacheLayer::default(),
            config: chrononode_core::CoreConfig::default(),
        }
    }

    pub fn with_config(
        adapter: Arc<dyn ChainAdapter>,
        storage: Arc<dyn StorageBackend>,
        index: Box<dyn IndexBackend>,
        config: chrononode_core::CoreConfig,
    ) -> Self {
        Self {
            adapter: Arc::new(tokio::sync::RwLock::new(adapter)),
            storage,
            index: Arc::from(index),
            cache: CacheLayer::default(),
            config,
        }
    }

    pub fn with_cache(
        adapter: Arc<dyn ChainAdapter>,
        storage: Arc<dyn StorageBackend>,
        index: Box<dyn IndexBackend>,
        cache: CacheLayer,
    ) -> Self {
        Self {
            adapter: Arc::new(tokio::sync::RwLock::new(adapter)),
            storage,
            index: Arc::from(index),
            cache,
            config: chrononode_core::CoreConfig::default(),
        }
    }

    pub async fn get_adapter(&self) -> Arc<dyn ChainAdapter> {
        self.adapter.read().await.clone()
    }

    pub async fn archive_block(&self, height: u64) -> Result<(ChronoBlock, StoragePointer)> {
        if let Some(pending) = self.cache.pending.get(&height) {
            let block = (*pending).clone();
            let bytes = super::serializer::serialize_block(&block, self.config.compression)?;

            let start_put = std::time::Instant::now();
            let put_res = self.storage.put(&bytes).await;
            let duration_put = start_put.elapsed();
            let backend = match &put_res {
                Ok(p) => p.backend.as_str(),
                Err(_) => "unknown",
            };
            crate::metrics::record_storage_operation(backend, "put", put_res.is_ok(), duration_put);
            let pointer = put_res?;

            let start_pin = std::time::Instant::now();
            let pin_res = self.storage.pin(&pointer).await;
            let duration_pin = start_pin.elapsed();
            crate::metrics::record_storage_operation(
                &pointer.backend,
                "pin",
                pin_res.is_ok(),
                duration_pin,
            );
            pin_res?;

            let result = (block.clone(), pointer);
            self.cache.archived.insert(height, Arc::new(result.clone()));
            crate::metrics::record_block_archived(&block.chain_id, height);
            return Ok(result);
        }

        let adapter = self.get_adapter().await;
        let block = adapter.fetch_block(height).await?;
        let bytes = super::serializer::serialize_block(&block, self.config.compression)?;
        let block_hash_hex = block.block_hash_hex();

        if self
            .index
            .check_reorg(&block.chain_id, height, &block_hash_hex)
            .await?
        {
            tracing::warn!(
                "Reorg detected at {} block {}: stored hash differs from fetched hash",
                block.chain_id,
                height
            );
            self.index.mark_degraded(&block.chain_id, height).await?;
        }

        let start_put = std::time::Instant::now();
        let put_res = self.storage.put(&bytes).await;
        let duration_put = start_put.elapsed();
        let backend = match &put_res {
            Ok(p) => p.backend.as_str(),
            Err(_) => "unknown",
        };
        crate::metrics::record_storage_operation(backend, "put", put_res.is_ok(), duration_put);
        let pointer = put_res?;

        let pointer_str = pointer.to_string();

        let start_pin = std::time::Instant::now();
        let pin_res = self.storage.pin(&pointer).await;
        let duration_pin = start_pin.elapsed();
        crate::metrics::record_storage_operation(
            &pointer.backend,
            "pin",
            pin_res.is_ok(),
            duration_pin,
        );
        pin_res?;

        let insert = ArchivedBlockInsert {
            chain_id: &block.chain_id,
            height,
            block_hash: &block.block_hash,
            block_hash_hex: &block_hash_hex,
            prev_hash: &block.prev_hash,
            storage_backend: &pointer.backend,
            storage_pointer: &pointer_str,
            timestamp: block.timestamp,
            byte_size: bytes.len() as u64,
        };

        self.index
            .archive_block_atomic(&insert, &block.transactions, &block.events)
            .await?;

        // Scan transactions against the watch list once per block instead of issuing
        // thousands of SQL queries per block. The watch list is small and changes rarely;
        // reloading next block preserves watch add/remove behavior at block granularity.
        let chain_id = &block.chain_id;
        let watched: HashSet<String> = self
            .index
            .list_watched_addresses(chain_id)
            .await?
            .into_iter()
            .map(|(address, _, _, _)| address)
            .collect();
        if !watched.is_empty() {
            for tx in &block.transactions {
                let sender_hex = hex::encode(&tx.sender);
                let recipient_hex = hex::encode(&tx.recipient);
                let tx_hash_hex = tx.tx_hash_hex();

                if watched_address_matches(&watched, &sender_hex) {
                    if let Err(e) = self
                        .index
                        .record_activity(chain_id, &sender_hex, height, &tx_hash_hex)
                        .await
                    {
                        tracing::warn!("Failed to record sender activity: {}", e);
                    }
                }
                if watched_address_matches(&watched, &recipient_hex) {
                    if let Err(e) = self
                        .index
                        .record_activity(chain_id, &recipient_hex, height, &tx_hash_hex)
                        .await
                    {
                        tracing::warn!("Failed to record recipient activity: {}", e);
                    }
                }

                // Batched payouts put the watched address in a later vout while
                // the tx-level recipient is the first output. Record activity for
                // every output address the adapter captured.
                for address in extra_output_addresses(tx) {
                    if watched_address_matches(&watched, &address) {
                        if let Err(e) = self
                            .index
                            .record_activity(chain_id, &address, height, &tx_hash_hex)
                            .await
                        {
                            tracing::warn!("Failed to record output activity: {}", e);
                        }
                    }
                }
            }

            // UTXO spends: an input names `txid:vout`, not an address, so the
            // tx-level sender never matches a watched wallet. Prefer the adapter's prevout address
            // (captured for Esplora / Core verbosity 3), then fall back to resolving only inputs
            // without a prevout address in the UTXO table. A wallet that moved its coins out must
            // not look dormant.
            for tx in &block.transactions {
                let tx_hash_hex = tx.tx_hash_hex();
                let (mut spent_owners, unresolved_outpoints) =
                    extra_input_addresses_and_unresolved_outpoints(tx);
                for (prev_txid, prev_vout) in unresolved_outpoints {
                    if let Ok(Some(owner)) = self
                        .index
                        .get_utxo_address(chain_id, &prev_txid, prev_vout)
                        .await
                    {
                        if !owner.is_empty() {
                            spent_owners.push(owner);
                        }
                    }
                }
                spent_owners.sort();
                spent_owners.dedup();
                for owner in spent_owners {
                    if watched_address_matches(&watched, &owner) {
                        if let Err(e) = self
                            .index
                            .record_activity(chain_id, &owner, height, &tx_hash_hex)
                            .await
                        {
                            tracing::warn!("Failed to record spend activity: {}", e);
                        }
                    }
                }
            }
        }

        // Trigger block pruning logic based on configuration
        let mut prunable_blocks = Vec::new();
        match self.config.pruning.mode {
            chrononode_core::PruningMode::Height => {
                if height > self.config.pruning.keep_blocks {
                    let before_height = height - self.config.pruning.keep_blocks;
                    prunable_blocks = self
                        .index
                        .get_prunable_blocks_by_height(&block.chain_id, before_height)
                        .await?;
                }
            }
            chrononode_core::PruningMode::Age => {
                let current_time = block.timestamp;
                if current_time > self.config.pruning.keep_duration_secs {
                    let before_timestamp = current_time - self.config.pruning.keep_duration_secs;
                    prunable_blocks = self
                        .index
                        .get_prunable_blocks_by_age(&block.chain_id, before_timestamp)
                        .await?;
                }
            }
            chrononode_core::PruningMode::None => {}
        }

        let mut pruned_heights = Vec::new();
        if !prunable_blocks.is_empty() {
            for (h, ptr_str) in prunable_blocks {
                if let Some(ptr) = StoragePointer::from_string(&ptr_str) {
                    if let Err(e) = self.storage.delete(&ptr).await {
                        tracing::warn!(
                            "Failed to delete pruned block storage at height {}: {}",
                            h,
                            e
                        );
                    }
                }
                pruned_heights.push(h);
            }
            self.index
                .set_blocks_pruned(&block.chain_id, &pruned_heights)
                .await?;
        }

        // If UTXO pruning is active, trigger spent UTXO cleanup
        if self.config.pruning.prune_utxos {
            match self.config.pruning.mode {
                chrononode_core::PruningMode::Height => {
                    if height > self.config.pruning.keep_blocks {
                        let before_height = height - self.config.pruning.keep_blocks;
                        self.index
                            .prune_spent_utxos(&block.chain_id, before_height)
                            .await?;
                    }
                }
                chrononode_core::PruningMode::Age => {
                    if let Some(&max_h) = pruned_heights.iter().max() {
                        self.index.prune_spent_utxos(&block.chain_id, max_h).await?;
                    }
                }
                chrononode_core::PruningMode::None => {}
            }
        }

        self.cache
            .archived
            .insert(height, Arc::new((block.clone(), pointer.clone())));
        crate::metrics::record_block_archived(&block.chain_id, height);
        Ok((block, pointer))
    }

    pub async fn archive_range(
        &self,
        from: u64,
        to: u64,
    ) -> Result<Vec<(ChronoBlock, StoragePointer)>> {
        let mut results = Vec::with_capacity((to - from + 1) as usize);
        for h in from..=to {
            let result = self.archive_block(h).await?;
            results.push(result);
        }
        Ok(results)
    }

    pub async fn latest_archived_height(&self, chain_id: &str) -> Result<Option<u64>> {
        self.index.get_latest_archived_height(chain_id).await
    }

    pub async fn get_block_by_height(&self, chain_id: &str, height: u64) -> Result<ChronoBlock> {
        if let Some(cached) = self.cache.archived.get(&height) {
            return Ok(cached.0.clone());
        }

        let (_backend, pointer_str) = self.index.get_block_location(chain_id, height).await?;
        let pointer = StoragePointer::from_string(&pointer_str).ok_or_else(|| {
            chrononode_core::CoreError::NotFound("invalid storage pointer".to_string())
        })?;
        let start_get = std::time::Instant::now();
        let get_res = self.storage.get(&pointer).await;
        let duration_get = start_get.elapsed();
        crate::metrics::record_storage_operation(
            &pointer.backend,
            "get",
            get_res.is_ok(),
            duration_get,
        );
        let bytes = get_res?;
        super::serializer::deserialize_block(&bytes)
    }

    pub async fn get_block_by_hash(&self, chain_id: &str, block_hash: &str) -> Result<ChronoBlock> {
        let cache_key = format!("{}:{}", chain_id, block_hash);
        if let Some(cached) = self.cache.by_hash.get(&cache_key) {
            return Ok((*cached).clone());
        }

        let (_backend, pointer_str) = self
            .index
            .get_block_location_by_hash(chain_id, block_hash)
            .await?;
        let pointer = StoragePointer::from_string(&pointer_str).ok_or_else(|| {
            chrononode_core::CoreError::NotFound("invalid storage pointer".to_string())
        })?;
        let start_get = std::time::Instant::now();
        let get_res = self.storage.get(&pointer).await;
        let duration_get = start_get.elapsed();
        crate::metrics::record_storage_operation(
            &pointer.backend,
            "get",
            get_res.is_ok(),
            duration_get,
        );
        let bytes = get_res?;
        let block = super::serializer::deserialize_block(&bytes)?;
        self.cache
            .by_hash
            .insert(cache_key, Arc::new(block.clone()));
        Ok(block)
    }
}

fn collect_output_addresses(value: &serde_json::Value, addresses: &mut Vec<String>) {
    let Some(vout) = value.get("vout").and_then(|v| v.as_array()) else {
        return;
    };
    for output in vout {
        // Esplora uses scriptpubkey_address; Bitcoin Core RPC uses scriptPubKey.address(es).
        if let Some(address) = output.get("scriptpubkey_address").and_then(|v| v.as_str()) {
            addresses.push(address.to_string());
        }
        if let Some(spk) = output.get("scriptPubKey") {
            if let Some(address) = spk.get("address").and_then(|v| v.as_str()) {
                addresses.push(address.to_string());
            }
            if let Some(list) = spk.get("addresses").and_then(|v| v.as_array()) {
                for address in list {
                    if let Some(address) = address.as_str() {
                        addresses.push(address.to_string());
                    }
                }
            }
        }
    }
}

fn collect_input_addresses_and_unresolved(
    value: &serde_json::Value,
) -> (Vec<String>, Vec<(String, u32)>) {
    let Some(vin) = value.get("vin").and_then(|v| v.as_array()) else {
        return (Vec::new(), Vec::new());
    };
    let mut addresses = Vec::new();
    let mut unresolved = Vec::new();
    for input in vin {
        let mut found_address = false;
        if let Some(prevout) = input.get("prevout") {
            if let Some(address) = prevout.get("scriptpubkey_address").and_then(|v| v.as_str()) {
                if !address.is_empty() {
                    addresses.push(address.to_string());
                    found_address = true;
                }
            }
            if let Some(spk) = prevout.get("scriptPubKey") {
                if let Some(address) = spk.get("address").and_then(|v| v.as_str()) {
                    if !address.is_empty() {
                        addresses.push(address.to_string());
                        found_address = true;
                    }
                }
                if let Some(list) = spk.get("addresses").and_then(|v| v.as_array()) {
                    for address in list {
                        if let Some(address) = address.as_str() {
                            if !address.is_empty() {
                                addresses.push(address.to_string());
                                found_address = true;
                            }
                        }
                    }
                }
            }
        }
        if !found_address {
            if let (Some(txid), Some(vout)) = (
                input.get("txid").and_then(|v| v.as_str()),
                input.get("vout").and_then(|v| v.as_u64()),
            ) {
                if !txid.is_empty() {
                    if let Ok(vout) = u32::try_from(vout) {
                        unresolved.push((txid.to_string(), vout));
                    }
                }
            }
        }
    }
    (addresses, unresolved)
}

/// Addresses from every output in the adapter's `extra_data` JSON.
pub fn extra_output_addresses(tx: &chrononode_core::ChronoTx) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&tx.extra_data) else {
        return Vec::new();
    };
    let mut addresses = Vec::new();
    collect_output_addresses(&value, &mut addresses);
    addresses.sort();
    addresses.dedup();
    addresses
}

/// Input owner addresses from `vin[].prevout`, plus spent outpoints whose input carried no
/// prevout address.
///
/// Esplora returns `vin[].prevout.scriptpubkey_address`; Bitcoin Core `getblock` verbosity 3
/// returns `vin[].prevout.scriptPubKey.address(es)`. Older archives built before prevout capture
/// yield an empty address list and all spendable outpoints as unresolved, so callers can fall
/// back to the in-archive UTXO table only for those outpoints.
pub fn extra_input_addresses_and_unresolved_outpoints(
    tx: &chrononode_core::ChronoTx,
) -> (Vec<String>, Vec<(String, u32)>) {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&tx.extra_data) else {
        return (Vec::new(), Vec::new());
    };
    let (mut addresses, mut unresolved) = collect_input_addresses_and_unresolved(&value);
    addresses.sort();
    addresses.dedup();
    unresolved.sort();
    unresolved.dedup();
    (addresses, unresolved)
}

/// Output addresses, input owner addresses, and unresolved spent outpoints parsed in one pass
/// over the transaction's `extra_data` JSON (hot path for activity indexing).
pub fn extra_addresses(
    tx: &chrononode_core::ChronoTx,
) -> (Vec<String>, Vec<String>, Vec<(String, u32)>) {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&tx.extra_data) else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let mut outputs = Vec::new();
    collect_output_addresses(&value, &mut outputs);
    outputs.sort();
    outputs.dedup();
    let (mut inputs, mut unresolved) = collect_input_addresses_and_unresolved(&value);
    inputs.sort();
    inputs.dedup();
    unresolved.sort();
    unresolved.dedup();
    (outputs, inputs, unresolved)
}

/// Addresses that funded the inputs a transaction spends, from the adapter's `extra_data`.
///
/// Esplora returns `vin[].prevout.scriptpubkey_address`; Bitcoin Core `getblock` verbosity 3
/// returns `vin[].prevout.scriptPubKey.address(es)`. Older archives built before prevout capture
/// return an empty list (callers may still resolve in-archive UTXOs through the index).
pub fn extra_input_addresses(tx: &chrononode_core::ChronoTx) -> Vec<String> {
    extra_input_addresses_and_unresolved_outpoints(tx).0
}

/// Outpoints (`txid`, `vout`) a UTXO transaction spends, read from the
/// adapter's `vin` in `extra_data`. Coinbase inputs carry no outpoint.
pub fn spent_outpoints(tx: &chrononode_core::ChronoTx) -> Vec<(String, u32)> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&tx.extra_data) else {
        return Vec::new();
    };
    let Some(vin) = value.get("vin").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    vin.iter()
        .filter_map(|input| {
            let txid = input.get("txid")?.as_str()?;
            let vout = input.get("vout")?.as_u64()?;
            Some((txid.to_string(), u32::try_from(vout).ok()?))
        })
        .collect()
}

/// Match a probe address (raw or hex-encoded) against raw watch-list entries using
/// the same key expansion as `SqliteIndex::is_address_watched`.
fn watched_address_matches(watched: &HashSet<String>, address: &str) -> bool {
    chrononode_core::evidence::address_index_keys(address)
        .iter()
        .any(|key| watched.contains(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watched_address_matching_handles_raw_and_hex_forms() {
        let watched: HashSet<String> = ["1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa".to_string()]
            .into_iter()
            .collect();
        assert!(watched_address_matches(
            &watched,
            "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa"
        ));
        let hex_probe = hex::encode("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa".as_bytes());
        assert!(watched_address_matches(&watched, &hex_probe));
        assert!(!watched_address_matches(&watched, "1OtherAddress"));

        let watched_hex: HashSet<String> = [hex_probe.clone()].into_iter().collect();
        assert!(watched_address_matches(
            &watched_hex,
            "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa"
        ));
        assert!(!watched_address_matches(&watched_hex, "1OtherAddress"));
    }

    fn tx_with_extra(extra: serde_json::Value) -> chrononode_core::ChronoTx {
        chrononode_core::ChronoTx {
            tx_hash: vec![0u8; 32],
            sender: vec![],
            recipient: vec![],
            amount: 0,
            nonce: 0,
            payload: vec![],
            gas_limit: 0,
            gas_used: 0,
            extra_data: serde_json::to_vec(&extra).unwrap(),
        }
    }

    #[test]
    fn extra_output_addresses_collects_every_vout() {
        let tx = tx_with_extra(serde_json::json!({
            "vout": [
                { "n": 0, "scriptPubKey": { "addresses": ["RFirst"] } },
                { "n": 1, "scriptPubKey": { "address": "RSingle", "addresses": ["RSingle"] } },
                { "n": 2, "scriptPubKey": { "addresses": ["RSecond", "RFirst"] } },
                { "n": 3, "scriptPubKey": {} },
            ]
        }));
        assert_eq!(
            extra_output_addresses(&tx),
            vec![
                "RFirst".to_string(),
                "RSecond".to_string(),
                "RSingle".to_string()
            ]
        );
    }

    #[test]
    fn spent_outpoints_reads_vin_and_skips_coinbase() {
        let tx = tx_with_extra(serde_json::json!({
            "vin": [
                { "coinbase": "03abcd" },
                { "txid": "aa", "vout": 1 },
                { "txid": "bb", "vout": 0 },
                { "txid": "cc" },
            ],
            "vout": []
        }));
        assert_eq!(
            spent_outpoints(&tx),
            vec![("aa".to_string(), 1), ("bb".to_string(), 0)]
        );
        let empty = tx_with_extra(serde_json::json!({}));
        assert!(spent_outpoints(&empty).is_empty());
    }

    #[test]
    fn extra_addresses_returns_outputs_inputs_and_unresolved_in_one_call() {
        let tx = tx_with_extra(serde_json::json!({
            "vin": [
                { "txid": "aa", "vout": 0, "prevout": { "scriptpubkey_address": "bc1qowner" } },
                { "txid": "bb", "vout": 1, "prevout": { "scriptPubKey": {} } },
                { "coinbase": "00" }
            ],
            "vout": [
                { "scriptpubkey_address": "bc1qout" },
                { "scriptPubKey": { "addresses": ["bc1qout", "bc1qout2"] } }
            ]
        }));
        let (outputs, inputs, unresolved) = extra_addresses(&tx);
        assert_eq!(outputs, vec!["bc1qout".to_string(), "bc1qout2".to_string()]);
        assert_eq!(inputs, vec!["bc1qowner".to_string()]);
        assert_eq!(unresolved, vec![("bb".to_string(), 1)]);
    }

    #[test]
    fn extra_output_addresses_tolerates_missing_or_invalid_extra() {
        let mut tx = tx_with_extra(serde_json::json!({}));
        assert!(extra_output_addresses(&tx).is_empty());
        tx.extra_data = b"not json".to_vec();
        assert!(extra_output_addresses(&tx).is_empty());
    }

    #[test]
    fn extra_output_addresses_reads_esplora_scriptpubkey_address() {
        let tx = tx_with_extra(serde_json::json!({
            "vout": [
                { "value": 1000, "scriptpubkey_address": "bc1qfirst" },
                { "value": 2000, "scriptpubkey_address": "bc1qsecond" },
                { "value": 0, "scriptpubkey_type": "op_return" }
            ]
        }));
        assert_eq!(
            extra_output_addresses(&tx),
            vec!["bc1qfirst".to_string(), "bc1qsecond".to_string()]
        );
    }

    #[test]
    fn extra_input_addresses_reads_esplora_prevout() {
        let tx = tx_with_extra(serde_json::json!({
            "vin": [
                { "txid": "aa", "vout": 0, "prevout": { "scriptpubkey_address": "bc1qowner" } },
                { "txid": "bb", "vout": 1, "prevout": { "scriptpubkey_address": "1LegacyOwner" } },
                { "coinbase": "00" }
            ]
        }));
        assert_eq!(
            extra_input_addresses(&tx),
            vec!["1LegacyOwner".to_string(), "bc1qowner".to_string()]
        );
    }

    #[test]
    fn unresolved_outpoints_skip_inputs_with_prevout_addresses() {
        let tx = tx_with_extra(serde_json::json!({
            "vin": [
                {
                    "txid": "aa",
                    "vout": 0,
                    "prevout": { "scriptpubkey_address": "bc1qowner" }
                },
                {
                    "txid": "bb",
                    "vout": 1,
                    "prevout": { "scriptPubKey": { "addresses": ["bc1qcore", "bc1qmulti"] } }
                },
                {
                    "txid": "cc",
                    "vout": 2,
                    "prevout": { "scriptPubKey": {} }
                },
                { "txid": "dd", "vout": 3 },
                { "coinbase": "00" }
            ]
        }));
        let (addresses, unresolved) = extra_input_addresses_and_unresolved_outpoints(&tx);
        assert_eq!(
            addresses,
            vec![
                "bc1qcore".to_string(),
                "bc1qmulti".to_string(),
                "bc1qowner".to_string()
            ]
        );
        assert_eq!(
            unresolved,
            vec![("cc".to_string(), 2), ("dd".to_string(), 3)]
        );
    }
}
