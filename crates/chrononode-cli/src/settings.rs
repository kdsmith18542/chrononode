//! Runtime settings resolution.
//!
//! Every knob has a documented precedence:
//!   CLI flag > environment variable > `config.toml` > built-in default.
//!
//! `config.toml` lives next to the operator key inside the data directory
//! (`$CHRONONODE_DATA_DIR/config.toml`, or the XDG data dir by default).

use chrononode_core::CoreConfig;
use std::path::PathBuf;

/// Root data directory: `CHRONONODE_DATA_DIR` or `<xdg data>/chrononode`.
pub fn data_dir() -> PathBuf {
    std::env::var("CHRONONODE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            dirs_next::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("chrononode")
        })
}

/// Path of the TOML config file.
pub fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

/// Load `config.toml` into a [`CoreConfig`].
///
/// Unknown or malformed sections fall back to defaults; the EVM private key
/// is always taken from the environment so it never has to live on disk.
pub fn load_config() -> CoreConfig {
    let path = config_path();
    let mut config = if path.exists() {
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    } else {
        CoreConfig::default()
    };
    if let Ok(pk) = std::env::var("CHRONONODE_EVM_PRIVATE_KEY") {
        config.attestation.evm_private_key = Some(pk);
    }
    config
}

/// Root directory holding per-chain data (storage objects + index files).
///
/// Overridable with `[storage] base_path`.
pub fn data_root() -> PathBuf {
    match load_config().storage.base_path {
        Some(base) if !base.trim().is_empty() => PathBuf::from(base),
        _ => data_dir().join("data"),
    }
}

/// Per-chain data directory (`<root>/<chain>`).
pub fn data_dir_for(chain: &str) -> PathBuf {
    data_root().join(chain)
}

/// Root directory holding per-chain index files.
///
/// Overridable with `[index] db_path`.
pub fn index_root() -> PathBuf {
    match load_config().index.db_path {
        Some(base) if !base.trim().is_empty() => PathBuf::from(base),
        _ => data_root(),
    }
}

/// Per-chain index directory (`<index root>/<chain>`).
pub fn index_dir_for(chain: &str) -> PathBuf {
    index_root().join(chain)
}

/// Per-chain index file (`<index root>/<chain>/index.db`).
pub fn index_path_for(chain: &str) -> PathBuf {
    index_dir_for(chain).join("index.db")
}

/// Storage backend name: `CHRONONODE_STORAGE_BACKEND` > `[storage] backend` >
/// `local_fs`.
pub fn storage_backend_name() -> String {
    std::env::var("CHRONONODE_STORAGE_BACKEND")
        .ok()
        .or_else(|| load_config().storage.backend)
        .unwrap_or_else(|| "local_fs".to_string())
}

/// Resolve the SP1 guest ELF path.
///
/// Precedence: `CHRONONODE_SP1_ELF` over `[zkvm] sp1_elf_path` over dev fallback
/// under `crates/chrononode-zkvm-program/target/elf-compilation`.
pub fn resolve_sp1_elf_path_with(override_path: Option<String>) -> String {
    std::env::var("CHRONONODE_SP1_ELF").ok().or(override_path).or_else(|| load_config().zkvm.sp1_elf_path.clone()).unwrap_or_else(|| {
        let relative = "crates/chrononode-zkvm-program/target/elf-compilation/riscv32im-succinct-zkvm-elf/release/chrononode-zkvm-program";
        if std::path::Path::new(relative).exists() {
            relative.to_string()
        } else {
            "../chrononode-zkvm-program/target/elf-compilation/riscv32im-succinct-zkvm-elf/release/chrononode-zkvm-program".to_string()
        }
    })
}

/// Read the SP1 guest ELF bytes, failing loudly with both knobs named.
pub fn resolve_sp1_elf_bytes_with(override_path: Option<String>) -> anyhow::Result<Vec<u8>> {
    let elf_path = resolve_sp1_elf_path_with(override_path);
    std::fs::read(&elf_path).map_err(|e| {
        anyhow::anyhow!(
            "Failed to read SP1 ELF from {}: {}. Set CHRONONODE_SP1_ELF or [zkvm] sp1_elf_path (run `cargo prove build` in crates/chrononode-zkvm-program first).",
            elf_path,
            e
        )
    })
}

/// Resolve the SP1 guest ELF from env / `config.toml` / dev fallback.
pub fn resolve_sp1_elf_bytes() -> anyhow::Result<Vec<u8>> {
    resolve_sp1_elf_bytes_with(None)
}

/// Resolve the checkpoint/SMT v2 guest ELF. `CHRONONODE_SP1_ELF_V2` wins, then the shared
/// `CHRONONODE_SP1_ELF` / `[zkvm] sp1_elf_path`, then the checked-in v2 artifact.
pub fn resolve_sp1_v2_elf_bytes() -> anyhow::Result<Vec<u8>> {
    let elf_path = std::env::var("CHRONONODE_SP1_ELF_V2")
        .ok()
        .or_else(|| std::env::var("CHRONONODE_SP1_ELF").ok())
        .or_else(|| load_config().zkvm.sp1_elf_path.clone())
        .unwrap_or_else(|| "sp1-elf/chrononode-dormancy-v2".to_string());
    std::fs::read(&elf_path).map_err(|e| {
        anyhow::anyhow!(
            "Failed to read v2 SP1 ELF from {}: {}. Set CHRONONODE_SP1_ELF_V2 or [zkvm] sp1_elf_path.",
            elf_path,
            e
        )
    })
}

/// Whether the Prometheus `/metrics` endpoint is exposed (`[metrics] enabled`).
pub fn metrics_enabled() -> bool {
    load_config().metrics.enabled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_root_falls_back_to_data_dir() {
        // The temp dir used by the test harness has no config.toml, so the
        // default `<data dir>/data` layout applies.
        let root = data_root();
        assert!(root.ends_with("data"));
    }

    #[test]
    fn storage_backend_name_defaults_to_local_fs() {
        // No env var and no config file in the test data dir.
        if std::env::var("CHRONONODE_STORAGE_BACKEND").is_err() {
            assert_eq!(storage_backend_name(), "local_fs");
        }
    }

    /// The shipped example config must parse into `CoreConfig` and land the
    /// documented values in the documented fields. This guards against the
    /// config file drifting away from the code that reads it.
    #[test]
    fn shipped_example_config_matches_the_schema() {
        let example = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/chrononode.toml.example");
        let raw = std::fs::read_to_string(&example)
            .unwrap_or_else(|e| panic!("cannot read {}: {}", example.display(), e));
        let config: CoreConfig =
            toml::from_str(&raw).unwrap_or_else(|e| panic!("example config does not parse: {}", e));

        assert_eq!(config.checkpoint_size, 1000);
        assert_eq!(config.hash_algorithm, "sha256");
        assert!(config.compression);
        assert_eq!(config.api.port, Some(8080));
        assert_eq!(config.api.rate_limiting.requests_per_second, Some(100));
        assert_eq!(config.storage.backend.as_deref(), Some("local_fs"));
        assert!(config.metrics.enabled);
        assert_eq!(config.logging.level.as_deref(), Some("info"));
        assert_eq!(config.dormancy.default_threshold_blocks, 262800);
        assert!(config.attestation.auto_submit);
        assert_eq!(config.repair.policy, chrononode_core::RepairPolicy::Refetch);
        assert_eq!(config.pruning.mode, chrononode_core::PruningMode::None);
    }
}
