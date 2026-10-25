//! Archive-backed `AddressEvidenceAdapter`.
//!
//! Serves address evidence (summary, txs, activity, transfer verification)
//! from the local ChronoNode index for chains without a provider evidence
//! API — first-class for the focus chains (`luckylode`, `baals`). Data
//! comes from the transaction index populated during ingest plus the
//! watched-address activity log maintained by the dormancy scanner.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrononode_core::address_evidence::{
    AddressEvidenceAdapter, AddressLastActivity, AddressSummary, AddressTransferEvidence,
    AddressTx, TxMerkleProof, UtxoEntry, UtxoStatus,
};
use chrononode_core::evidence::address_index_keys;
use chrononode_core::Result;

use crate::index::IndexBackend;

const SUMMARY_TX_SCAN_CAP: u64 = 5_000;

pub struct ArchiveAddressEvidence {
    chain_id: String,
    index: Arc<dyn IndexBackend>,
}

impl ArchiveAddressEvidence {
    pub fn new(chain_id: &str, index: Arc<dyn IndexBackend>) -> Self {
        Self {
            chain_id: chain_id.to_string(),
            index,
        }
    }

    /// Decode an index hex key back to a display address when it is the
    /// hex of UTF-8 bytes (luckylode/bitcoin-style), else keep the hex.
    fn decode_address(hex_str: &str) -> String {
        if let Ok(bytes) = hex::decode(hex_str.trim_start_matches("0x")) {
            if let Ok(s) = String::from_utf8(bytes.clone()) {
                if !s.is_empty() {
                    return s;
                }
            }
            return hex::encode(&bytes);
        }
        hex_str.to_string()
    }

    fn row_amount(row: &serde_json::Value) -> i64 {
        match row.get("amount") {
            Some(serde_json::Value::String(s)) => s.parse().unwrap_or(0),
            Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(0),
            _ => 0,
        }
    }

    /// Unique tx rows touching any of `keys`, newest first.
    async fn fetch_tx_rows(&self, keys: &[String], limit: u64) -> Result<Vec<serde_json::Value>> {
        let mut by_hash: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        for key in keys {
            for row in self
                .index
                .get_txns_by_sender(&self.chain_id, key, limit, 0)
                .await?
            {
                if let Some(h) = row.get("tx_hash").and_then(|v| v.as_str()) {
                    by_hash.insert(h.to_string(), row);
                }
            }
            for row in self
                .index
                .get_txns_by_recipient(&self.chain_id, key, limit, 0)
                .await?
            {
                if let Some(h) = row.get("tx_hash").and_then(|v| v.as_str()) {
                    by_hash.insert(h.to_string(), row);
                }
            }
        }
        // The tx-level index only records the first output. Batched payouts
        // (many recipients in one tx) land in later vouts, so fold in every
        // output the utxo index has credited to these keys.
        for key in keys {
            for (tx_hash, _vout, amount, height) in self
                .index
                .get_address_all_outputs(&self.chain_id, key)
                .await?
            {
                if let Some(row) = by_hash.get_mut(&tx_hash) {
                    if let Some(obj) = row.as_object_mut() {
                        obj.insert(
                            "recipient".to_string(),
                            serde_json::Value::String(key.clone()),
                        );
                        obj.insert("amount".to_string(), serde_json::json!(amount));
                    }
                    continue;
                }
                let mut row = match self
                    .index
                    .get_transaction_by_hash(&self.chain_id, &tx_hash)
                    .await?
                {
                    Some(row) => row,
                    None => continue,
                };
                if let Some(obj) = row.as_object_mut() {
                    obj.insert(
                        "recipient".to_string(),
                        serde_json::Value::String(key.clone()),
                    );
                    obj.insert("amount".to_string(), serde_json::json!(amount));
                    obj.insert("block_height".to_string(), serde_json::json!(height));
                }
                by_hash.insert(tx_hash, row);
            }
        }
        let mut rows: Vec<serde_json::Value> = by_hash.into_values().collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.get("block_height").and_then(|v| v.as_u64())));
        rows.truncate(limit as usize);
        Ok(rows)
    }

    fn row_is_from(row: &serde_json::Value, keys: &[String]) -> bool {
        row.get("sender")
            .and_then(|v| v.as_str())
            .map(|s| keys.iter().any(|k| k.eq_ignore_ascii_case(s)))
            .unwrap_or(false)
    }

    fn row_is_to(row: &serde_json::Value, keys: &[String]) -> bool {
        row.get("recipient")
            .and_then(|v| v.as_str())
            .map(|s| keys.iter().any(|k| k.eq_ignore_ascii_case(s)))
            .unwrap_or(false)
    }

    fn row_height(row: &serde_json::Value) -> u64 {
        row.get("block_height")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
    }

    fn row_hash(row: &serde_json::Value) -> String {
        row.get("tx_hash")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    }

    fn to_address_tx(row: &serde_json::Value, keys: &[String]) -> AddressTx {
        let sender = Self::decode_address(row.get("sender").and_then(|v| v.as_str()).unwrap_or(""));
        let recipient =
            Self::decode_address(row.get("recipient").and_then(|v| v.as_str()).unwrap_or(""));
        let amount = Self::row_amount(row);
        let value = if Self::row_is_from(row, keys) && Self::row_is_to(row, keys) {
            0
        } else if Self::row_is_from(row, keys) {
            -amount
        } else {
            amount
        };
        AddressTx {
            txid: Self::row_hash(row),
            block_height: Some(Self::row_height(row)),
            timestamp: None,
            confirmed: true,
            value_satoshis: value,
            peers: vec![sender, recipient]
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect(),
        }
    }
}

#[async_trait]
impl AddressEvidenceAdapter for ArchiveAddressEvidence {
    fn chain_id(&self) -> &str {
        &self.chain_id
    }

    async fn get_address_summary(&self, address: &str) -> Result<AddressSummary> {
        let keys = address_index_keys(address);
        let rows = self.fetch_tx_rows(&keys, SUMMARY_TX_SCAN_CAP).await?;
        let tx_count = rows.len() as u64;
        let last_txid = rows.first().map(Self::row_hash).filter(|t| !t.is_empty());

        let last_seen = self
            .index
            .get_address_last_seen(&self.chain_id, &keys)
            .await?;
        let last_seen_block = last_seen.as_ref().map(|ls| ls.block_height);
        let last_seen_timestamp = last_seen.and_then(|ls| ls.timestamp);

        let utxos = self
            .index
            .get_address_utxos(&self.chain_id, address)
            .await?;
        let balance_satoshis = utxos.iter().map(|u| u.2).sum();

        let appears_dormant = self
            .index
            .get_dormancy_status(&self.chain_id, address)
            .await?
            .is_some();

        Ok(AddressSummary {
            address: address.to_string(),
            chain_id: self.chain_id.clone(),
            balance_satoshis,
            tx_count,
            unconfirmed_tx_count: 0,
            last_seen_timestamp,
            last_seen_block,
            last_txid,
            appears_dormant,
        })
    }

    async fn get_address_txs(&self, address: &str, limit: usize) -> Result<Vec<AddressTx>> {
        let keys = address_index_keys(address);
        let rows = self.fetch_tx_rows(&keys, limit as u64).await?;
        Ok(rows.iter().map(|r| Self::to_address_tx(r, &keys)).collect())
    }

    async fn get_activity_after(
        &self,
        address: &str,
        after_txid: &str,
    ) -> Result<Option<AddressLastActivity>> {
        let after_height = self
            .index
            .get_transaction_by_hash(&self.chain_id, after_txid.trim_start_matches("0x"))
            .await?
            .map(|r| Self::row_height(&r))
            .unwrap_or(0);
        let keys = address_index_keys(address);
        let rows = self.fetch_tx_rows(&keys, 64).await?;
        let newer = rows
            .iter()
            .find(|r| Self::row_height(r) > after_height)
            .cloned();
        match newer {
            Some(row) => Ok(Some(self.to_last_activity(address, &row).await?)),
            None => Ok(None),
        }
    }

    async fn get_last_activity(&self, address: &str) -> Result<Option<AddressLastActivity>> {
        let keys = address_index_keys(address);
        if let Some(ls) = self
            .index
            .get_address_last_seen(&self.chain_id, &keys)
            .await?
        {
            let current_height = self
                .index
                .get_latest_archived_height(&self.chain_id)
                .await?
                .unwrap_or(0);
            let dormancy_seconds = ls
                .timestamp
                .map(|ts| {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs().saturating_sub(ts))
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            return Ok(Some(AddressLastActivity {
                address: address.to_string(),
                chain_id: self.chain_id.clone(),
                last_txid: Some(ls.tx_hash),
                last_seen_block: Some(ls.block_height),
                last_seen_timestamp: ls.timestamp,
                dormancy_seconds,
                current_height,
                is_dormant: dormancy_seconds > 0,
            }));
        }
        Ok(None)
    }

    async fn verify_transfer_tx(
        &self,
        txid: &str,
        expected_to: &str,
    ) -> Result<AddressTransferEvidence> {
        let clean = txid.trim_start_matches("0x");
        let row = self
            .index
            .get_transaction_by_hash(&self.chain_id, clean)
            .await?;
        let expected_keys = address_index_keys(expected_to);
        match row {
            Some(row) => {
                let recipient_hex = row
                    .get("recipient")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let mut matched = expected_keys
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(&recipient_hex));
                let mut amount = Self::row_amount(&row).max(0) as u64;
                // A transfer may be a later vout of a batched tx; the
                // tx-level recipient/amount describe the first output.
                if let Ok(outputs) = self
                    .index
                    .get_address_all_outputs(&self.chain_id, expected_to)
                    .await
                {
                    if let Some((_, _, out_amount, _)) =
                        outputs.iter().find(|(hash, ..)| hash == clean)
                    {
                        matched = true;
                        amount = *out_amount;
                    }
                }
                let from =
                    Self::decode_address(row.get("sender").and_then(|v| v.as_str()).unwrap_or(""));
                let to = if matched {
                    // A match may come from a later vout while the row's
                    // recipient is the first output — report the address
                    // the caller asked to verify.
                    expected_to.to_string()
                } else {
                    Self::decode_address(&recipient_hex)
                };
                Ok(AddressTransferEvidence {
                    txid: clean.to_string(),
                    from_address: from,
                    to_address: to,
                    amount_satoshis: amount,
                    block_height: Some(Self::row_height(&row)),
                    timestamp: None,
                    confirmed: true,
                    matched_expected_to: matched,
                })
            }
            None => Ok(AddressTransferEvidence {
                txid: clean.to_string(),
                from_address: String::new(),
                to_address: expected_to.to_string(),
                amount_satoshis: 0,
                block_height: None,
                timestamp: None,
                confirmed: false,
                matched_expected_to: false,
            }),
        }
    }

    async fn current_height(&self) -> Result<u64> {
        Ok(self
            .index
            .get_latest_archived_height(&self.chain_id)
            .await?
            .unwrap_or(0))
    }

    async fn get_merkle_proof(&self, _txid: &str) -> Result<TxMerkleProof> {
        Err(chrononode_core::CoreError::Storage(
            "chain-merkle proofs are not served from the archive; \
             use checkpoint proofs (/v1/chains/{chain}/proofs/block/{height})"
                .to_string(),
        ))
    }

    async fn get_utxos(&self, address: &str) -> Result<Vec<UtxoEntry>> {
        let rows = self
            .index
            .get_address_utxos(&self.chain_id, address)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(txid, vout, value, height)| UtxoEntry {
                txid,
                vout,
                value_satoshis: value,
                block_height: Some(height),
                status: UtxoStatus {
                    confirmed: true,
                    block_height: Some(height),
                },
            })
            .collect())
    }
}

impl ArchiveAddressEvidence {
    async fn to_last_activity(
        &self,
        address: &str,
        row: &serde_json::Value,
    ) -> Result<AddressLastActivity> {
        let current_height = self
            .index
            .get_latest_archived_height(&self.chain_id)
            .await?
            .unwrap_or(0);
        let is_dormant = self
            .index
            .get_dormancy_status(&self.chain_id, address)
            .await?
            .is_some();
        Ok(AddressLastActivity {
            address: address.to_string(),
            chain_id: self.chain_id.clone(),
            last_txid: Some(Self::row_hash(row)),
            last_seen_block: Some(Self::row_height(row)),
            last_seen_timestamp: None,
            dormancy_seconds: 0,
            current_height,
            is_dormant,
        })
    }
}
