pub mod arweave;
pub mod fallback;
pub mod ipfs;
pub mod local_fs;
pub mod pinata;
pub mod s3;

use chrononode_core::StorageBackend;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    LocalFs,
    Ipfs,
    Pinata,
    Arweave,
    S3,
    /// Primary `local_fs` + a secondary remote backend. Reads fall through to
    /// the secondary when the primary misses; writes go to the primary and are
    /// mirrored to the secondary.
    Fallback,
}

impl BackendKind {
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "local" | "local_fs" | "localfs" => Some(Self::LocalFs),
            "ipfs" => Some(Self::Ipfs),
            "pinata" => Some(Self::Pinata),
            "arweave" => Some(Self::Arweave),
            "s3" => Some(Self::S3),
            "fallback" => Some(Self::Fallback),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BackendConfig {
    pub local_path: String,
    pub ipfs_api_url: String,
    pub pinata_api_base: String,
    pub pinata_gateway_base: String,
    pub pinata_jwt: Option<String>,
    pub arweave_gateway_base: String,
    pub arweave_bundler_url: String,
    /// Secondary backend used by the `fallback` backend (`ipfs` or `pinata`).
    pub fallback_secondary: String,
}

impl BackendConfig {
    pub fn from_env(local_path: &str) -> Self {
        Self {
            local_path: local_path.to_string(),
            ipfs_api_url: std::env::var("CHRONONODE_IPFS_API_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:5001".to_string()),
            pinata_api_base: std::env::var("CHRONONODE_PINATA_API_BASE")
                .unwrap_or_else(|_| "https://api.pinata.cloud".to_string()),
            pinata_gateway_base: std::env::var("CHRONONODE_PINATA_GATEWAY_BASE")
                .unwrap_or_else(|_| "https://gateway.pinata.cloud".to_string()),
            pinata_jwt: std::env::var("CHRONONODE_PINATA_JWT").ok(),
            arweave_gateway_base: std::env::var("CHRONONODE_ARWEAVE_GATEWAY")
                .unwrap_or_else(|_| "https://arweave.net".to_string()),
            arweave_bundler_url: std::env::var("CHRONONODE_ARWEAVE_BUNDLER")
                .unwrap_or_else(|_| "https://node2.irys.xyz".to_string()),
            fallback_secondary: std::env::var("CHRONONODE_FALLBACK_SECONDARY")
                .unwrap_or_else(|_| "ipfs".to_string()),
        }
    }
}

pub fn create_backend(kind: BackendKind, config: &BackendConfig) -> Arc<dyn StorageBackend> {
    match kind {
        BackendKind::LocalFs => Arc::new(local_fs::LocalFsBackend::new(&config.local_path)),
        BackendKind::Ipfs => Arc::new(ipfs::IpfsBackend::new(&config.ipfs_api_url)),
        BackendKind::Pinata => Arc::new(pinata::PinataBackend::new(
            &config.pinata_api_base,
            &config.pinata_gateway_base,
            config.pinata_jwt.clone(),
        )),
        BackendKind::Arweave => Arc::new(arweave::ArweaveBackend::new(
            &config.arweave_gateway_base,
            &config.arweave_bundler_url,
        )),
        BackendKind::S3 => match s3::S3Backend::from_env() {
            Ok(backend) => Arc::new(backend),
            Err(e) => {
                tracing::error!("Failed to initialize S3 backend: {}", e);
                std::process::exit(1);
            }
        },
        BackendKind::Fallback => {
            let primary: Arc<dyn StorageBackend> =
                Arc::new(local_fs::LocalFsBackend::new(&config.local_path));
            let secondary: Arc<dyn StorageBackend> = match config.fallback_secondary.as_str() {
                "pinata" => Arc::new(pinata::PinataBackend::new(
                    &config.pinata_api_base,
                    &config.pinata_gateway_base,
                    config.pinata_jwt.clone(),
                )),
                other => {
                    if !other.eq_ignore_ascii_case("ipfs") {
                        tracing::warn!(
                            "Unknown CHRONONODE_FALLBACK_SECONDARY='{}'; using ipfs",
                            other
                        );
                    }
                    Arc::new(ipfs::IpfsBackend::new(&config.ipfs_api_url))
                }
            };
            tracing::info!(
                "Fallback storage: primary=local_fs secondary={}",
                config.fallback_secondary
            );
            Arc::new(fallback::FallbackStorage::new(primary, secondary))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_backend_is_selectable_by_name() {
        assert_eq!(
            BackendKind::from_name("fallback"),
            Some(BackendKind::Fallback)
        );
        assert_eq!(
            BackendKind::from_name("FALLBACK"),
            Some(BackendKind::Fallback)
        );
    }

    #[test]
    fn known_backend_names_still_resolve() {
        assert_eq!(
            BackendKind::from_name("local_fs"),
            Some(BackendKind::LocalFs)
        );
        assert_eq!(BackendKind::from_name("ipfs"), Some(BackendKind::Ipfs));
        assert_eq!(BackendKind::from_name("pinata"), Some(BackendKind::Pinata));
        assert_eq!(
            BackendKind::from_name("arweave"),
            Some(BackendKind::Arweave)
        );
        assert_eq!(BackendKind::from_name("s3"), Some(BackendKind::S3));
        assert_eq!(BackendKind::from_name("nope"), None);
    }

    #[test]
    fn fallback_backend_constructs_with_secondary_from_env() {
        let config = BackendConfig {
            local_path: std::env::temp_dir()
                .join("chrononode-fallback-test")
                .to_string_lossy()
                .to_string(),
            ipfs_api_url: "http://127.0.0.1:5001".to_string(),
            pinata_api_base: "https://api.pinata.cloud".to_string(),
            pinata_gateway_base: "https://gateway.pinata.cloud".to_string(),
            pinata_jwt: None,
            arweave_gateway_base: "https://arweave.net".to_string(),
            arweave_bundler_url: "https://node2.irys.xyz".to_string(),
            fallback_secondary: "ipfs".to_string(),
        };
        let backend = create_backend(BackendKind::Fallback, &config);
        assert!(Arc::strong_count(&backend) >= 1);
    }
}
