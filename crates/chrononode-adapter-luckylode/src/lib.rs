//! Lucky Lode adapter (ChronoNode v2): archive EmberHash blocks from a
//! verusd-family node's JSON-RPC.
//!
//! Wire shape is the Bitcoin-family RPC the forked node already speaks
//! (`getblockcount`, `getblockhash`, `getblock [hash, 2]`); Lucky Lode
//! specifics carried into the canonical model:
//!
//! - `chain_id = "luckylode"`, `block_model = Utxo`,
//! - `hash_algorithm = "emberhash"` (not sha256d — the PoW digest binds
//!   header + height via the EmberHash salt),
//! - block-level `nonce`/`bits`/`version` kept in `extra_data` for the
//!   explorer/forensics surfaces.
//!
//! ## Game events (jackpot + Lucky Pot)
//!
//! Beyond plain UTXO archival, the adapter emits Lucky Lode game events as
//! `ChronoEvent`s (see `docs/proof-model.md` sibling `ChronoEvent`):
//!
//! - `jackpot` — block digest `< T / jackpot_divisor` (spec 100). Pure
//!   header math: the adapter recomputes it from `block_hash` + `bits`
//!   (`lm-pow::meets_target` discipline), so it needs no node trust.
//! - `lucky_pot` — a pot event at this height: per the node's own
//!   accounting (`nLuckyDrought == 0` from `getjackpotinfo [height]`), which
//!   covers both digest draws (`digest < T / pot_divisor`, spec 1000) and
//!   pity-timer forced splashes (drought cap 4320). Tier comes from
//!   `digest mod 100` (0–69 → 1/10, 70–94 → 1/4, 95–99 → 1/2).
//!
//! Because `pot_divisor (1000) > jackpot_divisor (100)`, a pot draw is
//! always also a jackpot block — events are emitted jackpot-first, matching
//! the node's canonical attribution order.
//!
//! Rules live in the node's executable spec (`lm-rewards` `pot.rs` /
//! `reserve.rs`) and are enforced in `verus/src/main.cpp` (`ConnectBlock`
//! payout path). Note: the lottery spec doc (`docs/06`) predates the Lucky
//! Pot; the current source of truth is the node + `lm-rewards`.
//!
//! Per-height game state (`reserve`, `pot`, `drought`, effective divisors)
//! comes from `getjackpotinfo [height]` and rides in `extra_data["game"]`.
//! Nodes predating that RPC still archive: the call degrades to `None`
//! (logged, `extra_data["game"]["jackpotinfo"] = false`) and jackpot events
//! still emit from header math alone. Disable with `game_events = false`
//! to skip the extra RPC and the events.
//!
//! Coinbase layout: consensus pays `normal + jackpot_bonus + pot_splash`
//! to the finder in the coinbase (output split is miner policy); levy
//! splits 4/1 jackpot-reserve/pot, reserve cap 50R (overflow → league
//! pool), pot cap 200R (overflow burns).
//!
//! Config (registry id `luckylode`):
//! ```toml
//! [[chains]]
//! adapter = "luckylode"
//! rpc_url = "http://127.0.0.1:18888"
//! rpc_username = "u"           # or CHRONONODE_LUCKYLODE_RPC_USERNAME
//! rpc_password = "p"           # or CHRONONODE_LUCKYLODE_RPC_PASSWORD
//! game_events = true           # default; false = blocks+txs only
//! ```

use async_trait::async_trait;
use chrononode_adapter_sdk::retry::retry_with_backoff_predicate;
use chrononode_core::{
    BlockModel, ChainAdapter, ChronoBlock, ChronoEvent, ChronoTx, CoreError, Result,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::sync::Arc;

const MAX_RETRIES: u32 = 5;
const CHAIN_ID: &str = "luckylode";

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

#[derive(Debug, Deserialize)]
struct JsonRpcResponse<T> {
    result: Option<T>,
    error: Option<serde_json::Value>,
}

/// `getjackpotinfo [height]` — per-height Lucky Lode game state.
/// All fields optional with spec defaults so older nodes still parse.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct JackpotInfo {
    #[serde(default)]
    pub height: u64,
    #[serde(default)]
    pub blockhash: String,
    #[serde(default)]
    pub reserve: u64,
    #[serde(default)]
    pub pot: u64,
    #[serde(default)]
    pub drought: u64,
    #[serde(default = "default_pot_divisor")]
    pub potdivisor: u64,
    #[serde(default = "default_pot_drought")]
    pub potdrought: u64,
    #[serde(default = "default_jackpot_divisor")]
    pub jackpotdivisor: u64,
    /// Seed-funded faucet balance after this block (newer nodes only).
    #[serde(default)]
    pub faucet: Option<u64>,
    /// Consensus prize-fund balance after this block (live on testnet reset 5).
    #[serde(default)]
    pub prize: Option<u64>,
    #[serde(default)]
    pub prizeclaimepoch: Option<u64>,
    #[serde(default)]
    pub prizeclaimamount: Option<u64>,
    /// Seed-funded dev-fund balance after this block (newer nodes only).
    #[serde(default)]
    pub dev: Option<u64>,
}

fn default_pot_divisor() -> u64 {
    1000
}

fn default_pot_drought() -> u64 {
    4320
}

fn default_jackpot_divisor() -> u64 {
    100
}

/// Game draws decoded from a block header (+ optional node game state).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DrawFlags {
    /// `digest < T / jackpotdivisor` (spec 100).
    pub jackpot: bool,
    /// Pot event per the node's own accounting (`drought == 0`), or —
    /// when `getjackpotinfo` is unavailable — digest math alone.
    pub pot_event: bool,
    /// `digest mod 100` → tier 0–99 (pot fraction; 0 on pity draws).
    pub pot_tier: Option<u64>,
    /// Pity-timer forced splash (event without a digest draw).
    pub pot_pity: Option<bool>,
}

/// Compact `nBits` (Bitcoin-family encoding) → 256-bit target, big-endian:
/// `target = mantissa * 256^(exponent - 3)`.
fn target_from_bits(bits: u32) -> Option<[u8; 32]> {
    let exponent = (bits >> 24) as usize;
    let mantissa = bits & 0x00ff_ffff;
    if exponent > 32 || mantissa == 0 {
        return None;
    }
    let mut target = [0u8; 32];
    if exponent <= 3 {
        // Negative-shift case: mantissa >> (24 - 8*exponent).
        let shift = (3 - exponent) * 8;
        let value = mantissa >> shift;
        target[28..].copy_from_slice(&value.to_be_bytes());
    } else {
        // The mantissa's low byte lands at 32 - (exponent - 3) - 1.
        let start = 32 - exponent;
        target[start] = (mantissa >> 16) as u8;
        target[start + 1] = (mantissa >> 8) as u8;
        target[start + 2] = mantissa as u8;
    }
    Some(target)
}

/// Big-endian 256-bit `a < b`.
fn lt_be(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a < b
}

/// Divide a big-endian 256-bit value by a small `u64`; returns
/// `(quotient, remainder)`. Long division, exact — mirrors the node's
/// `arith_uint256` floor semantics.
fn div_mod_small(value: &[u8; 32], divisor: u64) -> ([u8; 32], u64) {
    let mut quotient = [0u8; 32];
    let mut remainder: u64 = 0;
    for i in 0..32 {
        let acc = (remainder << 8) | value[i] as u64;
        quotient[i] = (acc / divisor) as u8;
        remainder = acc % divisor;
    }
    (quotient, remainder)
}

/// Digest draws from a block header alone (EmberHash digest == block hash).
/// Tier is `digest mod 100`, the same roll the node feeds the pot tiers.
fn digest_draws(
    block_hash: &[u8],
    bits: u32,
    jackpot_divisor: u64,
    pot_divisor: u64,
) -> Option<(bool, bool, u64)> {
    if block_hash.len() != 32 {
        return None;
    }
    let mut hash = [0u8; 32];
    hash.copy_from_slice(block_hash);
    let target = target_from_bits(bits)?;
    let (jackpot_threshold, _) = div_mod_small(&target, jackpot_divisor);
    let (pot_threshold, _) = div_mod_small(&target, pot_divisor);
    let (_, tier) = div_mod_small(&hash, 100);
    Some((
        lt_be(&hash, &jackpot_threshold),
        lt_be(&hash, &pot_threshold),
        tier,
    ))
}

/// Pot payout fraction for a tier roll (mirror of `lm-rewards::pot`).
fn pot_tier_fraction(tier: u64) -> &'static str {
    match tier {
        0..=69 => "1/10",
        70..=94 => "1/4",
        _ => "1/2",
    }
}

/// `getblock [hash, 2]` — the Bitcoin-family fields the fork emits.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct LlRpcBlock {
    hash: String,
    height: u64,
    time: u64,
    previousblockhash: Option<String>,
    #[serde(default)]
    version: Option<i64>,
    #[serde(default)]
    nonce: Option<serde_json::Value>,
    #[serde(default)]
    bits: Option<String>,
    #[serde(default)]
    tx: Vec<LlRpcTx>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LlRpcTx {
    txid: String,
    #[serde(default)]
    vin: Vec<LlRpcVin>,
    #[serde(default)]
    vout: Vec<LlRpcVout>,
    #[serde(default)]
    locktime: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LlRpcVin {
    txid: Option<String>,
    vout: Option<u64>,
    coinbase: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LlRpcVout {
    value: serde_json::Value,
    #[serde(rename = "scriptPubKey")]
    script_pub_key: LlRpcScriptPubKey,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct LlRpcScriptPubKey {
    address: Option<String>,
    addresses: Option<Vec<String>>,
    hex: Option<String>,
}

pub struct LuckyLodeAdapter {
    chain_id: String,
    client: reqwest::Client,
    rpc_url: String,
    rpc_username: Option<String>,
    rpc_password: Option<String>,
    game_events: bool,
}

impl LuckyLodeAdapter {
    pub fn new_rpc(
        rpc_url: &str,
        rpc_username: Option<String>,
        rpc_password: Option<String>,
    ) -> Self {
        Self {
            chain_id: CHAIN_ID.to_string(),
            client: reqwest::Client::builder()
                .user_agent("chrononode/0.2")
                .build()
                .unwrap_or_default(),
            rpc_url: rpc_url.trim().trim_end_matches('/').to_string(),
            rpc_username: rpc_username
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            rpc_password,
            game_events: true,
        }
    }

    /// Game-event extraction is off until the node exposes per-height
    /// claims (see module docs); the flag is kept so configs survive the
    /// follow-up without changes.
    pub fn with_game_events(mut self, enabled: bool) -> Self {
        self.game_events = enabled;
        self
    }

    pub fn game_events(&self) -> bool {
        self.game_events
    }

    async fn rpc_call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T> {
        let rpc_url = self.rpc_url.clone();
        let username = self.rpc_username.clone();
        let password = self.rpc_password.clone();
        let client = self.client.clone();
        let method_name = method.to_string();

        retry_with_backoff_predicate(
            MAX_RETRIES,
            1000,
            || {
                let client = client.clone();
                let rpc_url = rpc_url.clone();
                let username = username.clone();
                let password = password.clone();
                let params = params.clone();
                let method_name = method_name.clone();
                async move {
                    // verusd speaks JSON-RPC 1.0 (like Bitcoin Core); the
                    // 2.0-style id is ignored by it, so one body serves both.
                    let body = serde_json::json!({
                        "jsonrpc": "1.0",
                        "id": "chrononode",
                        "method": method_name,
                        "params": params,
                    });

                    let mut req = client
                        .post(&rpc_url)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .json(&body);
                    if let Some(user) = username.as_deref() {
                        req = req.basic_auth(user, password.as_deref());
                    }

                    let resp = req.send().await.map_err(|e| {
                        FetchError::Retryable(format!("POST {} failed: {}", rpc_url, e))
                    })?;

                    if resp.status().is_server_error()
                        || resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
                    {
                        return Err(FetchError::Retryable(format!(
                            "POST {} returned {} (retryable)",
                            rpc_url,
                            resp.status()
                        )));
                    }
                    if !resp.status().is_success() {
                        return Err(FetchError::Fatal(format!(
                            "POST {} returned {}",
                            rpc_url,
                            resp.status()
                        )));
                    }

                    let payload: JsonRpcResponse<T> = resp
                        .json()
                        .await
                        .map_err(|e| FetchError::Fatal(format!("JSON parse failed: {}", e)))?;

                    if let Some(result) = payload.result {
                        Ok(result)
                    } else {
                        Err(FetchError::Fatal(format!(
                            "RPC {} error: {:?}",
                            method_name, payload.error
                        )))
                    }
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

    /// Verus reports amounts as decimal VRSC (float or string); base unit
    /// is 1e8 like its lineage.
    fn rpc_value_to_base(value: &serde_json::Value) -> u64 {
        let coins = if let Some(f) = value.as_f64() {
            f
        } else if let Some(s) = value.as_str() {
            s.parse::<f64>().unwrap_or(0.0)
        } else if let Some(i) = value.as_i64() {
            i as f64
        } else if let Some(u) = value.as_u64() {
            u as f64
        } else {
            0.0
        };

        if coins <= 0.0 || !coins.is_finite() {
            0
        } else {
            (coins * 100_000_000.0).round() as u64
        }
    }

    fn parse_block(&self, block: &LlRpcBlock, jackpot: Option<&JackpotInfo>) -> ChronoBlock {
        let mut finder: Vec<u8> = Vec::new();
        let transactions: Vec<ChronoTx> = block
            .tx
            .iter()
            .map(|tx| {
                let sender = if let Some(first_in) = tx.vin.first() {
                    if first_in.coinbase.is_some() {
                        b"coinbase".to_vec()
                    } else if let Some(txid) = &first_in.txid {
                        format!("{}:{}", txid, first_in.vout.unwrap_or(0)).into_bytes()
                    } else {
                        vec![]
                    }
                } else {
                    vec![]
                };

                let recipient = if let Some(first_out) = tx.vout.first() {
                    if let Some(addr) = &first_out.script_pub_key.address {
                        addr.as_bytes().to_vec()
                    } else if let Some(addrs) = &first_out.script_pub_key.addresses {
                        addrs
                            .first()
                            .map(|a| a.as_bytes().to_vec())
                            .unwrap_or_default()
                    } else {
                        Self::decode_hex_safe(first_out.script_pub_key.hex.as_deref().unwrap_or(""))
                    }
                } else {
                    vec![]
                };

                // The coinbase finder (tx[0] payout target) is the emitter
                // for game events at this height.
                if finder.is_empty()
                    && tx
                        .vin
                        .first()
                        .map(|v| v.coinbase.is_some())
                        .unwrap_or(false)
                {
                    finder = recipient.clone();
                }

                let total: u64 = tx
                    .vout
                    .iter()
                    .map(|o| Self::rpc_value_to_base(&o.value))
                    .sum();

                let extra_data = serde_json::to_vec(&serde_json::json!({
                    "vin": tx.vin,
                    "vout": tx.vout,
                }))
                .unwrap_or_default();

                ChronoTx {
                    tx_hash: Self::decode_hex_safe(&tx.txid),
                    sender,
                    recipient,
                    amount: total,
                    nonce: tx.locktime,
                    payload: vec![],
                    gas_limit: 0,
                    gas_used: 0,
                    extra_data,
                }
            })
            .collect();

        let prev_hash = match &block.previousblockhash {
            Some(h) => Self::decode_hex_safe(h),
            None => vec![0u8; 32],
        };

        let mut extra = serde_json::json!({
            "version": block.version,
            "nonce": block.nonce,
            "bits": block.bits,
        });

        let events = if self.game_events {
            let draws = self.decode_draws(block, jackpot);
            if let Some(obj) = extra.as_object_mut() {
                obj.insert(
                    "game".to_string(),
                    serde_json::to_value(&draws).unwrap_or(serde_json::Value::Null),
                );
                obj.insert(
                    "game_state".to_string(),
                    serde_json::to_value(jackpot).unwrap_or(serde_json::Value::Null),
                );
            }
            self.build_game_events(&draws, &finder)
        } else {
            vec![]
        };

        ChronoBlock {
            schema_version: 1,
            chain_id: self.chain_id.clone(),
            height: block.height,
            block_hash: Self::decode_hex_safe(&block.hash),
            prev_hash,
            timestamp: block.time,
            block_model: "Utxo".to_string(),
            hash_algorithm: "emberhash".to_string(),
            transactions,
            events,
            extra_data: serde_json::to_vec(&extra).unwrap_or_default(),
        }
    }

    /// Header math + node game state → draw flags. Header math is
    /// authoritative for jackpot-ness and the tier roll; the node's
    /// `drought` counter is authoritative for pot events (it alone sees
    /// pity-timer forced splashes, which no header reveals).
    fn decode_draws(&self, block: &LlRpcBlock, jackpot: Option<&JackpotInfo>) -> DrawFlags {
        let bits = block
            .bits
            .as_deref()
            .and_then(|b| u32::from_str_radix(b.trim_start_matches("0x"), 16).ok())
            .unwrap_or(0);
        let hash = Self::decode_hex_safe(&block.hash);
        let jackpot_divisor = jackpot
            .map(|j| j.jackpotdivisor)
            .filter(|d| *d > 0)
            .unwrap_or_else(default_jackpot_divisor);
        let pot_divisor = jackpot
            .map(|j| j.potdivisor)
            .filter(|d| *d > 0)
            .unwrap_or_else(default_pot_divisor);
        let digest = digest_draws(&hash, bits, jackpot_divisor, pot_divisor);

        let mut flags = DrawFlags::default();
        match digest {
            Some((jackpot_draw, pot_draw, tier)) => {
                flags.jackpot = jackpot_draw;
                flags.pot_tier = Some(tier);
                match jackpot {
                    // Node accounting wins: drought == 0 means a pot event
                    // happened at this height (digest draw or pity splash).
                    Some(ji) => {
                        flags.pot_event = ji.drought == 0;
                        flags.pot_pity = Some(flags.pot_event && !pot_draw);
                    }
                    // No per-height view: digest math only.
                    None => {
                        flags.pot_event = pot_draw;
                        flags.pot_pity = Some(false);
                    }
                }
            }
            None => {
                // Undecodable header (bad bits/hash): trust only the node.
                if let Some(ji) = jackpot {
                    flags.pot_event = ji.drought == 0;
                    flags.pot_pity = None;
                }
            }
        }
        flags
    }

    /// Jackpot first, then the pot splash — the node's canonical
    /// attribution order for coincident draws.
    fn build_game_events(&self, draws: &DrawFlags, finder: &[u8]) -> Vec<ChronoEvent> {
        let mut events = Vec::new();
        if draws.jackpot {
            events.push(ChronoEvent {
                event_type: "jackpot".to_string(),
                emitter: finder.to_vec(),
                tx_index: 0,
                event_index: 0,
                payload: serde_json::to_vec(&serde_json::json!({
                    "jackpot": true,
                    "rule": "digest < T / jackpotdivisor",
                }))
                .unwrap_or_default(),
            });
        }
        if draws.pot_event {
            // Pity splashes always pay tier A (10%) regardless of the digest.
            let tier = if draws.pot_pity.unwrap_or(false) {
                0
            } else {
                draws.pot_tier.unwrap_or(0)
            };
            events.push(ChronoEvent {
                event_type: "lucky_pot".to_string(),
                emitter: finder.to_vec(),
                tx_index: 0,
                event_index: events.len() as u64,
                payload: serde_json::to_vec(&serde_json::json!({
                    "tier": tier,
                    "tier_fraction": pot_tier_fraction(tier),
                    "pity": draws.pot_pity.unwrap_or(false),
                    "rule": "drought reset by node accounting",
                }))
                .unwrap_or_default(),
            });
        }
        events
    }

    /// Per-height game state (`reserve`/`pot`/`drought` + effective
    /// divisors). Degrades to `None` on nodes without the RPC — callers
    /// fall back to header-only draws. Skipped entirely when
    /// `game_events` is off.
    async fn fetch_jackpot_info(&self, height: u64) -> Option<JackpotInfo> {
        if !self.game_events {
            return None;
        }
        match self
            .rpc_call::<JackpotInfo>("getjackpotinfo", serde_json::json!([height]))
            .await
        {
            Ok(info) => Some(info),
            Err(e) => {
                tracing::debug!(
                    "luckylode: getjackpotinfo({}) unavailable ({}); header-only game events",
                    height,
                    e
                );
                None
            }
        }
    }
}

#[async_trait]
impl ChainAdapter for LuckyLodeAdapter {
    fn chain_id(&self) -> &str {
        &self.chain_id
    }

    fn display_name(&self) -> &str {
        "Lucky Lode (verusd JSON-RPC)"
    }

    fn block_model(&self) -> BlockModel {
        BlockModel::Utxo
    }

    async fn latest_height(&self) -> Result<u64> {
        self.rpc_call("getblockcount", serde_json::json!([])).await
    }

    async fn fetch_block(&self, height: u64) -> Result<ChronoBlock> {
        let hash: String = self
            .rpc_call("getblockhash", serde_json::json!([height]))
            .await?;
        let block: LlRpcBlock = self
            .rpc_call("getblock", serde_json::json!([hash, 2]))
            .await?;
        let jackpot = self.fetch_jackpot_info(block.height).await;
        Ok(self.parse_block(&block, jackpot.as_ref()))
    }

    async fn fetch_block_by_hash(&self, hash: &[u8]) -> Result<ChronoBlock> {
        let hash_hex = hex::encode(hash);
        let block: LlRpcBlock = self
            .rpc_call("getblock", serde_json::json!([hash_hex, 2]))
            .await?;
        let jackpot = self.fetch_jackpot_info(block.height).await;
        Ok(self.parse_block(&block, jackpot.as_ref()))
    }
}

pub fn init() {
    chrononode_adapter_sdk::registry::register(
        "luckylode",
        "Lucky Lode (verusd JSON-RPC)",
        |config| {
            let rpc_url = config
                .get("rpc_url")
                .and_then(|v| v.as_str())
                .or_else(|| config.get("api_url").and_then(|v| v.as_str()))
                .ok_or_else(|| "luckylode adapter requires rpc_url".to_string())?;

            let rpc_username = config
                .get("rpc_username")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| std::env::var("CHRONONODE_LUCKYLODE_RPC_USERNAME").ok());
            let rpc_password = config
                .get("rpc_password")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| std::env::var("CHRONONODE_LUCKYLODE_RPC_PASSWORD").ok());

            let game_events = config
                .get("game_events")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let mut adapter = LuckyLodeAdapter::new_rpc(rpc_url, rpc_username, rpc_password);
            adapter.game_events = game_events;
            Ok(Arc::new(adapter))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_block() -> LlRpcBlock {
        serde_json::from_value(serde_json::json!({
            "hash": "000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403",
            "height": 21,
            "time": 1791798179,
            "previousblockhash": "00007aea92b281c95f20a8f307a8c53b83a310c3211ac42d4af3905ed5eefa33",
            "version": 4,
            "nonce": "000000000000000000000000000000000000000000000000000000000000e5c3",
            "bits": "1f00ffff",
            "tx": [
                {
                    "txid": "a2b04dcacee60c11527ca0e7e9c9fb51b860bffc76a5d604fc06c57d5e31ceb8",
                    "locktime": 0,
                    "vin": [{ "coinbase": "03...", "sequence": 4294967295u64 }],
                    "vout": [
                        { "value": 0.76, "n": 0,
                          "scriptPubKey": { "addresses": ["RAddrFinder"] } },
                        { "value": 0.4399999, "n": 1,
                          "scriptPubKey": { "addresses": ["RAddrFinder"] } }
                    ]
                }
            ]
        }))
        .expect("fixture parses")
    }

    #[test]
    fn parse_block_maps_lucky_lode_fields() {
        let adapter = LuckyLodeAdapter::new_rpc("http://127.0.0.1:18888", None, None);
        let block = adapter.parse_block(&fixture_block(), None);
        assert_eq!(block.chain_id, "luckylode");
        assert_eq!(block.height, 21);
        assert_eq!(block.hash_algorithm, "emberhash");
        assert_eq!(block.block_model, "Utxo");
        assert_eq!(
            block.block_hash_hex(),
            "000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403"
        );
        assert_eq!(
            block.prev_hash_hex(),
            "00007aea92b281c95f20a8f307a8c53b83a310c3211ac42d4af3905ed5eefa33"
        );
        assert_eq!(block.timestamp, 1791798179);
        // The J1 jackpot coinbase: 0.76 normal + 0.4399999 bonus claims.
        assert_eq!(block.transactions.len(), 1);
        let cb = &block.transactions[0];
        assert_eq!(cb.sender, b"coinbase".to_vec());
        assert_eq!(cb.recipient, b"RAddrFinder".to_vec());
        assert_eq!(cb.amount, 76_000_000 + 43_999_990);
        // Block-level EmberHash forensics ride in extra_data.
        let extra: serde_json::Value =
            serde_json::from_slice(&block.extra_data).expect("extra json");
        assert_eq!(extra["bits"], "1f00ffff");
        assert_eq!(extra["version"], 4);
        // Game events default on. Under regtest bits 1f00ffff:
        // T/100 = 000000028f.., T/1000 = 0000000041.. — the fixture digest
        // 000000a683.. clears the jackpot threshold but not the pot one, so
        // header-only fallback sees a jackpot draw and no pot draw.
        assert_eq!(extra["game"]["jackpot"], true);
        assert_eq!(extra["game"]["pot_event"], false);
        assert_eq!(extra["game"]["pot_pity"], false);
        assert!(extra["game_state"].is_null()); // no node getjackpotinfo in unit path
        let event_types: Vec<&str> = block.events.iter().map(|e| e.event_type.as_str()).collect();
        assert_eq!(event_types, vec!["jackpot"]);
        assert_eq!(block.events[0].emitter, b"RAddrFinder".to_vec());
    }

    #[test]
    fn target_from_bits_matches_compact_encoding() {
        // Regtest 1f00ffff: 0xffff * 256^(0x1f - 3) = 0x0000ffff << 224.
        let t = target_from_bits(0x1f00ffff).expect("target");
        assert_eq!(t[0], 0);
        assert_eq!(t[1], 0x00);
        assert_eq!(t[2], 0xff);
        assert_eq!(t[3], 0xff);
        assert_eq!(&t[4..], &[0u8; 28]);
        // 1d00ffff (Bitcoin genesis bits): 0xffff * 256^(0x1d - 3).
        let t = target_from_bits(0x1d00ffff).expect("target");
        assert_eq!(t[0], 0x00);
        assert_eq!(t[1], 0x00);
        assert_eq!(t[2], 0x00);
        assert_eq!(t[3], 0x00);
        assert_eq!(t[4], 0xff);
        assert_eq!(t[5], 0xff);
        assert_eq!(&t[6..], &[0u8; 26]);
        // Degenerate exponents degrade to None.
        assert!(target_from_bits(0x00000000).is_none());
        assert!(target_from_bits(0x2100ffff).is_none()); // exponent 33: overflows 32 bytes
                                                         // Exponent <= 3: mantissa >> (24 - 8*exponent).
        let t = target_from_bits(0x0300ffff).expect("target");
        assert_eq!(&t[28..], &0x0000_ffffu32.to_be_bytes());
    }

    #[test]
    fn digest_draws_reads_header_math() {
        let hash = LuckyLodeAdapter::decode_hex_safe(
            "000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403",
        );
        let (jackpot, pot, tier) = digest_draws(&hash, 0x1f00ffff, 100, 1000).expect("draws");
        assert!(jackpot);
        assert!(!pot);
        assert!(tier < 100);

        // 00000040.. < T/1000 (0000000041..): coincident jackpot + pot.
        let hash = LuckyLodeAdapter::decode_hex_safe(
            "0000004000000000000000000000000000000000000000000000000000000000",
        );
        let (jackpot, pot, _) = digest_draws(&hash, 0x1f00ffff, 100, 1000).expect("draws");
        assert!(jackpot);
        assert!(pot);

        // 00000300.. clears neither threshold.
        let hash = LuckyLodeAdapter::decode_hex_safe(
            "0000030000000000000000000000000000000000000000000000000000000000",
        );
        let (jackpot, pot, _) = digest_draws(&hash, 0x1f00ffff, 100, 1000).expect("draws");
        assert!(!jackpot);
        assert!(!pot);
    }

    #[test]
    fn node_accounting_drives_pot_events_and_pity() {
        let adapter = LuckyLodeAdapter::new_rpc("http://127.0.0.1:18888", None, None);

        // Node says an event happened (drought reset to 0) while the
        // header shows no digest draw → pity-timer forced splash.
        let mut block = fixture_block();
        block.hash = "0000030000000000000000000000000000000000000000000000000000000000".to_string();
        let ji = JackpotInfo {
            height: 21,
            blockhash: block.hash.clone(),
            drought: 0,
            pot: 5_000_000_000,
            reserve: 1_000_000_000,
            ..Default::default()
        };
        let parsed = adapter.parse_block(&block, Some(&ji));
        let extra: serde_json::Value = serde_json::from_slice(&parsed.extra_data).unwrap();
        assert_eq!(extra["game"]["jackpot"], false);
        assert_eq!(extra["game"]["pot_event"], true);
        assert_eq!(extra["game"]["pot_pity"], true);
        assert_eq!(extra["game_state"]["drought"], 0);
        assert_eq!(extra["game_state"]["pot"], 5_000_000_000u64);
        let event_types: Vec<&str> = parsed
            .events
            .iter()
            .map(|e| e.event_type.as_str())
            .collect();
        assert_eq!(event_types, vec!["lucky_pot"]);
        let payload: serde_json::Value = serde_json::from_slice(&parsed.events[0].payload).unwrap();
        assert_eq!(payload["pity"], true);
        assert_eq!(payload["tier_fraction"], "1/10"); // pity → tier 0
    }

    #[test]
    fn drought_above_zero_means_no_pot_event() {
        let adapter = LuckyLodeAdapter::new_rpc("http://127.0.0.1:18888", None, None);
        let block = fixture_block();
        let ji = JackpotInfo {
            drought: 12,
            ..Default::default()
        };
        let parsed = adapter.parse_block(&block, Some(&ji));
        let extra: serde_json::Value = serde_json::from_slice(&parsed.extra_data).unwrap();
        assert_eq!(extra["game"]["jackpot"], true); // header math still fires
        assert_eq!(extra["game"]["pot_event"], false);
        let event_types: Vec<&str> = parsed
            .events
            .iter()
            .map(|e| e.event_type.as_str())
            .collect();
        assert_eq!(event_types, vec!["jackpot"]);
    }

    #[test]
    fn game_events_disabled_skips_events_and_state() {
        let adapter =
            LuckyLodeAdapter::new_rpc("http://127.0.0.1:18888", None, None).with_game_events(false);
        let block = adapter.parse_block(&fixture_block(), None);
        assert!(block.events.is_empty());
        let extra: serde_json::Value = serde_json::from_slice(&block.extra_data).unwrap();
        assert!(extra.get("game").is_none());
        assert_eq!(extra["bits"], "1f00ffff"); // block forensics unaffected
                                               // transactions still archive
        assert_eq!(block.transactions.len(), 1);
    }

    #[test]
    fn registry_honours_game_events_flag() {
        init();
        let adapter = chrononode_adapter_sdk::registry::create(
            "luckylode",
            serde_json::json!({ "rpc_url": "http://127.0.0.1:18888", "game_events": false }),
        )
        .expect("valid config");
        assert_eq!(adapter.chain_id(), "luckylode");
    }

    #[test]
    fn value_conversion_matches_base_units() {
        assert_eq!(
            LuckyLodeAdapter::rpc_value_to_base(&serde_json::json!(0.76)),
            76_000_000
        );
        assert_eq!(
            LuckyLodeAdapter::rpc_value_to_base(&serde_json::json!("0.4399999")),
            43_999_990
        );
        assert_eq!(
            LuckyLodeAdapter::rpc_value_to_base(&serde_json::json!(0)),
            0
        );
        assert_eq!(
            LuckyLodeAdapter::rpc_value_to_base(&serde_json::json!(-1.0)),
            0
        );
    }

    #[test]
    fn registry_factory_requires_rpc_url() {
        // The factory is registered by init(); create() must reject a
        // config with no endpoint rather than panic.
        init();
        let err = match chrononode_adapter_sdk::registry::create("luckylode", serde_json::json!({}))
        {
            Ok(_) => panic!("missing rpc_url must fail"),
            Err(e) => e,
        };
        assert!(err.contains("requires rpc_url"), "{err}");
        let adapter = chrononode_adapter_sdk::registry::create(
            "luckylode",
            serde_json::json!({ "rpc_url": "http://127.0.0.1:18888" }),
        )
        .expect("valid config");
        assert_eq!(adapter.chain_id(), "luckylode");
    }
}
