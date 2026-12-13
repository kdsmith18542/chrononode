use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RepairPolicy {
    Skip,
    #[default]
    Refetch,
    RefetchAndReplace,
}

impl RepairPolicy {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "skip" => Self::Skip,
            "refetch-and-replace" => Self::RefetchAndReplace,
            _ => Self::Refetch,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PruningMode {
    #[default]
    None,
    Height,
    Age,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PruningConfig {
    pub mode: PruningMode,
    pub keep_blocks: u64,
    pub keep_duration_secs: u64,
    pub prune_utxos: bool,
}

impl Default for PruningConfig {
    fn default() -> Self {
        Self {
            mode: PruningMode::None,
            keep_blocks: 1000,
            keep_duration_secs: 2592000, // 30 days
            prune_utxos: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RepairConfig {
    pub policy: RepairPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DormancyConfig {
    /// Default threshold in blocks before an address is considered dormant
    #[serde(default = "default_dormancy_threshold")]
    pub default_threshold_blocks: u64,
    /// Per-chain override thresholds, e.g.  {"bitcoin": 262800, "dogecoin": 2103840}
    #[serde(default)]
    pub chain_thresholds: HashMap<String, u64>,
}

fn default_dormancy_threshold() -> u64 {
    262800 // ~5 years at 10-min blocks (BTC default)
}

impl Default for DormancyConfig {
    fn default() -> Self {
        Self {
            default_threshold_blocks: default_dormancy_threshold(),
            chain_thresholds: HashMap::new(),
        }
    }
}

impl DormancyConfig {
    pub fn threshold_for(&self, chain_id: &str) -> u64 {
        self.chain_thresholds
            .get(chain_id)
            .copied()
            .unwrap_or(self.default_threshold_blocks)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttestationConfig {
    /// BaaLS API URL for submitting attestation transactions
    pub baals_api_url: Option<String>,
    /// Path to the BaaLS account signing key file (32 bytes raw ed25519 seed)
    pub baals_key_path: Option<String>,
    /// Skip TLS certificate verification for BaaLS connections (for self-signed certs on localhost)
    #[serde(default)]
    pub baals_tls_skip_verify: bool,
    /// Auto-submit attestations when new dormant addresses are detected
    #[serde(default = "default_auto_submit")]
    pub auto_submit: bool,
    /// EVM RPC URL for submitting dormancy proofs to Resurgence contract
    pub evm_rpc_url: Option<String>,
    /// Resurgence RewardDistributor contract address
    pub evm_contract_address: Option<String>,
    /// Gas limit for EVM submission (default: 1_000_000)
    #[serde(default = "default_evm_gas_limit")]
    pub evm_gas_limit: u64,
    /// Hex-encoded secp256k1 private key for signing EVM transactions (no 0x prefix)
    pub evm_private_key: Option<String>,
    /// EVM chain ID — defaults to 421614 (Arbitrum Sepolia)
    pub evm_chain_id: Option<u64>,
}

fn default_auto_submit() -> bool {
    true
}

fn default_evm_gas_limit() -> u64 {
    1_000_000
}

impl Default for AttestationConfig {
    fn default() -> Self {
        Self {
            baals_api_url: None,
            baals_key_path: None,
            baals_tls_skip_verify: false,
            auto_submit: true,
            evm_rpc_url: None,
            evm_contract_address: None,
            evm_gas_limit: default_evm_gas_limit(),
            evm_private_key: None,
            evm_chain_id: None,
        }
    }
}

fn default_checkpoint_size() -> u64 {
    1000
}
fn default_hash_algorithm() -> String {
    "sha256".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZkvmConfig {
    pub sp1_elf_path: Option<String>,
    #[serde(default)]
    pub use_mock_verifier: bool,
    #[serde(default)]
    pub docker_mode: bool,
}

/// `[api]` — HTTP server knobs. Every value is also settable via CLI flag or
/// environment variable; the CLI/env wins, this file is the fallback.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApiConfig {
    /// Port the API server listens on (`--port`).
    #[serde(default)]
    pub port: Option<u16>,
    /// API key required by mutating endpoints (`--api-key`,
    /// `CHRONONODE_API_KEY`). Without one, mutating endpoints return 503.
    #[serde(default)]
    pub api_key: Option<String>,
    /// `[api.rate_limiting]`
    #[serde(default)]
    pub rate_limiting: RateLimitConfig,
}

/// `[api.rate_limiting]` — token-bucket rate limiting.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RateLimitConfig {
    /// Sustained requests per second (`--rate-limit`).
    #[serde(default)]
    pub requests_per_second: Option<u64>,
}

/// `[storage]` — cold-storage gateway selection.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StorageConfig {
    /// Backend name: `local_fs` | `ipfs` | `pinata` | `arweave` | `s3` |
    /// `fallback`. Overridden by `CHRONONODE_STORAGE_BACKEND`.
    #[serde(default)]
    pub backend: Option<String>,
    /// Root directory for per-chain local storage and index files. When unset
    /// the data directory (`CHRONONODE_DATA_DIR` or the XDG data dir) is used.
    #[serde(default)]
    pub base_path: Option<String>,
}

/// `[index]` — metadata index location.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexConfig {
    /// Base directory for per-chain index files (`<db_path>/<chain>/index.db`).
    /// When unset the data directory is used.
    #[serde(default)]
    pub db_path: Option<String>,
}

/// `[logging]` — tracing subscriber configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LoggingConfig {
    /// Filter directive, e.g. `info` or `chrononode_cli=debug` (`RUST_LOG`).
    #[serde(default)]
    pub level: Option<String>,
    /// `text` (default) or `json`.
    #[serde(default)]
    pub format: Option<String>,
}

/// `[metrics]` — Prometheus endpoint toggle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsConfig {
    /// Expose `/metrics` (default: true).
    #[serde(default = "default_metrics_enabled")]
    pub enabled: bool,
}

fn default_metrics_enabled() -> bool {
    true
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            enabled: default_metrics_enabled(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreConfig {
    #[serde(default = "default_checkpoint_size")]
    pub checkpoint_size: u64,
    #[serde(default = "default_hash_algorithm")]
    pub hash_algorithm: String,
    #[serde(default)]
    pub repair: RepairConfig,
    #[serde(default)]
    pub pruning: PruningConfig,
    #[serde(default)]
    pub compression: bool,
    #[serde(default)]
    pub dormancy: DormancyConfig,
    #[serde(default)]
    pub attestation: AttestationConfig,
    #[serde(default)]
    pub zkvm: ZkvmConfig,
    #[serde(default)]
    pub api: ApiConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub index: IndexConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
    #[serde(default)]
    pub metrics: MetricsConfig,
}

impl Default for CoreConfig {
    fn default() -> Self {
        Self {
            checkpoint_size: 1000,
            hash_algorithm: "sha256".to_string(),
            repair: RepairConfig::default(),
            pruning: PruningConfig::default(),
            compression: true,
            dormancy: DormancyConfig::default(),
            attestation: AttestationConfig::default(),
            zkvm: ZkvmConfig::default(),
            api: ApiConfig::default(),
            storage: StorageConfig::default(),
            index: IndexConfig::default(),
            logging: LoggingConfig::default(),
            metrics: MetricsConfig::default(),
        }
    }
}
