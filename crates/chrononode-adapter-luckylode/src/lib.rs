//! Lucky Lode adapter (ChronoNode v2): archive LuckyHash blocks from a
//! verusd-family node's JSON-RPC.
//!
//! Wire shape is the Bitcoin-family RPC the forked node already speaks
//! (`getblockcount`, `getblockhash`, `getblock [hash, 2]`); Lucky Lode
//! specifics carried into the canonical model:
//!
//! - `chain_id = "luckylode"`, `block_model = Utxo`,
//! - `hash_algorithm = "luckyhash"` (not sha256d — the PoW digest binds
//!   header + height via the LuckyHash salt),
//! - block-level `nonce`/`bits`/`version` kept in `extra_data` for the
//!   explorer/forensics surfaces.
//!
//! ## Game events (jackpot + Lucky Pot)
//!
//! Consensus since 2026-10-14: the draw is **pre-committed**, not the
//! block's PoW digest. For height `h` with parent `P`:
//!
//! ```text
//! digest = SHA256D(P.internal_bytes || h as u32 LE)
//! jackpot  iff digest < MAX / jackpot_divisor      (MAX = 2^256-1)
//! pot      iff digest < MAX / pot_divisor
//! tier     =  digest mod 100  (0-69 -> 1/10, 70-94 -> 1/4, 95-99 -> 1/2)
//! ```
//!
//! The parent hash is fixed before grinding, so a block builder knows the
//! draw class at template time and can attach the claim — which is why the
//! pool claims every find. PoW-only: PoS blocks never emit game events.
//! The node's per-height `getjackpotinfo` `drought` (0 == a pot event at
//! that height) is used only to detect pity-timer splashes, which no draw
//! reveals; regular pot events and the tier come from the digest.
//!
//! Per-height game state (`reserve`, `pot`, `drought`, effective divisors,
//! faucet/prize/dev balances) comes from `getjackpotinfo [height]` and
//! rides in `extra_data["game_state"]`. Nodes predating that RPC still
//! archive: the call degrades to `None` (logged) and draw math still
//! emits jackpot/pot events. Disable with `game_events = false` to skip
//! the extra RPC and the events.
//!
//! Coinbase layout: consensus pays `normal + jackpot_bonus + pot_splash`
//! to the finder in the coinbase (output split is miner policy); levy
//! splits 4/1 jackpot-reserve/pot, reserve cap 50R (overflow -> Prize
//! Fund), pot cap 200R (overflow burns).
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
use sha2::{Digest, Sha256};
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
    /// `precommitted_digest < MAX / jackpotdivisor` (spec 100).
    pub jackpot: bool,
    /// Pot event per the node's own accounting (`drought == 0`), or —
    /// when `getjackpotinfo` is unavailable — digest math alone.
    pub pot_event: bool,
    /// `digest mod 100` → tier 0–99 (pot fraction; 0 on pity draws).
    pub pot_tier: Option<u64>,
    /// Pity-timer forced splash (event without a digest draw).
    pub pot_pity: Option<bool>,
}

/// Pre-committed draw digest (doc 06 rev 1.2), byte-for-byte the node's
/// `lucky_draw::Digest`: SHA256D over the parent hash's *internal*
/// (serialized) bytes || height LE32, read as a big-endian 256-bit
/// integer. JSON gives the parent in display order, so reverse it.
fn precommitted_digest(prev_display_hex: &str, height: u64) -> Option<[u8; 32]> {
    let mut prev = LuckyLodeAdapter::decode_hex_safe(prev_display_hex);
    if prev.len() != 32 {
        return None;
    }
    prev.reverse();
    let mut buf = [0u8; 36];
    buf[..32].copy_from_slice(&prev);
    buf[32..36].copy_from_slice(&(height as u32).to_le_bytes());
    let first = Sha256::digest(buf);
    let second = Sha256::digest(first);
    let mut out = [0u8; 32];
    out.copy_from_slice(&second);
    Some(out)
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

/// Draw class from the pre-committed digest: jackpot/pot bands are
/// `MAX / divisor` (the node's threshold), tier is `digest mod 100`.
fn draw_class(digest: &[u8; 32], jackpot_divisor: u64, pot_divisor: u64) -> (bool, bool, u64) {
    let max = [0xffu8; 32];
    let (jackpot_threshold, _) = div_mod_small(&max, jackpot_divisor.max(1));
    let (pot_threshold, _) = div_mod_small(&max, pot_divisor.max(1));
    let (_, tier) = div_mod_small(digest, 100);
    (
        lt_be(digest, &jackpot_threshold),
        lt_be(digest, &pot_threshold),
        tier,
    )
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
    /// The fork reports PoS blocks explicitly; draws are PoW-only.
    #[serde(default)]
    pos: bool,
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
    /// Exact base-unit amount when the node provides it (it does).
    #[serde(rename = "valueSat", default)]
    value_sat: Option<u64>,
    #[serde(rename = "scriptPubKey")]
    script_pub_key: LlRpcScriptPubKey,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct LlRpcScriptPubKey {
    address: Option<String>,
    addresses: Option<Vec<String>>,
    hex: Option<String>,
}

/// Kinds of Lucky Lode address ChronoNode can judge for dormancy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchableAddress {
    /// Pay-to-public-key-hash: `L…` on mainnet/regtest, `m…`/`n…` on testnet.
    PubKeyHash,
    /// Pay-to-script-hash: `M…` on mainnet/regtest, `2…` on testnet.
    ScriptHash,
}

// Version bytes from the node's chainparams (luckyhash branch).
const MAIN_PUBKEY_ADDRESS: u8 = 48;
const MAIN_SCRIPT_ADDRESS: u8 = 50;
const TEST_PUBKEY_ADDRESS: u8 = 111;
const TEST_SCRIPT_ADDRESS: u8 = 196;
const IDENTITY_ADDRESS: u8 = 102;
const INDEX_ADDRESS: u8 = 137;
const QUANTUM_ADDRESS: u8 = 58;

/// Checks that `address` is a transparent Lucky Lode address whose spends
/// and receipts show up on chain, so a quiet history really means dormant.
///
/// Only transparent L/M (mainnet/regtest) and m/n/2 (testnet) addresses are
/// accepted. Everything else is refused:
///
/// - Shielded (Sapling/Sprout) addresses: their transfers are not visible,
///   so silence proves nothing.
/// - Identity (`i…`, LuckyID / Luckynode) addresses and friendly names
///   (`name@`): control of an identity, and of coins held by it, can move
///   through an identity update (new primary addresses, revoke/recover)
///   without any spend, so a quiet spend history does not show the coins
///   are abandoned. Luckynode draw winnings are paid to the identity's
///   primary address, which is a normal L/M address and can be watched.
/// - Index and quantum-ID addresses: not ordinary coin holders.
pub fn classify_watch_address(address: &str) -> std::result::Result<WatchableAddress, String> {
    let address = address.trim();
    if address.contains('@') {
        return Err(format!(
            "{} is a LuckyID identity name; identities can change hands through an identity update without a spend, so only transparent L/M (mainnet) or m/n/2 (testnet) addresses can be watched for dormancy",
            address
        ));
    }
    let lower = address.to_ascii_lowercase();
    if lower.starts_with("zs1")
        || lower.starts_with("ztestsapling1")
        || lower.starts_with("zregtestsapling1")
        || lower.starts_with("zc")
        || lower.starts_with("zt")
    {
        return Err(format!(
            "{} is a shielded address; its transfers are private, so ChronoNode cannot show it is dormant",
            address
        ));
    }
    let payload = bs58::decode(address)
        .with_check(None)
        .into_vec()
        .map_err(|e| format!("{} is not a valid Lucky Lode address: {}", address, e))?;
    if payload.len() != 21 {
        return Err(format!(
            "{} is not a valid Lucky Lode address: expected a 20-byte hash",
            address
        ));
    }
    match payload[0] {
        MAIN_PUBKEY_ADDRESS | TEST_PUBKEY_ADDRESS => Ok(WatchableAddress::PubKeyHash),
        MAIN_SCRIPT_ADDRESS | TEST_SCRIPT_ADDRESS => Ok(WatchableAddress::ScriptHash),
        IDENTITY_ADDRESS => Err(format!(
            "{} is a LuckyID identity address; identities can change hands through an identity update without a spend, so only transparent L/M (mainnet) or m/n/2 (testnet) addresses can be watched for dormancy",
            address
        )),
        INDEX_ADDRESS | QUANTUM_ADDRESS => Err(format!(
            "{} is an index or quantum-ID address; only transparent L/M (mainnet) or m/n/2 (testnet) addresses can be watched for dormancy",
            address
        )),
        other => Err(format!(
            "{} has version byte {}, which is not a Lucky Lode transparent address",
            address, other
        )),
    }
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

    /// Parse an AuxPoW commitment from a parent (Lucky Lode) coinbase
    /// scriptSig. The commitment is the trailing 44 bytes:
    ///   magic(4) = "LLMM" (0x4c 0x4c 0x4d 0x4d)
    ///   chain_id(4)
    ///   aux_root(32)
    ///   tree_size(4, little-endian)
    /// Returns `(chain_id, aux_root, tree_size)` when present and well-formed,
    /// or `None` when the coinbase carries no commitment (non-merged block).
    pub fn parse_coinbase_commitment(coinbase_hex: &str) -> Option<(Vec<u8>, Vec<u8>, u32)> {
        let bytes = Self::decode_hex_safe(coinbase_hex);
        if bytes.len() < 44 {
            return None;
        }
        let start = bytes.len() - 44;
        if bytes[start] != 0x4c
            || bytes[start + 1] != 0x4c
            || bytes[start + 2] != 0x4d
            || bytes[start + 3] != 0x4d
        {
            return None;
        }
        let chain_id = bytes[start + 4..start + 8].to_vec();
        let aux_root = bytes[start + 8..start + 40].to_vec();
        let tree_size = u32::from_le_bytes([
            bytes[start + 40],
            bytes[start + 41],
            bytes[start + 42],
            bytes[start + 43],
        ]);
        if tree_size == 0 || tree_size > 64 {
            return None;
        }
        Some((chain_id, aux_root, tree_size))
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
                    .map(|o| {
                        o.value_sat
                            .unwrap_or_else(|| Self::rpc_value_to_base(&o.value))
                    })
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
            "pos": block.pos,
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

        // Merged-mining: extract AuxPoW commitment from the coinbase (parent side).
        if let Some(tx0) = block.tx.first() {
            if let Some(vin0) = tx0.vin.first() {
                if let Some(cb) = &vin0.coinbase {
                    if let Some((chain_id, aux_root, tree_size)) =
                        Self::parse_coinbase_commitment(cb)
                    {
                        if let Some(obj) = extra.as_object_mut() {
                            obj.insert(
                                "auxpow_commitment".to_string(),
                                serde_json::json!({
                                    "chain_id": hex::encode(&chain_id),
                                    "aux_root": hex::encode(&aux_root),
                                    "tree_size": tree_size,
                                }),
                            );
                        }
                    }
                }
            }
        }

        ChronoBlock {
            schema_version: 1,
            chain_id: self.chain_id.clone(),
            height: block.height,
            block_hash: Self::decode_hex_safe(&block.hash),
            prev_hash,
            timestamp: block.time,
            block_model: "Utxo".to_string(),
            hash_algorithm: "luckyhash".to_string(),
            transactions,
            events,
            extra_data: serde_json::to_vec(&extra).unwrap_or_default(),
        }
    }

    /// Pre-committed draw + node game state -> draw flags. The digest
    /// (parent hash + height) is authoritative for jackpot-ness, pot-ness
    /// and the tier; the node's `drought` counter adds pity-timer forced
    /// splashes, which no draw reveals. PoS blocks never claim.
    fn decode_draws(&self, block: &LlRpcBlock, jackpot: Option<&JackpotInfo>) -> DrawFlags {
        let mut flags = DrawFlags::default();
        // Genesis has no parent and its initial drought is 0; neither is a
        // game event. Draws start at height 1.
        if block.pos || block.height == 0 {
            return flags;
        }
        let jackpot_divisor = jackpot
            .map(|j| j.jackpotdivisor)
            .filter(|d| *d > 0)
            .unwrap_or_else(default_jackpot_divisor);
        let pot_divisor = jackpot
            .map(|j| j.potdivisor)
            .filter(|d| *d > 0)
            .unwrap_or_else(default_pot_divisor);
        let digest = block
            .previousblockhash
            .as_deref()
            .and_then(|prev| precommitted_digest(prev, block.height));

        let Some(digest) = digest else {
            // Undecodable header: trust only the node's drought.
            if let Some(ji) = jackpot {
                flags.pot_event = ji.drought == 0;
                flags.pot_pity = None;
            }
            return flags;
        };
        let (jackpot_draw, pot_draw, tier) = draw_class(&digest, jackpot_divisor, pot_divisor);
        flags.jackpot = jackpot_draw;
        flags.pot_tier = Some(tier);
        match jackpot {
            // Node accounting adds pity splashes; a regular draw is still
            // authoritative for the tier.
            Some(ji) => {
                flags.pot_event = pot_draw || ji.drought == 0;
                flags.pot_pity = Some(ji.drought == 0 && !pot_draw);
            }
            // No per-height view: draw math only.
            None => {
                flags.pot_event = pot_draw;
                flags.pot_pity = Some(false);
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
                    "rule": "precommitted digest < MAX / jackpotdivisor",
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
                    "rule": "precommitted draw or node drought reset (pity)",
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

    fn encode(version: u8) -> String {
        let mut payload = vec![version];
        payload.extend_from_slice(&[0x11u8; 20]);
        bs58::encode(payload).with_check().into_string()
    }

    #[test]
    fn watch_address_accepts_transparent_kinds() {
        let main_pkh = encode(48);
        assert!(main_pkh.starts_with('L'), "{}", main_pkh);
        assert_eq!(
            classify_watch_address(&main_pkh).unwrap(),
            WatchableAddress::PubKeyHash
        );
        let main_p2sh = encode(50);
        assert!(main_p2sh.starts_with('M'), "{}", main_p2sh);
        assert_eq!(
            classify_watch_address(&main_p2sh).unwrap(),
            WatchableAddress::ScriptHash
        );
        let test_pkh = encode(111);
        assert!(test_pkh.starts_with('m') || test_pkh.starts_with('n'));
        assert_eq!(
            classify_watch_address(&test_pkh).unwrap(),
            WatchableAddress::PubKeyHash
        );
        assert_eq!(
            classify_watch_address(&encode(196)).unwrap(),
            WatchableAddress::ScriptHash
        );
    }

    #[test]
    fn watch_address_refuses_shielded_identity_and_bad_input() {
        assert!(classify_watch_address("zs1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq").is_err());
        assert!(classify_watch_address("ztestsapling1qqqqqqqqqqqqqqqq").is_err());
        let identity = encode(102);
        assert!(identity.starts_with('i'), "{}", identity);
        assert!(classify_watch_address(&identity).is_err());
        assert!(classify_watch_address(&encode(58)).is_err());
        assert!(classify_watch_address(&encode(60)).is_err()); // Verus R-address
        let mut corrupted = encode(48);
        corrupted.pop();
        corrupted.push('2');
        assert!(classify_watch_address(&corrupted).is_err());
        assert!(classify_watch_address("RAddrFinder").is_err());
    }

    #[test]
    fn watch_address_refuses_identity_on_every_network() {
        // Mainnet, testnet and regtest all use version byte 102 for
        // identities (LuckyLode-node chainparams), so one check covers all.
        for hash_byte in [0x00u8, 0x11, 0x7f, 0xff] {
            let mut payload = vec![IDENTITY_ADDRESS];
            payload.extend_from_slice(&[hash_byte; 20]);
            let id = bs58::encode(payload).with_check().into_string();
            assert!(id.starts_with('i'), "{}", id);
            let err = classify_watch_address(&id).unwrap_err();
            assert!(err.contains("identity"), "{}", err);
            assert!(err.contains("L/M"), "{}", err);
            // Surrounding whitespace must not let one through.
            assert!(classify_watch_address(&format!("  {}\n", id)).is_err());
        }
    }

    #[test]
    fn watch_address_refuses_identity_names() {
        for name in ["alice@", "luckynode.ln-01@", "ln-7@LuckyLode", "bob@"] {
            let err = classify_watch_address(name).unwrap_err();
            assert!(err.contains("identity"), "{}: {}", name, err);
        }
    }

    #[test]
    fn watch_address_refuses_index_and_quantum() {
        for version in [INDEX_ADDRESS, QUANTUM_ADDRESS] {
            let err = classify_watch_address(&encode(version)).unwrap_err();
            assert!(err.contains("index or quantum-ID"), "{}", err);
        }
    }

    fn fixture_block() -> LlRpcBlock {
        serde_json::from_value(serde_json::json!({
            "hash": "000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403",
            "height": 108,
            "time": 1791798179,
            "previousblockhash": "2222222222222222222222222222222222222222222222222222222222222222",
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
        assert_eq!(block.height, 108);
        assert_eq!(block.hash_algorithm, "luckyhash");
        assert_eq!(block.block_model, "Utxo");
        assert_eq!(
            block.block_hash_hex(),
            "000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403"
        );
        assert_eq!(
            block.prev_hash_hex(),
            "2222222222222222222222222222222222222222222222222222222222222222"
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
        assert_eq!(extra["pos"], false);
        // Known pre-committed vector: prev 0x22*32 at height 108 is a
        // jackpot draw (tier 87) and not a pot draw.
        assert_eq!(extra["game"]["jackpot"], true);
        assert_eq!(extra["game"]["pot_event"], false);
        assert_eq!(extra["game"]["pot_pity"], false);
        assert_eq!(extra["game"]["pot_tier"], 87);
        assert!(extra["game_state"].is_null()); // no node getjackpotinfo in unit path
        let event_types: Vec<&str> = block.events.iter().map(|e| e.event_type.as_str()).collect();
        assert_eq!(event_types, vec!["jackpot"]);
        assert_eq!(block.events[0].emitter, b"RAddrFinder".to_vec());
    }

    #[test]
    fn precommitted_draws_match_the_node_vectors() {
        // Vectors pinned in lm-pow::draw (and the node's DRAW KAT).
        let prev22 = "22".repeat(32);
        let d = precommitted_digest(&prev22, 108).expect("digest");
        let (jackpot, pot, tier) = draw_class(&d, 100, 1000);
        assert!(jackpot);
        assert!(!pot);
        assert_eq!(tier, 87);

        // 0x22*32 at 440 is nested inside the jackpot band (pot event).
        let d = precommitted_digest(&prev22, 440).expect("digest");
        let (jackpot, pot, tier) = draw_class(&d, 100, 1000);
        assert!(jackpot);
        assert!(pot);
        assert_eq!(tier, 66);

        // Symmetric 0x11*32 at 100 is not a jackpot draw.
        let prev11 = "11".repeat(32);
        let d = precommitted_digest(&prev11, 100).expect("digest");
        let (jackpot, pot, _) = draw_class(&d, 100, 1000);
        assert!(!jackpot);
        assert!(!pot);
    }

    #[test]
    fn node_accounting_drives_pot_events_and_pity() {
        let adapter = LuckyLodeAdapter::new_rpc("http://127.0.0.1:18888", None, None);

        // Node says an event happened (drought reset to 0) while the
        // header shows no digest draw → pity-timer forced splash.
        let mut block = fixture_block();
        block.height = 100;
        block.previousblockhash =
            Some("1111111111111111111111111111111111111111111111111111111111111111".to_string());
        let ji = JackpotInfo {
            height: 100,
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
    fn genesis_never_emits_a_pot_event() {
        let adapter = LuckyLodeAdapter::new_rpc("http://127.0.0.1:18888", None, None);
        let mut block = fixture_block();
        block.height = 0;
        block.previousblockhash = None;
        let ji = JackpotInfo {
            drought: 0,
            ..Default::default()
        };
        let parsed = adapter.parse_block(&block, Some(&ji));
        assert!(
            parsed.events.is_empty(),
            "genesis events: {:?}",
            parsed.events
        );
        let extra: serde_json::Value = serde_json::from_slice(&parsed.extra_data).unwrap();
        assert_eq!(extra["game"]["pot_event"], false);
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

    #[test]
    fn parse_coinbase_commitment_extracts_trailing_fields() {
        // Build a scriptSig whose trailing 44 bytes are the LLMM commitment.
        let mut ss = vec![0x03u8, 0x01, 0x02, 0x03]; // some leading bytes
        ss.extend_from_slice(&[0x4c, 0x4c, 0x4d, 0x4d]); // magic
        ss.extend_from_slice(&[0xdb, 0x70, 0xf1, 0x3e]); // chain_id
        ss.extend_from_slice(&[7u8; 32]); // aux_root
        ss.extend_from_slice(&10u32.to_le_bytes()); // tree_size
        let hex = hex::encode(&ss);
        let (chain_id, aux_root, tree_size) =
            LuckyLodeAdapter::parse_coinbase_commitment(&hex).unwrap();
        assert_eq!(chain_id, vec![0xdb, 0x70, 0xf1, 0x3e]);
        assert_eq!(aux_root, vec![7u8; 32]);
        assert_eq!(tree_size, 10);
    }

    #[test]
    fn parse_coinbase_commitment_none_without_magic() {
        let ss = vec![0x03u8, 0x01, 0x02, 0x03, 0x00, 0x00];
        let hex = hex::encode(&ss);
        assert!(LuckyLodeAdapter::parse_coinbase_commitment(&hex).is_none());
    }
}
