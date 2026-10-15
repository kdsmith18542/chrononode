//! BaaLS adapter (ChronoNode v2): archive BaaLS app-ledger blocks over the
//! node's HTTP API.
//!
//! Wire shapes match the baals node (`src/cli/node.rs`,
//! `src/cli/mod.rs::block_to_json`, `src/types.rs`) — verified against the
//! baals repo 2026-10-15:
//!
//! - `GET /api/v1/blocks/latest`            → `{height, hash, timestamp, tx_count}`
//! - `GET /api/v1/blocks/{h}`               → flat block JSON (see `BaalsBlockWire`)
//! - `GET /api/v1/blocks/hash/{hash}`       → same flat block JSON
//! - `GET /api/v1/transactions/{hash}`      → `{hash, status, finality, transaction}`
//!   with the full `Transaction` serde (externally tagged payload enum).
//!
//! The flat block JSON has no payload information, so each transaction's
//! detail is fetched to recover the payload (transfer vs contract call vs
//! deploy) and derive `contract_call` / `contract_deploy` ChronoEvents.
//! Detail fetch failures degrade to the flat mapping instead of failing
//! the block.
//!
//! Mapping notes:
//! - sender/recipient are hex (flat) or raw byte arrays (detail serde);
//!   the index stores `hex(bytes)`.
//! - `value` on the flat shape is a decimal string in base units.
//! - `block_model = Account`, `hash_algorithm = sha256`.

use async_trait::async_trait;
use chrononode_adapter_sdk::retry::retry_with_backoff_predicate;
use chrononode_core::{
    BlockModel, ChainAdapter, ChronoBlock, ChronoEvent, ChronoTx, CoreError, Result,
};
use std::sync::Arc;

const MAX_RETRIES: u32 = 5;

#[derive(Debug)]
enum FetchError {
    Retryable(String),
    Fatal(String),
}

impl From<FetchError> for CoreError {
    fn from(e: FetchError) -> CoreError {
        match e {
            FetchError::Retryable(msg) | FetchError::Fatal(msg) => CoreError::Adapter(msg),
        }
    }
}

/// `GET /api/v1/blocks/{h}` — `cli::block_to_json` output.
#[derive(Debug, Clone, serde::Deserialize)]
struct BaalsBlockWire {
    hash: String,
    #[serde(rename = "parentHash")]
    parent_hash: String,
    #[serde(default)]
    number: u64,
    #[serde(default)]
    height: u64,
    timestamp: u64,
    #[serde(default)]
    transactions: Vec<BaalsTxFlat>,
}

/// Flattened transaction listing inside a block.
#[derive(Debug, Clone, serde::Deserialize)]
struct BaalsTxFlat {
    hash: String,
    from: String,
    to: String,
    /// Decimal string in base units.
    value: String,
    nonce: u64,
    gas: u64,
    #[serde(rename = "gasUsed")]
    gas_used: u64,
}

/// `GET /api/v1/transactions/{hash}` envelope.
#[derive(Debug, Clone, serde::Deserialize)]
struct BaalsTxDetailEnvelope {
    transaction: BaalsTxDetail,
}

/// Full `Transaction` serde from the baals node (`types.rs`). Byte arrays
/// are JSON number arrays; the payload enum is externally tagged with
/// verbatim variant names.
#[allow(dead_code)] // wire completeness: fields exist to parse the full serde
#[derive(Debug, Clone, serde::Deserialize)]
struct BaalsTxDetail {
    hash: Vec<u8>,
    sender: Vec<u8>,
    nonce: u64,
    #[serde(default)]
    timestamp: u64,
    recipient: BaalsAddress,
    payload: BaalsPayload,
    gas_limit: u64,
    #[serde(default)]
    gas_price: u64,
}

#[derive(Debug, Clone, serde::Deserialize)]
enum BaalsAddress {
    Wallet(Vec<u8>),
    Contract(BaalsContractId),
}

#[derive(Debug, Clone, serde::Deserialize)]
struct BaalsContractId {
    id: Vec<u8>,
}

#[allow(dead_code)] // wire completeness: all payload variants must parse
#[derive(Debug, Clone, serde::Deserialize)]
enum BaalsPayload {
    Transfer {
        amount: u64,
    },
    ContractDeploy {
        wasm_bytes: Vec<u8>,
        #[serde(default)]
        init_payload: Option<Vec<u8>>,
    },
    ContractCall {
        method: String,
        #[serde(default)]
        args: Vec<Vec<u8>>,
        #[serde(default)]
        value: Option<u64>,
    },
    Data {
        data: Vec<u8>,
    },
    ValidatorSetChange {
        #[serde(default)]
        added: Vec<Vec<u8>>,
        #[serde(default)]
        removed: Vec<Vec<u8>>,
        effective_height: u64,
    },
}

impl BaalsAddress {
    fn to_bytes(&self) -> Vec<u8> {
        match self {
            BaalsAddress::Wallet(pk) => pk.clone(),
            BaalsAddress::Contract(c) => c.id.clone(),
        }
    }
}

impl BaalsPayload {
    fn amount(&self) -> u64 {
        match self {
            BaalsPayload::Transfer { amount } => *amount,
            BaalsPayload::ContractCall { value, .. } => value.unwrap_or(0),
            _ => 0,
        }
    }

    fn payload_bytes(&self) -> Vec<u8> {
        match self {
            BaalsPayload::ContractDeploy { wasm_bytes, .. } => wasm_bytes.clone(),
            BaalsPayload::ContractCall { method, args, .. } => {
                let arg_hex: Vec<String> = args.iter().map(hex::encode).collect();
                format!("{}:{}", method, arg_hex.join(",")).into_bytes()
            }
            BaalsPayload::Data { data } => data.clone(),
            _ => vec![],
        }
    }

    fn event(&self, tx_index: u64, emitter: Vec<u8>) -> Option<ChronoEvent> {
        match self {
            BaalsPayload::ContractCall { method, .. } => Some(ChronoEvent {
                event_type: "contract_call".to_string(),
                emitter,
                tx_index,
                event_index: 0,
                payload: method.as_bytes().to_vec(),
            }),
            BaalsPayload::ContractDeploy { .. } => Some(ChronoEvent {
                event_type: "contract_deploy".to_string(),
                emitter,
                tx_index,
                event_index: 0,
                payload: vec![],
            }),
            _ => None,
        }
    }
}

pub struct BaalsAdapter {
    chain_id: String,
    client: reqwest::Client,
    api_url: String,
}

impl BaalsAdapter {
    pub fn new(api_url: &str) -> Self {
        Self {
            chain_id: "baals".to_string(),
            client: reqwest::Client::new(),
            api_url: api_url.trim_end_matches('/').to_string(),
        }
    }

    async fn get_url(&self, path: &str) -> Result<serde_json::Value> {
        let url = format!("{}{}", self.api_url, path);
        let client = self.client.clone();

        retry_with_backoff_predicate(
            MAX_RETRIES,
            500,
            || {
                let url = url.clone();
                let client = client.clone();
                async move {
                    let resp =
                        client.get(&url).send().await.map_err(|e| {
                            FetchError::Retryable(format!("GET {} failed: {}", url, e))
                        })?;
                    if resp.status().is_server_error() {
                        return Err(FetchError::Retryable(format!(
                            "GET {} returned {} (retryable)",
                            url,
                            resp.status()
                        )));
                    }
                    if !resp.status().is_success() {
                        return Err(FetchError::Fatal(format!(
                            "GET {} returned {}",
                            url,
                            resp.status()
                        )));
                    }
                    resp.json()
                        .await
                        .map_err(|e| FetchError::Fatal(format!("JSON parse failed: {}", e)))
                }
            },
            |e: &FetchError| matches!(e, FetchError::Retryable(_)),
        )
        .await
        .map_err(Into::into)
    }

    fn decode_hex_safe(hex_str: &str) -> Vec<u8> {
        hex::decode(hex_str.trim_start_matches("0x")).unwrap_or_default()
    }

    /// Full transaction detail (payload + typed addresses). Non-fatal:
    /// callers fall back to the flat block mapping.
    async fn fetch_tx_detail(&self, tx_hash_hex: &str) -> Option<BaalsTxDetail> {
        let path = format!(
            "/api/v1/transactions/{}",
            tx_hash_hex.trim_start_matches("0x")
        );
        match self.get_url(&path).await {
            Ok(json) => serde_json::from_value::<BaalsTxDetailEnvelope>(json)
                .map(|e| e.transaction)
                .ok(),
            Err(_) => None,
        }
    }

    /// Parse the flat block JSON, enriching each tx with its detail when
    /// available.
    async fn parse_block(&self, wire: &BaalsBlockWire) -> ChronoBlock {
        let mut details: Vec<Option<BaalsTxDetail>> = Vec::with_capacity(wire.transactions.len());
        for tx in &wire.transactions {
            details.push(self.fetch_tx_detail(&tx.hash).await);
        }
        self.map_block(wire, &details)
    }

    fn map_block(&self, wire: &BaalsBlockWire, details: &[Option<BaalsTxDetail>]) -> ChronoBlock {
        let mut events: Vec<ChronoEvent> = Vec::new();
        let transactions: Vec<ChronoTx> = wire
            .transactions
            .iter()
            .enumerate()
            .map(|(i, flat)| {
                if let Some(detail) = details.get(i).and_then(|d| d.as_ref()) {
                    let recipient = detail.recipient.to_bytes();
                    if let Some(ev) = detail.payload.event(i as u64, recipient.clone()) {
                        events.push(ev);
                    }
                    ChronoTx {
                        tx_hash: detail.hash.clone(),
                        sender: detail.sender.clone(),
                        recipient,
                        amount: detail.payload.amount(),
                        nonce: detail.nonce,
                        payload: detail.payload.payload_bytes(),
                        gas_limit: detail.gas_limit,
                        gas_used: flat.gas_used,
                        extra_data: vec![],
                    }
                } else {
                    // Flat mapping: no payload info, no events.
                    let amount = flat.value.parse::<u64>().unwrap_or(0);
                    ChronoTx {
                        tx_hash: Self::decode_hex_safe(&flat.hash),
                        sender: Self::decode_hex_safe(&flat.from),
                        recipient: Self::decode_hex_safe(&flat.to),
                        amount,
                        nonce: flat.nonce,
                        payload: vec![],
                        gas_limit: flat.gas,
                        gas_used: flat.gas_used,
                        extra_data: vec![],
                    }
                }
            })
            .collect();

        ChronoBlock {
            schema_version: 1,
            chain_id: self.chain_id.clone(),
            height: wire.height.max(wire.number),
            block_hash: Self::decode_hex_safe(&wire.hash),
            prev_hash: Self::decode_hex_safe(&wire.parent_hash),
            timestamp: wire.timestamp,
            block_model: "Account".to_string(),
            hash_algorithm: "sha256".to_string(),
            transactions,
            events,
            extra_data: vec![],
        }
    }
}

#[async_trait]
impl ChainAdapter for BaalsAdapter {
    fn chain_id(&self) -> &str {
        &self.chain_id
    }

    fn display_name(&self) -> &str {
        "BaaLS Network"
    }

    fn block_model(&self) -> BlockModel {
        BlockModel::Account
    }

    async fn latest_height(&self) -> Result<u64> {
        let result = self.get_url("/api/v1/blocks/latest").await?;
        result
            .get("height")
            .and_then(|v| v.as_u64())
            .or_else(|| result.get("number").and_then(|v| v.as_u64()))
            .ok_or_else(|| {
                CoreError::Adapter("missing height in blocks/latest response".to_string())
            })
    }

    async fn fetch_block(&self, height: u64) -> Result<ChronoBlock> {
        let result = self.get_url(&format!("/api/v1/blocks/{}", height)).await?;
        let wire: BaalsBlockWire = serde_json::from_value(result)
            .map_err(|e| CoreError::Adapter(format!("failed to parse block: {}", e)))?;
        Ok(self.parse_block(&wire).await)
    }

    async fn fetch_block_by_hash(&self, hash: &[u8]) -> Result<ChronoBlock> {
        let hash_hex = hex::encode(hash);
        let result = self
            .get_url(&format!("/api/v1/blocks/hash/{}", hash_hex))
            .await?;
        let wire: BaalsBlockWire = serde_json::from_value(result)
            .map_err(|e| CoreError::Adapter(format!("failed to parse block: {}", e)))?;
        Ok(self.parse_block(&wire).await)
    }
}

pub fn init() {
    chrononode_adapter_sdk::registry::register("baals", "BaaLS Network", |config| {
        let url = config
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("http://localhost:8080");
        Ok(Arc::new(BaalsAdapter::new(url)))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Flat block JSON as served by `cli::block_to_json`.
    fn flat_block_json(height: u64, hash: &str) -> serde_json::Value {
        serde_json::json!({
            "hash": hash,
            "parentHash": "0000000000000000000000000000000000000000000000000000000000000000",
            "number": height,
            "height": height,
            "timestamp": 1700000000 + height,
            "transactions": [{
                "hash": format!("{:0>64}", format!("aa{}", height)),
                "from": "1111111111111111111111111111111111111111111111111111111111111111",
                "to": "2222222222222222222222222222222222222222222222222222222222222222",
                "value": "1000",
                "nonce": height,
                "gas": 21000,
                "gasUsed": 21000
            }]
        })
    }

    fn tx_detail_json() -> serde_json::Value {
        serde_json::json!({
            "hash": vec![170u8; 32],
            "sender": vec![17u8; 32],
            "nonce": 7,
            "timestamp": 1700000007,
            "recipient": { "Wallet": vec![34u8; 32] },
            "payload": { "Transfer": { "amount": 1000 } },
            "gas_limit": 21000,
            "gas_price": 1
        })
    }

    #[test]
    fn map_block_without_detail_uses_flat_shape() {
        let adapter = BaalsAdapter::new("http://127.0.0.1:1");
        let wire: BaalsBlockWire = serde_json::from_value(flat_block_json(7, "aaaa")).unwrap();
        let block = adapter.map_block(&wire, &[None]);
        assert_eq!(block.height, 7);
        assert_eq!(block.chain_id, "baals");
        assert_eq!(block.block_hash_hex(), "aaaa");
        assert_eq!(block.block_model, "Account");
        assert_eq!(block.transactions.len(), 1);
        let tx = &block.transactions[0];
        assert_eq!(tx.amount, 1000);
        assert_eq!(tx.gas_limit, 21000);
        assert_eq!(tx.gas_used, 21000);
        assert_eq!(tx.sender, vec![0x11; 32]);
        assert_eq!(tx.recipient, vec![0x22; 32]);
        assert!(block.events.is_empty());
    }

    #[test]
    fn map_block_with_detail_recovers_payload_and_events() {
        let adapter = BaalsAdapter::new("http://127.0.0.1:1");
        let wire: BaalsBlockWire = serde_json::from_value(flat_block_json(7, "aaaa")).unwrap();
        let detail: BaalsTxDetail = serde_json::from_value(tx_detail_json()).unwrap();
        let block = adapter.map_block(&wire, &[Some(detail)]);
        let tx = &block.transactions[0];
        assert_eq!(tx.tx_hash, vec![0xaa; 32]);
        assert_eq!(tx.sender, vec![0x11; 32]);
        assert_eq!(tx.recipient, vec![0x22; 32]);
        assert_eq!(tx.amount, 1000);
        assert!(block.events.is_empty()); // plain transfer emits no events
    }

    #[test]
    fn contract_call_detail_becomes_event() {
        let adapter = BaalsAdapter::new("http://127.0.0.1:1");
        let wire: BaalsBlockWire = serde_json::from_value(flat_block_json(7, "aaaa")).unwrap();
        let detail_json = serde_json::json!({
            "hash": vec![170u8; 32],
            "sender": vec![17u8; 32],
            "nonce": 7,
            "timestamp": 1700000007,
            "recipient": { "Contract": { "id": vec![99u8; 32] } },
            "payload": { "ContractCall": { "method": "mint", "args": [[1, 2, 3]], "value": 5 } },
            "gas_limit": 50000,
            "gas_price": 1
        });
        let detail: BaalsTxDetail = serde_json::from_value(detail_json).unwrap();
        let block = adapter.map_block(&wire, &[Some(detail)]);
        assert_eq!(block.transactions[0].amount, 5);
        assert_eq!(block.transactions[0].recipient, vec![99u8; 32]);
        assert_eq!(block.events.len(), 1);
        let ev = &block.events[0];
        assert_eq!(ev.event_type, "contract_call");
        assert_eq!(ev.emitter, vec![99u8; 32]);
        assert_eq!(ev.payload, b"mint".to_vec());
    }

    #[test]
    fn registry_factory_uses_url_config() {
        init();
        let adapter = chrononode_adapter_sdk::registry::create(
            "baals",
            serde_json::json!({"url": "http://n:1"}),
        )
        .expect("valid config");
        assert_eq!(adapter.chain_id(), "baals");
    }
}
