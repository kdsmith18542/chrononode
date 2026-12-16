use chrononode_adapter_sdk::registry;
use chrononode_cli::activity_index_store::{
    advance_coverage, index_block_activity, StoredActivityIndex,
};
use chrononode_cli::api::http::{build_router, preload_artifact_registry, ApiState, RateLimiter};
use chrononode_cli::archive::pipeline::ArchivePipeline;
use chrononode_cli::attestation::{
    checkpoint_within_min_interval, fetch_latest_checkpoint, request_signed_checkpoint,
    write_signed_checkpoint_atomic, BaalsSubmitter, CheckpointRequest,
};
use chrononode_cli::cli::{
    AddrEvidenceAction, CheckpointAction, Cli, Commands, ConfigAction, DormancyAction, MergeAction,
    QueryAction, WatchAction,
};
use chrononode_cli::index::{configured_index_kind, open_index, IndexKind};
use chrononode_cli::metrics::ApiMetrics;
use chrononode_cli::settings::{
    config_path as dirs_config_path, data_dir as dirs_data_dir, data_dir_for, index_path_for,
    load_config,
};
use chrononode_cli::storage::{create_backend, BackendConfig, BackendKind};
use chrononode_cli::verification::checkpoint::CheckpointBuilder;
use chrononode_cli::verification::merkle::verify_proof_json;
use chrononode_core::address_evidence::AddressEvidenceAdapter;
use chrononode_core::merge::{MergeAdapter, TrellisMergeAdapter, TRELLIS_CHILD_CHAIN};
use chrononode_core::{AuxPowInfo, CoreConfig, DormancyProof, MergeStatus};
use clap::Parser;
use std::path::Path;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();

    let cli = Cli::parse();

    init_adapters();

    match cli.command {
        Commands::Init => cmd_init().await?,
        Commands::Config { action } => match action {
            ConfigAction::Show => cmd_config_show().await?,
        },
        Commands::Ingest {
            chain,
            from,
            follow,
            force,
            index_backend,
        } => cmd_ingest(&chain, from, follow, force, index_backend.as_deref()).await?,
        Commands::Query { action } => match action {
            QueryAction::Block { chain, height } => cmd_query_block(&chain, height).await?,
            QueryAction::TxsBySender {
                chain,
                sender,
                limit,
            } => cmd_txs_by_sender(&chain, &sender, limit).await?,
            QueryAction::TxsByRecipient {
                chain,
                recipient,
                limit,
            } => cmd_txs_by_recipient(&chain, &recipient, limit).await?,
            QueryAction::EventsByType {
                chain,
                event_type,
                limit,
            } => cmd_events_by_type(&chain, &event_type, limit).await?,
        },
        Commands::Prove {
            chain,
            height,
            out,
            zkvm,
            address,
            recipient,
            mock,
            submit,
            baals_url,
            threshold_blocks,
        } => {
            if let Some(zkvm_type) = zkvm {
                let addr = address
                    .ok_or_else(|| anyhow::anyhow!("--address is required for zkVM proof mode"))?;
                let recipient = recipient.ok_or_else(|| {
                    anyhow::anyhow!("--recipient is required for zkVM proof mode")
                })?;
                match zkvm_type.as_str() {
                    "sp1" => {
                        if submit || baals_url.is_some() || threshold_blocks.is_some() {
                            anyhow::bail!("--submit/--baals-url/--threshold-blocks are only valid with --zkvm sp1v2");
                        }
                        cmd_prove_zkvm(&chain, &addr, &recipient, mock, out.as_deref()).await?
                    }
                    "sp1v2" => {
                        cmd_prove_zkvm_v2(
                            &chain,
                            &addr,
                            &recipient,
                            mock,
                            submit,
                            baals_url.as_deref(),
                            threshold_blocks,
                            out.as_deref(),
                        )
                        .await?
                    }
                    other => anyhow::bail!(
                        "Unsupported zkVM type: {}. Supported: 'sp1' (v1) or 'sp1v2' (checkpoint/SMT).",
                        other
                    ),
                }
            } else {
                let h = height
                    .ok_or_else(|| anyhow::anyhow!("--height is required for Merkle proof mode"))?;
                cmd_prove(&chain, h, out.as_deref()).await?
            }
        }
        Commands::IndexActivity {
            chain,
            from,
            to,
            refresh,
            reset,
            flush_every,
        } => cmd_index_activity(&chain, from, to, refresh, reset, flush_every).await?,
        Commands::CheckpointPublish {
            chain,
            baals_url,
            min_interval_seconds,
            force,
            out,
        } => {
            cmd_checkpoint_publish(
                &chain,
                baals_url.as_deref(),
                min_interval_seconds,
                force,
                out.as_deref(),
            )
            .await?
        }
        Commands::Verify { proof_file } => cmd_verify(&proof_file).await?,
        Commands::Repair { chain, height } => cmd_repair(&chain, height).await?,
        Commands::VerifyArchive { chain, from, to } => cmd_verify_archive(&chain, from, to).await?,
        Commands::Serve {
            port,
            chain,
            api_key,
            rate_limit,
            index_backend,
        } => cmd_serve(&chain, port, api_key, rate_limit, index_backend.as_deref()).await?,
        Commands::Backup { chain, out } => cmd_backup(&chain, &out).await?,
        Commands::Restore { chain, from } => cmd_restore(&chain, &from).await?,
        Commands::Stats { chain } => cmd_stats(&chain).await?,
        Commands::Adapters => cmd_adapter_list().await?,
        Commands::Checkpoint { action } => match action {
            CheckpointAction::Create { chain, from, to } => {
                cmd_checkpoint_create(&chain, from, to).await?
            }
            CheckpointAction::Anchor {
                chain,
                id,
                height,
                tx_hash,
            } => cmd_checkpoint_anchor(&chain, id.as_deref(), height, tx_hash.as_deref()).await?,
        },
        Commands::ExportCheckpoint { id, out } => {
            cmd_export_checkpoint(&id, out.as_deref()).await?
        }
        Commands::Dormancy { action } => match action {
            DormancyAction::Scan {
                chain,
                current_height,
            } => cmd_dormancy_scan(&chain, current_height).await?,
            DormancyAction::Status { chain, address } => {
                cmd_dormancy_status(&chain, &address).await?
            }
        },
        Commands::Watch { action } => match action {
            WatchAction::Add {
                chain,
                address,
                label,
                evm_wallet,
            } => cmd_watch_add(&chain, &address, label.as_deref(), evm_wallet.as_deref()).await?,
            WatchAction::Import { chain, file } => cmd_watch_import(&chain, &file).await?,
            WatchAction::Remove { chain, address } => cmd_watch_remove(&chain, &address).await?,
            WatchAction::List { chain } => cmd_watch_list(&chain).await?,
        },
        Commands::AddrEvidence { action } => match action {
            AddrEvidenceAction::Summary { chain, address } => {
                cmd_ev_summary(&chain, &address).await?
            }
            AddrEvidenceAction::Txs {
                chain,
                address,
                limit,
            } => cmd_ev_txs(&chain, &address, limit).await?,
            AddrEvidenceAction::Activity { chain, address } => {
                cmd_ev_activity(&chain, &address).await?
            }
            AddrEvidenceAction::Transfer {
                chain,
                txid,
                expected_to,
                api_url,
                api_token,
            } => {
                cmd_ev_transfer(&chain, &txid, &expected_to, &api_url, api_token.as_deref()).await?
            }
        },
        Commands::Merge { action } => match action {
            MergeAction::Verify {
                parent_chain,
                height,
                child_chain,
            } => cmd_merge_verify(&parent_chain, height, &child_chain).await?,
            MergeAction::Links {
                parent_chain,
                child_chain,
                limit,
            } => cmd_merge_links(parent_chain.as_deref(), child_chain.as_deref(), limit).await?,
        },
    }

    Ok(())
}

fn init_tracing() {
    let logging = load_config().logging;
    let level = logging
        .level
        .unwrap_or_else(|| "info".to_string())
        .parse::<tracing_subscriber::filter::Directive>()
        .unwrap_or_else(|_| tracing::Level::INFO.into());
    let filter = EnvFilter::from_default_env().add_directive(level);
    let json = logging
        .format
        .as_deref()
        .map(|f| f.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    if json {
        tracing_subscriber::fmt()
            .json()
            .with_env_filter(filter)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
}

fn init_adapters() {
    chrononode_adapter_mock::init();
    chrononode_adapter_baals::init();
    chrononode_adapter_localfile::init();
    chrononode_adapter_bitcoin::init();
    chrononode_adapter_bitcoin_light::init();
    chrononode_adapter_doge::init();
    chrononode_adapter_ethereum::init();
    chrononode_adapter_luckylode::init();
}

async fn cmd_init() -> anyhow::Result<()> {
    let data_dir = dirs_data_dir();
    std::fs::create_dir_all(&data_dir)?;
    let config_path = data_dir.join("config.toml");
    if !config_path.exists() {
        let config = CoreConfig::default();
        let toml_str = toml::to_string_pretty(&config)
            .map_err(|e| anyhow::anyhow!("failed to serialize config: {}", e))?;
        std::fs::write(&config_path, toml_str)?;
    }
    let key_path = data_dir.join("operator_key");
    if !key_path.exists() {
        let keypair = chrononode_core::OperatorKeypair::generate();
        keypair.save_to_file(&key_path)?;
        tracing::info!(
            "Generated operator keypair (pubkey: {})",
            hex::encode(keypair.verifying_key_bytes())
        );
    } else {
        tracing::info!("Operator keypair already exists at {}", key_path.display());
    }
    tracing::info!("Initialized ChronoNode at {}", data_dir.display());
    Ok(())
}

async fn cmd_config_show() -> anyhow::Result<()> {
    println!("ChronoNode v{}", env!("CARGO_PKG_VERSION"));
    println!("Data directory: {}", dirs_data_dir().display());
    println!("Config: {}/config.toml", dirs_data_dir().display());
    let key_path = dirs_data_dir().join("operator_key");
    if key_path.exists() {
        let keypair = chrononode_core::OperatorKeypair::from_file(&key_path)?;
        println!(
            "Operator pubkey: {}",
            hex::encode(keypair.verifying_key_bytes())
        );
    } else {
        println!("Operator key: not generated (run `chrononode init`)");
    }
    let config = load_config();
    let storage_name = chrononode_cli::settings::storage_backend_name();
    println!("Storage backend: {}", storage_name);
    println!(
        "Storage root: {}",
        chrononode_cli::settings::data_root().display()
    );
    println!(
        "Index root: {}",
        chrononode_cli::settings::index_root().display()
    );
    println!(
        "API port: {}",
        config
            .api
            .port
            .map(|p| p.to_string())
            .unwrap_or_else(|| "8080 (default)".into())
    );
    println!(
        "API rate limit: {}/s",
        config
            .api
            .rate_limiting
            .requests_per_second
            .map(|r| r.to_string())
            .unwrap_or_else(|| "100 (default)".into())
    );
    println!(
        "API key: {}",
        if config.api.api_key.is_some() {
            "set (config.toml)"
        } else if std::env::var("CHRONONODE_API_KEY").is_ok() {
            "set (CHRONONODE_API_KEY)"
        } else {
            "not set — mutating endpoints return 503"
        }
    );
    println!(
        "Metrics endpoint: {}",
        if config.metrics.enabled {
            "enabled"
        } else {
            "disabled"
        }
    );
    println!("Checkpoint size: {}", config.checkpoint_size);
    println!("Compression: {}", config.compression);
    if storage_name.eq_ignore_ascii_case("ipfs") {
        let url = std::env::var("CHRONONODE_IPFS_API_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:5001".to_string());
        println!("IPFS API URL: {}", url);
    }
    if storage_name.eq_ignore_ascii_case("pinata") {
        let api_base = std::env::var("CHRONONODE_PINATA_API_BASE")
            .unwrap_or_else(|_| "https://api.pinata.cloud".to_string());
        let gateway_base = std::env::var("CHRONONODE_PINATA_GATEWAY_BASE")
            .unwrap_or_else(|_| "https://gateway.pinata.cloud".to_string());
        let jwt_set = std::env::var("CHRONONODE_PINATA_JWT").is_ok();
        println!("Pinata API Base: {}", api_base);
        println!("Pinata Gateway Base: {}", gateway_base);
        println!("Pinata JWT set: {}", jwt_set);
    }
    let api_key_set = std::env::var("CHRONONODE_API_KEY").is_ok();
    println!("API key set in env: {}", api_key_set);
    Ok(())
}

fn configured_backend_kind() -> anyhow::Result<BackendKind> {
    let value = chrononode_cli::settings::storage_backend_name();
    BackendKind::from_name(&value)
        .ok_or_else(|| anyhow::anyhow!("Unsupported CHRONONODE_STORAGE_BACKEND value: {}", value))
}

fn start_config_watcher(chain: &str, pipeline: Arc<ArchivePipeline>) {
    use notify::{Event, PollWatcher, RecommendedWatcher, RecursiveMode, Watcher};
    use std::time::Duration;
    use tokio::sync::mpsc;

    let chain = chain.to_string();
    let config_path = dirs_config_path();
    let config_path = std::fs::canonicalize(&config_path).unwrap_or(config_path);
    let (tx, mut rx) = mpsc::channel(10);

    let config_path_clone = config_path.clone();
    let mut use_poll = false;

    let mut watcher: RecommendedWatcher = match Watcher::new(
        {
            let tx = tx.clone();
            let config_path_clone = config_path_clone.clone();
            move |res: Result<Event, notify::Error>| {
                if let Ok(event) = res {
                    if (event.kind.is_modify() || event.kind.is_create())
                        && event.paths.iter().any(|p| p == &config_path_clone)
                    {
                        let _ = tx.blocking_send(());
                    }
                }
            }
        },
        notify::Config::default(),
    ) {
        Ok(w) => w,
        Err(e) => {
            tracing::error!("Failed to create RecommendedWatcher: {}", e);
            return;
        }
    };

    let watch_target = if let Some(parent) = config_path.parent() {
        parent.to_path_buf()
    } else {
        config_path.clone()
    };

    if let Err(e) = watcher.watch(&watch_target, RecursiveMode::NonRecursive) {
        tracing::warn!(
            "Failed to watch path {:?} with RecommendedWatcher: {}. Falling back to PollWatcher.",
            watch_target,
            e
        );
        use_poll = true;
    }

    if use_poll {
        let mut poll_watcher = match PollWatcher::new(
            {
                let tx = tx.clone();
                let config_path_clone = config_path_clone.clone();
                move |res: Result<Event, notify::Error>| {
                    if let Ok(event) = res {
                        if (event.kind.is_modify() || event.kind.is_create())
                            && event.paths.iter().any(|p| p == &config_path_clone)
                        {
                            let _ = tx.blocking_send(());
                        }
                    }
                }
            },
            notify::Config::default().with_poll_interval(Duration::from_millis(200)),
        ) {
            Ok(w) => w,
            Err(pe) => {
                tracing::error!("Failed to create PollWatcher: {}", pe);
                return;
            }
        };

        if let Err(pe) = poll_watcher.watch(&watch_target, RecursiveMode::NonRecursive) {
            tracing::error!(
                "Failed to watch path {:?} with PollWatcher: {}",
                watch_target,
                pe
            );
            return;
        }

        tokio::spawn(async move {
            let _watcher = poll_watcher;
            while let Some(()) = rx.recv().await {
                tokio::time::sleep(Duration::from_millis(100)).await;
                while rx.try_recv().is_ok() {}

                tracing::info!(
                    "Config change detected via PollWatcher, reloading adapter for chain {}...",
                    chain
                );
                let adapter_name = resolve_adapter_name(&chain);
                let adapter_config = load_adapter_config(&adapter_name);
                match registry::create(&adapter_name, adapter_config) {
                    Ok(new_adapter) => {
                        let mut lock = pipeline.adapter.write().await;
                        *lock = new_adapter;
                        tracing::info!("Successfully reloaded adapter config for chain {}", chain);
                    }
                    Err(e) => {
                        tracing::error!("Failed to recreate adapter for chain {}: {}", chain, e);
                    }
                }
            }
        });
    } else {
        tokio::spawn(async move {
            let _watcher = watcher;
            while let Some(()) = rx.recv().await {
                tokio::time::sleep(Duration::from_millis(100)).await;
                while rx.try_recv().is_ok() {}

                tracing::info!(
                    "Config change detected via RecommendedWatcher, reloading adapter for chain {}...",
                    chain
                );
                let adapter_name = resolve_adapter_name(&chain);
                let adapter_config = load_adapter_config(&adapter_name);
                match registry::create(&adapter_name, adapter_config) {
                    Ok(new_adapter) => {
                        let mut lock = pipeline.adapter.write().await;
                        *lock = new_adapter;
                        tracing::info!("Successfully reloaded adapter config for chain {}", chain);
                    }
                    Err(e) => {
                        tracing::error!("Failed to recreate adapter for chain {}: {}", chain, e);
                    }
                }
            }
        });
    }
}

/// Map user-facing chain ids to registered adapter names.
/// `bitcoin` defaults to the maintained `bitcoin-light` (Esplora REST /
/// JSON-RPC) path; the legacy direct-RPC `bitcoin` adapter stays registered
/// for pinned full nodes and merge-mining parsing. `ethereum` is the
/// canonical EVM path (no `-light` variant exists). (`btc` is
/// intentionally NOT aliased here: the pipeline keys storage and index rows
/// by chain id, so an alias would mix `btc` rows with the adapter's native
/// `bitcoin` chain id. Use `--chain bitcoin`.)
fn resolve_adapter_name(chain: &str) -> String {
    if chain == "bitcoin" {
        let config = load_adapter_config(chain);
        let mode = config
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("light");
        if mode == "light" {
            return "bitcoin-light".to_string();
        }
    }
    chain.to_string()
}

async fn build_pipeline(
    chain: &str,
    index_backend: Option<&str>,
) -> anyhow::Result<Arc<ArchivePipeline>> {
    let data_dir = data_dir_for(chain);
    std::fs::create_dir_all(&data_dir)?;
    let adapter_name = resolve_adapter_name(chain);
    let adapter_config = load_adapter_config(&adapter_name);
    let adapter =
        registry::create(&adapter_name, adapter_config).map_err(|e| anyhow::anyhow!("{}", e))?;
    let backend_kind = configured_backend_kind()?;
    let backend_config = BackendConfig::from_env(data_dir.to_str().unwrap());
    let storage = create_backend(backend_kind, &backend_config);
    tracing::info!("Using storage backend: {:?}", backend_kind);

    let kind = match index_backend {
        Some(name) => IndexKind::from_name(name)
            .ok_or_else(|| anyhow::anyhow!("Unsupported index backend: {}", name))?,
        None => configured_index_kind(),
    };
    let db_path = index_path_for(chain);
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let postgres_url = std::env::var("CHRONONODE_POSTGRES_URL")
        .unwrap_or_else(|_| "postgres://localhost/chrononode".to_string());
    let index = open_index(kind, &db_path, &postgres_url).await?;
    tracing::info!("Using index backend: {:?}", kind);
    index
        .register_chain(chain, adapter.display_name(), chain, "EventLedger")
        .await?;
    // The pipeline honours `config.toml` (compression, pruning, repair policy,
    // dormancy thresholds, attestation, zkVM settings).
    let pipeline = Arc::new(ArchivePipeline::with_config(
        adapter,
        storage,
        index,
        load_config(),
    ));
    start_config_watcher(chain, Arc::clone(&pipeline));
    Ok(pipeline)
}

async fn cmd_ingest(
    chain: &str,
    from: u64,
    follow: bool,
    force: bool,
    index_backend: Option<&str>,
) -> anyhow::Result<()> {
    let pipeline = build_pipeline(chain, index_backend).await?;
    let start = if force {
        from
    } else {
        let last = pipeline
            .latest_archived_height(chain)
            .await?
            .map(|h| h + 1)
            .unwrap_or(from);
        std::cmp::max(last, from)
    };
    if follow {
        tracing::info!("Following chain {} from height {}", chain, start);
        let mut next_height = start;
        let mut consecutive_failures = 0u32;
        let mut shutting_down = false;
        loop {
            if shutting_down {
                tracing::info!("Graceful shutdown: finishing current block before exit");
                break;
            }
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    tracing::info!("Received shutdown signal, will exit after current block");
                    shutting_down = true;
                }
                result = ingest_follow_loop(&pipeline, chain, next_height, &mut consecutive_failures) => {
                    match result {
                        Ok(new_height) => next_height = new_height,
                        Err(e) => {
                            tracing::error!("Ingest loop error: {}", e);
                            break;
                        }
                    }
                }
            }
        }
    } else {
        tracing::info!("Ingesting chain {} from height {}", chain, start);
        let adapter = pipeline.get_adapter().await;
        let latest = adapter.latest_height().await?;
        for h in start..=std::cmp::min(start + 999, latest) {
            let (block, _) = pipeline.archive_block(h).await?;
            tracing::info!("Archived block {} (hash: {})", h, block.block_hash_hex());
        }
    }
    Ok(())
}

async fn ingest_follow_loop(
    pipeline: &ArchivePipeline,
    chain: &str,
    next_height: u64,
    consecutive_failures: &mut u32,
) -> anyhow::Result<u64> {
    let latest = match chrononode_adapter_sdk::retry::retry_with_backoff(3, 2000, || async {
        let adapter = pipeline.get_adapter().await;
        adapter.latest_height().await
    })
    .await
    {
        Ok(h) => {
            *consecutive_failures = 0;
            h
        }
        Err(e) => {
            *consecutive_failures += 1;
            chrononode_cli::metrics::record_ingest_error(chain);
            let delay = std::cmp::min(2u64.pow(*consecutive_failures) * 5, 60);
            tracing::warn!(
                "Failed to reach chain {} (attempt {}): {}. Retrying in {}s",
                chain,
                consecutive_failures,
                e,
                delay
            );
            tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
            return Ok(next_height);
        }
    };
    if next_height <= latest {
        for h in next_height..=latest {
            match pipeline.archive_block(h).await {
                Ok((block, _)) => {
                    tracing::info!("Archived block {} (hash: {})", h, block.block_hash_hex());
                    *consecutive_failures = 0;
                }
                Err(e) => {
                    *consecutive_failures += 1;
                    chrononode_cli::metrics::record_ingest_error(chain);
                    tracing::warn!(
                        "Failed to archive block {}: {}. Will retry on next cycle.",
                        h,
                        e
                    );
                    return Ok(h);
                }
            }
        }
        Ok(latest.saturating_add(1))
    } else {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        Ok(next_height)
    }
}

async fn cmd_query_block(chain: &str, height: u64) -> anyhow::Result<()> {
    let pipeline = build_pipeline(chain, None).await?;
    match pipeline.get_block_by_height(chain, height).await {
        Ok(block) => {
            println!("Block {} (chain: {})", block.height, block.chain_id);
            println!("  Hash:      {}", block.block_hash_hex());
            println!("  Prev Hash: {}", block.prev_hash_hex());
            println!("  Timestamp: {}", block.timestamp);
            println!("  Txs:       {}", block.transactions.len());
            println!("  Events:    {}", block.events.len());
        }
        Err(e) => {
            tracing::error!("Block not found: {}", e);
        }
    }
    Ok(())
}

async fn cmd_prove(chain: &str, height: u64, out: Option<&str>) -> anyhow::Result<()> {
    let pipeline = build_pipeline(chain, None).await?;
    let block = pipeline.get_block_by_height(chain, height).await?;
    let location = pipeline
        .index
        .as_ref()
        .get_block_location(chain, height)
        .await?;
    let pointer_obj = chrononode_core::StoragePointer::from_string(&location.1)
        .ok_or_else(|| anyhow::anyhow!("invalid pointer"))?;
    let cp_config = load_config();
    let key_path = dirs_data_dir().join("operator_key");
    let builder = if let Some(keypair) = chrononode_core::OperatorKeypair::from_env() {
        CheckpointBuilder::new(cp_config).with_keypair(keypair)
    } else if key_path.exists() {
        let keypair = chrononode_core::OperatorKeypair::from_file(&key_path)?;
        CheckpointBuilder::new(cp_config).with_keypair(keypair)
    } else {
        CheckpointBuilder::new(cp_config)
    };
    let result = builder.build_checkpoint(&[(block, pointer_obj)], chain, height)?;
    let proof = chrononode_core::proof::generate_proof(&result.leaves, 0)
        .ok_or_else(|| anyhow::anyhow!("failed to generate proof"))?;
    let proof_json = chrononode_cli::verification::merkle::proof_to_json(
        &proof,
        &result.checkpoint_id,
        result.start_height,
        result.signer_pubkey,
        result.signature,
        None,
        None,
    );
    pipeline
        .index
        .insert_checkpoint(
            &result.checkpoint_id,
            chain,
            result.start_height,
            result.end_height,
            &result.root_hash,
            result.signer_pubkey.as_ref(),
            result.signature.as_ref(),
        )
        .await?;
    let json = serde_json::to_string_pretty(&proof_json)?;
    match out {
        Some(path) => std::fs::write(path, &json)?,
        None => println!("{}", json),
    }
    Ok(())
}

#[cfg(not(feature = "zkvm"))]
#[allow(unused_variables)]
async fn cmd_prove_zkvm(
    chain: &str,
    address: &str,
    recipient: &str,
    mock: bool,
    out: Option<&str>,
) -> anyhow::Result<()> {
    anyhow::bail!("zkVM feature is not enabled. Build with --features zkvm to enable SP1 proving.");
}

#[cfg(feature = "zkvm")]
#[allow(unused_variables, unused_mut)]
async fn cmd_prove_zkvm(
    chain: &str,
    address: &str,
    recipient: &str,
    mock: bool,
    out: Option<&str>,
) -> anyhow::Result<()> {
    // Fail before fetching blocks if the claim could never be encoded for the hub.
    chrononode_core::public_values::chain_id_bytes32(chain)
        .map_err(|e| anyhow::anyhow!("invalid chain for an SP1 dormancy proof: {}", e))?;
    chrononode_core::public_values::parse_evm_address(recipient)
        .map_err(|e| anyhow::anyhow!("invalid --recipient: {}", e))?;
    let pipeline = build_pipeline(chain, None).await?;
    let (dormant_since_block, threshold_blocks, _) = pipeline
        .index
        .get_dormancy_status(chain, address)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Address {} is not marked as dormant on chain {}",
                address,
                chain
            )
        })?;
    let current_block = pipeline
        .latest_archived_height(chain)
        .await?
        .ok_or_else(|| anyhow::anyhow!("No blocks archived for chain {}", chain))?;
    if current_block < dormant_since_block {
        anyhow::bail!(
            "Current block {} is less than dormant since block {}",
            current_block,
            dormant_since_block
        );
    }
    let diff = current_block - dormant_since_block;
    if diff < threshold_blocks {
        anyhow::bail!(
            "Dormancy window ({} blocks) does not satisfy the threshold ({} blocks)",
            diff,
            threshold_blocks
        );
    }
    tracing::info!(
        "Fetching blocks {} to {} from storage...",
        dormant_since_block,
        current_block
    );
    #[cfg(feature = "zkvm")]
    let mut blocks: Vec<chrononode_core::zkvm::BlockSummary> = Vec::new();
    #[cfg(not(feature = "zkvm"))]
    let mut blocks: Vec<()> = Vec::new();
    for height in dormant_since_block..=current_block {
        let block = pipeline.get_block_by_height(chain, height).await?;
        #[cfg(feature = "zkvm")]
        let transactions = chrononode_cli::proof_inputs::block_tx_summaries(
            pipeline.index.as_ref(),
            chain,
            &block.transactions,
        )
        .await?;
        #[cfg(not(feature = "zkvm"))]
        let transactions: Vec<()> = Vec::new();
        #[cfg(feature = "zkvm")]
        blocks.push(chrononode_core::zkvm::BlockSummary {
            height: block.height,
            block_hash: block.block_hash_hex(),
            prev_hash: block.prev_hash_hex(),
            transactions,
        });
    }
    #[cfg(feature = "zkvm")]
    {
        let input = chrononode_core::zkvm::GuestInput {
            mode: String::new(),
            chain_id: chain.to_string(),
            address: address.to_string(),
            dormant_since_block,
            current_block,
            threshold_blocks,
            blocks,
            parent_chain_id: String::new(),
            parent_header_hex: String::new(),
            parent_target_hex: String::new(),
            aux_root_hex: String::new(),
            tree_size: 0,
            commitment_hex: String::new(),
            recipient: recipient.to_string(),
        };

        let (zk_proof, public_inputs, zk_proof_bincode) = if mock {
            chrononode_core::zkvm::generate_sp1_proof_onchain(&[], &input, true)
                .map_err(|e| anyhow::anyhow!("Failed to generate SP1 proof: {}", e))?
        } else {
            let elf = chrononode_cli::settings::resolve_sp1_elf_bytes()?;
            tracing::info!("Running SP1 prover...");
            chrononode_core::zkvm::generate_sp1_proof_onchain(&elf, &input, false)
                .map_err(|e| anyhow::anyhow!("Failed to generate SP1 proof: {}", e))?
        };
        let proof = DormancyProof {
            version: "chrononode:dormancy:v1".to_string(),
            chain_id: chain.to_string(),
            address: address.to_string(),
            dormant_since_block,
            current_block,
            threshold_blocks,
            signer_pubkey: None,
            signature: None,
            evm_wallet: Some(recipient.to_string()),
            claim_type: 8,
            proof_type: "sp1_groth16".to_string(),
            zk_proof: Some(zk_proof),
            zk_proof_bincode: Some(zk_proof_bincode),
            public_inputs: Some(public_inputs),
            confidence_tier: 1,

            zk_proof_version: 0,
            checkpoint: None,
            checkpoint_signature: None,
            source_address_hash: None,
            proof_hash_v2: None,
            activity_proof: None,
        };
        let json = serde_json::to_string_pretty(&proof)?;
        match out {
            Some(path) => std::fs::write(path, &json)?,
            None => println!("{}", json),
        }
        Ok(())
    }
    #[cfg(not(feature = "zkvm"))]
    {
        let _ = mock;
        let _ = out;
        anyhow::bail!(
            "zkVM feature is not enabled. Build with --features zkvm to enable SP1 proving."
        );
    }
}

#[cfg(not(feature = "zkvm"))]
#[allow(unused_variables, clippy::too_many_arguments)]
async fn cmd_prove_zkvm_v2(
    chain: &str,
    address: &str,
    recipient: &str,
    mock: bool,
    submit: bool,
    baals_url: Option<&str>,
    threshold_blocks: Option<u64>,
    out: Option<&str>,
) -> anyhow::Result<()> {
    anyhow::bail!("zkVM feature is not enabled. Build with --features zkvm to enable SP1 proving.");
}

#[cfg(feature = "zkvm")]
#[allow(unused_variables, clippy::too_many_arguments)]
async fn cmd_prove_zkvm_v2(
    chain: &str,
    address: &str,
    recipient: &str,
    mock: bool,
    submit: bool,
    baals_url: Option<&str>,
    threshold_blocks: Option<u64>,
    out: Option<&str>,
) -> anyhow::Result<()> {
    if mock && submit {
        anyhow::bail!(
            "--submit cannot be combined with --mock; BaaLS/contracts reject mock proofs"
        );
    }
    chrononode_core::public_values::chain_id_bytes32(chain)
        .map_err(|e| anyhow::anyhow!("invalid chain for a v2 SP1 dormancy proof: {}", e))?;
    chrononode_core::public_values::parse_evm_address(recipient)
        .map_err(|e| anyhow::anyhow!("invalid --recipient: {}", e))?;
    let canonical = chrononode_core::smt::canonicalize_address(chain, address)
        .map_err(|e| anyhow::anyhow!("invalid --address: {}", e))?;
    let mut config = load_config();
    let api_url = baals_url
        .map(|s| s.to_string())
        .or_else(|| config.attestation.baals_api_url.clone())
        .unwrap_or_else(|| "http://localhost:18080".to_string());
    config.attestation.baals_api_url = Some(api_url.clone());
    let threshold = threshold_blocks.unwrap_or_else(|| config.dormancy.threshold_for(chain));
    if threshold == 0 {
        anyhow::bail!("threshold_blocks must be non-zero");
    }

    let pipeline = build_pipeline(chain, None).await?;
    let store = StoredActivityIndex::load_for_chain(chain)?;
    let (indexed_from, indexed_height) = store.coverage().ok_or_else(|| {
        anyhow::anyhow!(
            "No activity index for chain {}. Run `chrononode index-activity --chain {} --from <height>` first.",
            chain,
            chain
        )
    })?;
    let latest_archived = pipeline
        .latest_archived_height(chain)
        .await?
        .ok_or_else(|| anyhow::anyhow!("No blocks archived for chain {}", chain))?;
    if indexed_height != latest_archived {
        anyhow::bail!(
            "Activity index ends at block {}, archive tip is {}. Run `chrononode index-activity --chain {}` so the SMT covers the archive tip.",
            indexed_height,
            latest_archived,
            chain
        );
    }
    let tip_block = pipeline.get_block_by_height(chain, indexed_height).await?;
    let tip_hash = format!("0x{}", tip_block.block_hash_hex().trim_start_matches("0x"));
    let (entry, siblings, root) = store
        .prove(chain, &canonical)
        .map_err(|e| anyhow::anyhow!("activity proof failed: {}", e))?;
    let activity_root = format!("0x{}", hex::encode(root));
    let dormant_since_block = entry.last_activity;
    if dormant_since_block < indexed_from {
        anyhow::bail!(
            "Activity for {} starts at {} which is before indexedFromHeight {}",
            canonical,
            dormant_since_block,
            indexed_from
        );
    }
    if indexed_height < dormant_since_block || indexed_height - dormant_since_block < threshold {
        anyhow::bail!(
            "Dormancy window ({} blocks) does not satisfy the threshold ({} blocks)",
            indexed_height.saturating_sub(dormant_since_block),
            threshold
        );
    }

    let checkpoint_request = CheckpointRequest {
        source_chain_id: chain.to_string(),
        tip_height: indexed_height,
        tip_hash: tip_hash.clone(),
        indexed_from_height: indexed_from,
        indexed_height,
        activity_root: activity_root.clone(),
        checkpoint_time: 0,
        nonce: 0,
    };
    let signed = request_signed_checkpoint(&api_url, &checkpoint_request)
        .await
        .map_err(|e| anyhow::anyhow!("BaaLS checkpoint failed: {}", e))?;
    let checkpoint = signed.checkpoint.clone();
    let tip_bytes = chrononode_core::smt::parse_bytes32_hex(&tip_hash)
        .map_err(|e| anyhow::anyhow!("tip hash: {}", e))?;
    let root_bytes = chrononode_core::smt::parse_bytes32_hex(&activity_root)
        .map_err(|e| anyhow::anyhow!("activity root: {}", e))?;
    let source_address_hash = format!(
        "0x{}",
        hex::encode(chrononode_core::smt::source_address_hash(&canonical))
    );
    let proof_hash_v2 = format!(
        "0x{}",
        hex::encode(
            chrononode_core::smt::proof_hash_v2(
                chain,
                &canonical,
                dormant_since_block,
                indexed_height,
                threshold,
                &tip_bytes,
                &root_bytes,
            )
            .map_err(|e| anyhow::anyhow!("proofHashV2: {}", e))?
        )
    );
    let address_proof: Vec<String> = siblings
        .iter()
        .map(|sibling| format!("0x{}", hex::encode(sibling)))
        .collect();
    let input = chrononode_core::dormancy_v2::GuestInputV2 {
        source_chain_id: chain.to_string(),
        address: canonical.clone(),
        dormant_since_block,
        current_block: indexed_height,
        threshold_blocks: threshold,
        recipient: recipient.to_string(),
        tip_hash: tip_hash.clone(),
        activity_root: activity_root.clone(),
        last_activity: entry.last_activity,
        first_seen: entry.first_seen,
        address_proof: address_proof.clone(),
    };
    // Host-side validation before invoking the prover mirrors the guest's checks.
    chrononode_core::dormancy_v2::validate_and_encode(&input)
        .map_err(|e| anyhow::anyhow!("v2 guest input invalid: {}", e))?;

    #[cfg(feature = "zkvm")]
    {
        let (zk_proof, public_inputs, zk_proof_bincode) = if mock {
            chrononode_core::zkvm::generate_sp1_proof_onchain_v2(&[], &input, true)
                .map_err(|e| anyhow::anyhow!("Failed to generate v2 SP1 proof: {}", e))?
        } else {
            let elf = chrononode_cli::settings::resolve_sp1_v2_elf_bytes()?;
            tracing::info!(
                "Running SP1 v2 prover (checkpoint tip {}, root {})...",
                indexed_height,
                activity_root
            );
            chrononode_core::zkvm::generate_sp1_proof_onchain_v2(&elf, &input, false)
                .map_err(|e| anyhow::anyhow!("Failed to generate v2 SP1 proof: {}", e))?
        };
        let proof = DormancyProof {
            version: "chrononode:dormancy:v2".to_string(),
            chain_id: chain.to_string(),
            address: canonical.clone(),
            dormant_since_block,
            current_block: indexed_height,
            threshold_blocks: threshold,
            signer_pubkey: None,
            signature: None,
            evm_wallet: Some(recipient.to_string()),
            claim_type: 8,
            proof_type: "sp1_groth16_v2".to_string(),
            zk_proof: Some(zk_proof),
            zk_proof_bincode: Some(zk_proof_bincode),
            public_inputs: Some(public_inputs),
            confidence_tier: 1,
            zk_proof_version: 2,
            checkpoint: Some(checkpoint),
            checkpoint_signature: Some(signed.signature.clone()),
            source_address_hash: Some(source_address_hash),
            proof_hash_v2: Some(proof_hash_v2),
            activity_proof: Some(address_proof),
        };
        let json = serde_json::to_string_pretty(&proof)?;
        match out {
            Some(path) => std::fs::write(path, &json)?,
            None => println!("{}", json),
        }
        if submit {
            let submitter = BaalsSubmitter::new(&config);
            if !submitter.is_configured() {
                anyhow::bail!("BaaLS signing key is not configured; cannot --submit");
            }
            let sig = submitter
                .submit_dormancy_proof(&proof, pipeline.index.as_ref())
                .await
                .map_err(|e| anyhow::anyhow!("BaaLS submit failed: {}", e))?;
            println!("baals_signature={}", sig.unwrap_or_default());
        }
        Ok(())
    }
    #[cfg(not(feature = "zkvm"))]
    {
        let _ = (mock, out);
        anyhow::bail!(
            "zkVM feature is not enabled. Build with --features zkvm to enable SP1 proving."
        );
    }
}

async fn cmd_index_activity(
    chain: &str,
    from: Option<u64>,
    to: Option<u64>,
    refresh: bool,
    reset: bool,
    flush_every: u64,
) -> anyhow::Result<()> {
    chrononode_core::public_values::chain_id_bytes32(chain)
        .map_err(|e| anyhow::anyhow!("invalid chain: {}", e))?;
    if flush_every == 0 {
        anyhow::bail!("--flush-every must be at least 1");
    }
    let pipeline = build_pipeline(chain, None).await?;
    let latest_archived = pipeline
        .latest_archived_height(chain)
        .await?
        .ok_or_else(|| anyhow::anyhow!("No blocks archived for chain {}", chain))?;

    let mut store = if reset {
        if from.is_none() {
            anyhow::bail!("--reset requires --from so coverage has a defined start");
        }
        StoredActivityIndex::new(chain)
    } else {
        StoredActivityIndex::load_for_chain(chain)?
    };

    let start = match store.coverage() {
        Some((existing_from, last)) => {
            if let Some(req_from) = from {
                if req_from < existing_from {
                    anyhow::bail!(
                        "--from {} is before existing coverage {}. Use --reset --from {} to rebuild.",
                        req_from,
                        existing_from,
                        req_from
                    );
                }
                if req_from > last + 1 {
                    anyhow::bail!(
                        "--from {} would leave a coverage gap after indexed height {}",
                        req_from,
                        last
                    );
                }
            }
            last + 1
        }
        None => from.ok_or_else(|| {
            anyhow::anyhow!(
                "No activity index yet for {}. Pass --from <height> to create it.",
                chain
            )
        })?,
    };
    let target = to.unwrap_or(latest_archived);
    if target > latest_archived {
        anyhow::bail!(
            "Requested height {} is above the archived tip {}; ingest first",
            target,
            latest_archived
        );
    }
    if start > target {
        let root = store.cached_root_hex();
        println!(
            "Activity index for {} is up to date: coverage {:?}, leaves {}, root {}",
            chain,
            store.coverage(),
            store.leaf_count(),
            root
        );
        return Ok(());
    }
    tracing::info!(
        "Indexing activity for {} heights {}..={} (source: {}, flush_every: {})",
        chain,
        start,
        target,
        if refresh {
            "provider refresh"
        } else {
            "archive"
        },
        flush_every
    );
    let mut blocks_since_save = 0u64;
    for height in start..=target {
        let block = if refresh {
            pipeline.get_adapter().await.fetch_block(height).await?
        } else {
            pipeline.get_block_by_height(chain, height).await?
        };
        index_block_activity(
            &mut store,
            chain,
            height,
            &block,
            Some(pipeline.index.as_ref()),
        )
        .await?;
        advance_coverage(&mut store, height);
        blocks_since_save += 1;
        if blocks_since_save >= flush_every {
            store.save_for_chain(chain)?;
            blocks_since_save = 0;
        }
        if height == start || height == target || (height - start) % 100 == 0 {
            // Root computation is O(leaves); only compute/cache it once at completion.
            println!(
                "indexed height {}: coverage {}..={}, {} leaves",
                height,
                store.indexed_from_height.unwrap_or(height),
                store.indexed_height.unwrap_or(height),
                store.leaf_count()
            );
        }
    }
    let root = store.cached_root_hex();
    store.save_for_chain(chain)?;
    println!(
        "Activity index for {} complete: coverage {:?}, leaves {}, root {}",
        chain,
        store.coverage(),
        store.leaf_count(),
        root
    );
    Ok(())
}

async fn cmd_checkpoint_publish(
    chain: &str,
    baals_url: Option<&str>,
    min_interval_seconds: u64,
    force: bool,
    out: Option<&str>,
) -> anyhow::Result<()> {
    chrononode_core::public_values::chain_id_bytes32(chain)
        .map_err(|e| anyhow::anyhow!("invalid chain: {}", e))?;
    let mut config = load_config();
    let api_url = baals_url
        .map(|s| s.to_string())
        .or_else(|| config.attestation.baals_api_url.clone())
        .unwrap_or_else(|| "http://localhost:18080".to_string());
    config.attestation.baals_api_url = Some(api_url.clone());

    let pipeline = build_pipeline(chain, None).await?;
    let latest_archived = pipeline
        .latest_archived_height(chain)
        .await?
        .ok_or_else(|| anyhow::anyhow!("No blocks archived for chain {}", chain))?;
    let mut store = StoredActivityIndex::load_for_chain(chain)?;
    let (_, indexed_height) = store.coverage().ok_or_else(|| {
        anyhow::anyhow!(
            "No activity index for chain {}. Run `chrononode index-activity --chain {} --from <height>` first.",
            chain,
            chain
        )
    })?;
    if indexed_height > latest_archived {
        anyhow::bail!(
            "Activity index ends at block {} but archive tip is {}; rebuild or repair the archive before publishing",
            indexed_height,
            latest_archived
        );
    }
    let mut advanced_index = false;
    if indexed_height < latest_archived {
        advanced_index = true;
        tracing::info!(
            "Advancing activity index for {} heights {}..={} from archive",
            chain,
            indexed_height + 1,
            latest_archived
        );
        let mut blocks_since_save = 0u64;
        for height in (indexed_height + 1)..=latest_archived {
            let block = pipeline.get_block_by_height(chain, height).await?;
            index_block_activity(
                &mut store,
                chain,
                height,
                &block,
                Some(pipeline.index.as_ref()),
            )
            .await?;
            advance_coverage(&mut store, height);
            blocks_since_save += 1;
            if blocks_since_save >= 1000 {
                store.save_for_chain(chain)?;
                blocks_since_save = 0;
            }
        }
    }
    let (indexed_from, indexed_height) = store
        .coverage()
        .ok_or_else(|| anyhow::anyhow!("activity index has no coverage after advance"))?;
    if indexed_height != latest_archived {
        anyhow::bail!(
            "Activity index ends at block {} but archive tip is {} after advance",
            indexed_height,
            latest_archived
        );
    }
    let tip_block = pipeline.get_block_by_height(chain, indexed_height).await?;
    let tip_hash = format!("0x{}", tip_block.block_hash_hex().trim_start_matches("0x"));
    if tip_hash.len() != 66 {
        anyhow::bail!("tip hash is not 32 bytes: {}", tip_hash);
    }
    let had_cached_root = store.cached_root.is_some();
    let activity_root = store.cached_root_hex();
    if advanced_index || !had_cached_root {
        store.save_for_chain(chain)?;
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if !force && min_interval_seconds > 0 {
        match fetch_latest_checkpoint(&api_url, chain).await {
            Ok(Some(latest)) => {
                if checkpoint_within_min_interval(
                    latest.checkpoint.checkpoint_time,
                    now,
                    min_interval_seconds,
                ) {
                    let age = now.saturating_sub(latest.checkpoint.checkpoint_time);
                    if let Some(path) = out {
                        write_signed_checkpoint_atomic(Path::new(path), &latest)?;
                    }
                    tracing::info!(
                        "BaaLS latest checkpoint for {} nonce={} age={}s < {}s; skipping publish",
                        chain,
                        latest.checkpoint.nonce,
                        age,
                        min_interval_seconds
                    );
                    println!(
                        "checkpoint-publish skipped: chain={} nonce={} age={}s min_interval={}s",
                        chain, latest.checkpoint.nonce, age, min_interval_seconds
                    );
                    return Ok(());
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(
                    "Latest checkpoint pre-check failed ({}); continuing to publish",
                    e
                );
            }
        }
    }

    let request = CheckpointRequest {
        source_chain_id: chain.to_string(),
        tip_height: indexed_height,
        tip_hash: tip_hash.clone(),
        indexed_from_height: indexed_from,
        indexed_height,
        activity_root: activity_root.clone(),
        checkpoint_time: 0,
        nonce: 0,
    };
    let signed = request_signed_checkpoint(&api_url, &request)
        .await
        .map_err(|e| anyhow::anyhow!("BaaLS checkpoint failed: {}", e))?;
    if signed.checkpoint.checkpoint_time == 0 {
        anyhow::bail!("BaaLS returned checkpoint_time=0");
    }
    if let Some(path) = out {
        write_signed_checkpoint_atomic(Path::new(path), &signed)?;
    }
    let sig_bytes = signed
        .signature
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .len()
        / 2;
    println!(
        "Published checkpoint chain={} nonce={} time={} tip={} coverage={}..{} root={} signer={} signature_bytes={}",
        signed.checkpoint.source_chain_id,
        signed.checkpoint.nonce,
        signed.checkpoint.checkpoint_time,
        signed.checkpoint.tip_height,
        signed.checkpoint.indexed_from_height,
        signed.checkpoint.indexed_height,
        signed.checkpoint.activity_root,
        signed.signer.as_deref().unwrap_or("unknown"),
        sig_bytes
    );
    Ok(())
}

async fn cmd_verify(proof_file: &str) -> anyhow::Result<()> {
    let json = std::fs::read_to_string(proof_file)?;
    let proof_value: serde_json::Value = serde_json::from_str(&json)?;
    let proof = serde_json::from_value(proof_value)
        .map_err(|e| anyhow::anyhow!("invalid proof format: {}", e))?;
    let valid = verify_proof_json(&proof);
    if valid {
        println!("Proof is VALID");
    } else {
        println!("Proof is INVALID");
    }
    Ok(())
}

async fn cmd_repair(chain: &str, height: u64) -> anyhow::Result<()> {
    let config = load_config();
    let pipeline = build_pipeline(chain, None).await?;
    let location = pipeline
        .index
        .as_ref()
        .get_block_location(chain, height)
        .await;

    match config.repair.policy {
        chrononode_core::RepairPolicy::Skip => {
            if location.is_ok() {
                tracing::info!(
                    "Block {} in chain {} is already archived — nothing to repair",
                    height,
                    chain
                );
            } else {
                tracing::warn!(
                    "Repair policy is 'skip', not repairing block {} in chain {}",
                    height,
                    chain
                );
            }
            return Ok(());
        }
        chrononode_core::RepairPolicy::Refetch => {
            if location.is_ok() {
                tracing::info!(
                    "Block {} in chain {} is already archived — nothing to repair",
                    height,
                    chain
                );
                return Ok(());
            }
        }
        chrononode_core::RepairPolicy::RefetchAndReplace => {
            // Always re-fetch and re-archive
        }
    }

    tracing::info!(
        "Re-fetching block {} from {}...",
        height,
        pipeline.get_adapter().await.display_name()
    );
    let (block, pointer) = pipeline.archive_block(height).await?;
    tracing::info!(
        "Repaired block {} (hash: {}) — stored at {}",
        height,
        block.block_hash_hex(),
        pointer
    );
    Ok(())
}

async fn cmd_verify_archive(chain: &str, from: u64, to: u64) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let postgres_url = std::env::var("CHRONONODE_POSTGRES_URL")
        .unwrap_or_else(|_| "postgres://localhost/chrononode".to_string());
    let index = open_index(kind, &db_path, &postgres_url).await?;
    tracing::info!("Verifying archive {} blocks {}-{}", chain, from, to);
    let (ok, failed, errors) = index.verify_range(chain, from, to).await?;
    println!("Verification results for {} [{}, {}]", chain, from, to);
    println!("  OK:     {}", ok);
    println!("  Failed: {}", failed);
    for err in &errors {
        println!("  - {}", err);
    }
    if failed == 0 {
        println!("Archive is COMPLETE");
    } else {
        println!("Archive has {} missing/degraded blocks", failed);
    }
    Ok(())
}

async fn cmd_backup(chain: &str, out: &str) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let backup_path = Path::new(out);
    if matches!(kind, IndexKind::Sqlite) {
        std::fs::copy(&db_path, backup_path)?;
        tracing::info!("Backed up {} index to {}", chain, out);
    } else {
        tracing::warn!("Backup command is SQLite-specific. For PostgreSQL, use pg_dump.");
    }
    Ok(())
}

async fn cmd_restore(chain: &str, from: &str) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let backup_path = Path::new(from);
    if !backup_path.exists() {
        anyhow::bail!("Backup file not found: {}", from);
    }
    std::fs::copy(backup_path, &db_path)?;
    tracing::info!("Restored {} index from {}", chain, from);
    Ok(())
}

async fn cmd_stats(chain: &str) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let postgres_url = std::env::var("CHRONONODE_POSTGRES_URL")
        .unwrap_or_else(|_| "postgres://localhost/chrononode".to_string());
    let index = open_index(kind, &db_path, &postgres_url).await?;
    let stats = index.get_stats(chain).await?;
    println!("{}", serde_json::to_string_pretty(&stats)?);
    Ok(())
}

async fn cmd_watch_add(
    chain: &str,
    address: &str,
    label: Option<&str>,
    evm_wallet: Option<&str>,
) -> anyhow::Result<()> {
    check_watchable(chain, address)?;
    let db_path = index_path_for(chain);
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let kind = configured_index_kind();
    let index = open_index(kind, &db_path, "").await?;
    index
        .add_watched_address(chain, address, 0, label, evm_wallet)
        .await?;
    tracing::info!(
        "Added address {} to watch list for chain {}",
        address,
        chain
    );
    println!("Watching address {} on chain {}", address, chain);
    Ok(())
}

async fn cmd_watch_remove(chain: &str, address: &str) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let index = open_index(kind, &db_path, "").await?;
    index.remove_watched_address(chain, address).await?;
    tracing::info!(
        "Removed address {} from watch list for chain {}",
        address,
        chain
    );
    println!(
        "Removed address {} from watch list on chain {}",
        address, chain
    );
    Ok(())
}

async fn cmd_watch_list(chain: &str) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let index = open_index(kind, &db_path, "").await?;
    let addresses = index.list_watched_addresses(chain).await?;
    if addresses.is_empty() {
        println!("No watched addresses for chain {}", chain);
    } else {
        println!("Watched addresses for chain {}:", chain);
        for (addr, block, label, evm_wallet) in &addresses {
            let label_str = label.as_deref().unwrap_or("-");
            let evm_str = evm_wallet.as_deref().unwrap_or("-");
            println!(
                "  {} (added at block {}, label: {}, evm_wallet: {})",
                addr, block, label_str, evm_str
            );
        }
    }
    Ok(())
}

/// Refuse addresses whose dormancy ChronoNode cannot judge on this chain
/// (for Lucky Lode: shielded, identity and malformed addresses).
fn check_watchable(chain: &str, address: &str) -> anyhow::Result<()> {
    if chain.eq_ignore_ascii_case("luckylode") {
        chrononode_adapter_luckylode::classify_watch_address(address)
            .map_err(|e| anyhow::anyhow!(e))?;
    }
    Ok(())
}

/// Chains whose wallet activity comes only from ChronoNode's own archive
/// (no provider evidence API): dormancy needs that archive.
fn requires_archive_for_dormancy(chain: &str) -> bool {
    chain.eq_ignore_ascii_case("luckylode")
}

async fn cmd_dormancy_scan(chain: &str, current_height: Option<u64>) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let index = open_index(kind, &db_path, "").await?;

    let height = if let Some(h) = current_height {
        h
    } else {
        let adapter_config = load_adapter_config(chain);
        let adapter_name = resolve_adapter_name(chain);
        let adapter = registry::create(&adapter_name, adapter_config)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
        adapter.latest_height().await?
    };
    // Activity is read from the local index, so dormancy can only be judged
    // up to the last archived block. Judging against a newer chain tip
    // would count unindexed recent blocks as quiet.
    let height = match index.get_latest_archived_height(chain).await? {
        Some(archived) if archived < height => {
            tracing::warn!(
                "{} archive is at block {} behind the requested height {}; scanning to {}",
                chain,
                archived,
                height,
                archived
            );
            archived
        }
        Some(_) => height,
        None if requires_archive_for_dormancy(chain) => anyhow::bail!(
            "no archived blocks for {}; run ingest before scanning for dormancy",
            chain
        ),
        None => height,
    };

    let config = load_config();
    let dormancy_config = &config.dormancy;
    let threshold = dormancy_config.threshold_for(chain);

    let submitter = BaalsSubmitter::new(&config);

    let watched = index.list_watched_addresses(chain).await?;
    if watched.is_empty() {
        println!("No watched addresses for chain {}", chain);
        return Ok(());
    }

    chrononode_cli::metrics::record_watchlist_size(chain, watched.len());

    println!(
        "Scanning {} watched addresses on {} (current height: {}, threshold: {} blocks)",
        watched.len(),
        chain,
        height,
        threshold
    );

    let mut dormant_count = 0u64;
    let mut active_count = 0u64;

    for (addr, _added_at, _label, evm_wallet) in &watched {
        let is_currently_dormant = index.get_dormancy_status(chain, addr).await?.is_some();

        // Rows added before the watch-list check existed (or written to the
        // index directly) may hold addresses whose dormancy cannot be judged,
        // such as Lucky Lode identity addresses. Never mark them dormant, and
        // drop any dormancy record they already have so no proof is issued.
        if let Err(e) = check_watchable(chain, addr) {
            tracing::warn!("Skipping watched address {} on {}: {}", addr, chain, e);
            if is_currently_dormant {
                index.clear_dormant(chain, addr).await?;
            }
            continue;
        }

        let last_seen = index.get_last_seen(chain, addr).await?;

        let (newly_dormant, dormant_since) = match last_seen {
            Some((last_height, _)) => {
                let blocks_since = height.saturating_sub(last_height);
                if blocks_since >= threshold {
                    index
                        .set_dormant(chain, addr, last_height, threshold, height)
                        .await?;
                    dormant_count += 1;
                    (!is_currently_dormant, last_height)
                } else {
                    if is_currently_dormant {
                        index.clear_dormant(chain, addr).await?;
                        tracing::info!(
                            "Address {} is active again (last seen at block {}, {} blocks ago)",
                            addr,
                            last_height,
                            blocks_since
                        );
                    }
                    active_count += 1;
                    (false, 0)
                }
            }
            None => {
                tracing::debug!(
                    "Address {} has no recorded activity yet; skipping dormancy classification",
                    addr
                );
                active_count += 1;
                (false, 0)
            }
        };

        if newly_dormant {
            chrononode_cli::metrics::record_dormancy_detected(chain);
        }

        if newly_dormant && config.attestation.auto_submit && submitter.is_configured() {
            let proof = DormancyProof {
                version: "chrononode:dormancy:v1".to_string(),
                chain_id: chain.to_string(),
                address: addr.clone(),
                dormant_since_block: dormant_since,
                current_block: height,
                threshold_blocks: threshold,
                signer_pubkey: None,
                signature: None,
                evm_wallet: evm_wallet.clone(),
                claim_type: 5,
                proof_type: "ed25519".to_string(),
                zk_proof: None,
                zk_proof_bincode: None,
                public_inputs: None,
                confidence_tier: 2,

                zk_proof_version: 0,
                checkpoint: None,
                checkpoint_signature: None,
                source_address_hash: None,
                proof_hash_v2: None,
                activity_proof: None,
            };
            match submitter
                .submit_dormancy_proof(&proof, index.as_ref())
                .await
            {
                Ok(Some(tx_hash)) => {
                    tracing::info!("Attestation submitted: tx={}", tx_hash);
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!("Failed to submit attestation: {}", e);
                }
            }
            // Pace submissions to stay under BaaLS rate limit during bulk scans
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    }

    println!(
        "Scan complete: {} dormant, {} active addresses on {}",
        dormant_count, active_count, chain
    );
    Ok(())
}

async fn cmd_dormancy_status(chain: &str, address: &str) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let index = open_index(kind, &db_path, "").await?;

    let dormant = index.get_dormancy_status(chain, address).await?;
    let last_seen = index.get_last_seen(chain, address).await?;

    match dormant {
        Some((dormant_since_block, threshold_blocks, determined_at_block)) => {
            println!("Dormancy status for {} on {}", address, chain);
            println!("  Status: DORMANT");
            println!("  Dormant since block: {}", dormant_since_block);
            println!("  Threshold: {} blocks", threshold_blocks);
            println!("  Determined at block: {}", determined_at_block);
            if let Some((h, tx)) = last_seen {
                println!("  Last activity: block {}, tx {}", h, tx);
            }
        }
        None => {
            println!("Dormancy status for {} on {}", address, chain);
            match last_seen {
                Some((h, tx)) => {
                    println!("  Status: ACTIVE (last activity at block {}, tx {})", h, tx);
                }
                None => {
                    println!("  Status: UNKNOWN (no activity tracked)");
                }
            }
        }
    }
    Ok(())
}

async fn cmd_watch_import(chain: &str, file: &str) -> anyhow::Result<()> {
    let content = std::fs::read_to_string(file)?;
    let db_path = index_path_for(chain);
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let kind = configured_index_kind();
    let index = open_index(kind, &db_path, "").await?;

    let mut count = 0u64;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let (address, label) = match line.split_once(',') {
            Some((addr, lbl)) => (addr.trim(), Some(lbl.trim())),
            None => (line, None),
        };
        check_watchable(chain, address)?;
        index
            .add_watched_address(chain, address, 0, label, None)
            .await?;
        count += 1;
    }
    tracing::info!(
        "Imported {} addresses to watch list for chain {}",
        count,
        chain
    );
    println!(
        "Imported {} addresses to watch list for chain {}",
        count, chain
    );
    Ok(())
}

async fn cmd_adapter_list() -> anyhow::Result<()> {
    let adapters = registry::list_adapters();
    if adapters.is_empty() {
        println!("No adapters registered.");
    } else {
        println!("Registered adapters:");
        for (name, display) in &adapters {
            println!("  {} — {}", name, display);
        }
    }
    Ok(())
}

fn load_adapter_config(chain: &str) -> serde_json::Value {
    let config_path = dirs_config_path();
    if let Ok(content) = std::fs::read_to_string(&config_path) {
        if let Ok(config) = content.parse::<toml::Table>() {
            if let Some(adapters) = config.get("adapters") {
                if let Some(adapter) = adapters.get(chain) {
                    if let Ok(json) = serde_json::to_value(adapter.clone()) {
                        return json;
                    }
                }
            }
        }
    }
    serde_json::json!({})
}

async fn cmd_txs_by_sender(chain: &str, sender: &str, limit: u64) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let postgres_url = std::env::var("CHRONONODE_POSTGRES_URL")
        .unwrap_or_else(|_| "postgres://localhost/chrononode".to_string());
    let index = open_index(kind, &db_path, &postgres_url).await?;
    let txs = index.get_txns_by_sender(chain, sender, limit, 0).await?;
    println!("{}", serde_json::to_string_pretty(&txs)?);
    Ok(())
}

async fn cmd_txs_by_recipient(chain: &str, recipient: &str, limit: u64) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let postgres_url = std::env::var("CHRONONODE_POSTGRES_URL")
        .unwrap_or_else(|_| "postgres://localhost/chrononode".to_string());
    let index = open_index(kind, &db_path, &postgres_url).await?;
    let txs = index
        .get_txns_by_recipient(chain, recipient, limit, 0)
        .await?;
    println!("{}", serde_json::to_string_pretty(&txs)?);
    Ok(())
}

async fn cmd_events_by_type(chain: &str, event_type: &str, limit: u64) -> anyhow::Result<()> {
    let db_path = index_path_for(chain);
    let kind = configured_index_kind();
    let postgres_url = std::env::var("CHRONONODE_POSTGRES_URL")
        .unwrap_or_else(|_| "postgres://localhost/chrononode".to_string());
    let index = open_index(kind, &db_path, &postgres_url).await?;
    let events = index
        .get_events_by_type(chain, event_type, limit, 0)
        .await?;
    println!("{}", serde_json::to_string_pretty(&events)?);
    Ok(())
}

async fn cmd_serve(
    chain: &str,
    port: Option<u16>,
    api_key: Option<String>,
    rate_limit: Option<u64>,
    index_backend: Option<&str>,
) -> anyhow::Result<()> {
    chrononode_cli::metrics::install_prometheus_recorder();
    let pipeline = build_pipeline(chain, index_backend).await?;
    let config = load_config();
    // Precedence: CLI flag > environment variable > config.toml > default.
    let resolved_api_key = api_key
        .or_else(|| std::env::var("CHRONONODE_API_KEY").ok())
        .or_else(|| config.api.api_key.clone());
    if resolved_api_key.is_none() {
        tracing::warn!(
            "CHRONONODE_API_KEY is not set; mutating API endpoints will return 503 until configured"
        );
    }
    let port = port.or(config.api.port).unwrap_or(8080);
    let rate_limit = rate_limit
        .or(config.api.rate_limiting.requests_per_second)
        .unwrap_or(100);
    let artifact_registry_path = dirs_data_dir().join("artifact_pointers.json");
    preload_artifact_registry(&artifact_registry_path);
    let keypair = chrononode_core::OperatorKeypair::from_env().or_else(|| {
        let key_path = dirs_data_dir().join("operator_key");
        chrononode_core::OperatorKeypair::from_file(&key_path).ok()
    });

    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: resolved_api_key,
        rate_limiter: RateLimiter::new(rate_limit.max(1)),
        operator_keypair: keypair,
        artifact_registry_path: Some(artifact_registry_path),
    });
    let app = build_router(state);
    // CHRONONODE_API_HOST lets an operator behind a reverse proxy keep the API on loopback.
    // Default stays 0.0.0.0 so existing deployments behave the same.
    let host = api_bind_host(std::env::var("CHRONONODE_API_HOST").ok())?;
    let addr = std::net::SocketAddr::new(host, port).to_string();
    tracing::info!(
        "Starting ChronoNode API server on {} (chain={}, rate_limit={}/s)",
        addr,
        chain,
        rate_limit.max(1)
    );
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    tracing::info!("API server shut down gracefully");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    let terminate = async move {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut stream) = signal(SignalKind::terminate()) {
            stream.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => { tracing::info!("Received Ctrl+C, shutting down"); }
        _ = terminate => { tracing::info!("Received SIGTERM, shutting down"); }
    }
}

async fn cmd_checkpoint_create(chain: &str, from: u64, to: u64) -> anyhow::Result<()> {
    let pipeline = build_pipeline(chain, None).await?;
    let cp_config = load_config();
    let key_path = dirs_data_dir().join("operator_key");
    let builder = if let Some(keypair) = chrononode_core::OperatorKeypair::from_env() {
        CheckpointBuilder::new(cp_config).with_keypair(keypair)
    } else if key_path.exists() {
        let keypair = chrononode_core::OperatorKeypair::from_file(&key_path)?;
        CheckpointBuilder::new(cp_config).with_keypair(keypair)
    } else {
        CheckpointBuilder::new(cp_config)
    };

    tracing::info!("Building checkpoint for {} blocks {}-{}", chain, from, to);
    let mut blocks_with_pointers = Vec::new();
    for h in from..=to {
        let block = pipeline.get_block_by_height(chain, h).await?;
        let location = pipeline.index.as_ref().get_block_location(chain, h).await?;
        let pointer = chrononode_core::StoragePointer::from_string(&location.1)
            .ok_or_else(|| anyhow::anyhow!("invalid pointer at height {}", h))?;
        blocks_with_pointers.push((block, pointer));
    }

    let result = builder.build_checkpoint(&blocks_with_pointers, chain, to)?;
    pipeline
        .index
        .insert_checkpoint(
            &result.checkpoint_id,
            chain,
            result.start_height,
            result.end_height,
            &result.root_hash,
            result.signer_pubkey.as_ref(),
            result.signature.as_ref(),
        )
        .await?;

    chrononode_cli::metrics::record_checkpoint_created(chain);

    tracing::info!(
        "Created checkpoint {} ({} blocks, root: {})",
        result.checkpoint_id,
        blocks_with_pointers.len(),
        hex::encode(result.root_hash)
    );
    println!("Checkpoint ID: {}", result.checkpoint_id);
    println!("Root Hash: {}", hex::encode(result.root_hash));
    if let Some(pubkey) = result.signer_pubkey {
        println!("Signer PubKey: {}", hex::encode(pubkey));
    }
    Ok(())
}

async fn cmd_checkpoint_anchor(
    chain: &str,
    id: Option<&str>,
    height: Option<u64>,
    tx_hash_hex: Option<&str>,
) -> anyhow::Result<()> {
    let pipeline = build_pipeline(chain, None).await?;

    // Mode 1: Manual anchor (--id + --tx_hash)
    if let (Some(id), Some(tx_hash_hex)) = (id, tx_hash_hex) {
        let tx_hash_bytes: [u8; 32] = hex::decode(tx_hash_hex)
            .map_err(|_| anyhow::anyhow!("invalid tx_hash hex: must be 64 hex chars"))?
            .try_into()
            .map_err(|_| anyhow::anyhow!("tx_hash must be exactly 32 bytes (64 hex chars)"))?;

        pipeline
            .index
            .anchor_checkpoint(id, chain, &tx_hash_bytes)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to anchor checkpoint: {}", e))?;

        tracing::info!(
            "Anchored checkpoint {} to {} with tx_hash {}",
            id,
            chain,
            tx_hash_hex
        );
        println!("Checkpoint {} anchored successfully", id);
        println!("Anchor chain: {}", chain);
        println!("Anchor tx_hash: {}", tx_hash_hex);
        return Ok(());
    }

    // Mode 2/3: Upload to Arweave — resolve checkpoint by height or latest
    let (checkpoint_id, start_height, end_height, root_hash, signer_pubkey, signature) =
        if let Some(h) = height {
            // Mode 2: Anchor by specific height
            let row = pipeline
                .index
                .get_checkpoint_by_height(chain, h)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!("Checkpoint not found for chain {} at height {}", chain, h)
                })?;
            (row.0, row.2 as u64, row.3, row.4, row.5, row.6)
        } else {
            // Mode 3: Anchor latest checkpoint (timer mode)
            let latest = pipeline
                .index
                .get_latest_checkpoint(chain)
                .await?
                .ok_or_else(|| anyhow::anyhow!("No checkpoints found for chain {}", chain))?;
            (
                latest.0,
                latest.1 as u64,
                latest.2,
                latest.3,
                latest.4,
                latest.5,
            )
        };

    // Idempotency: skip if this checkpoint is already anchored
    if let Some(tx_id) = pipeline
        .index
        .get_checkpoint_anchor(chain, start_height)
        .await?
    {
        tracing::info!(
            "Checkpoint {} (height {}) already anchored to Arweave tx {}",
            checkpoint_id,
            start_height,
            tx_id
        );
        println!(
            "Checkpoint {} already anchored to Arweave (TX: {})",
            checkpoint_id, tx_id
        );
        return Ok(());
    }

    let checkpoint_json = serde_json::json!({
        "version": "chrononode-checkpoint-v1",
        "checkpoint_id": checkpoint_id,
        "chain_id": chain,
        "start_height": start_height,
        "end_height": end_height,
        "root_hash": hex::encode(&root_hash),
        "signer_pubkey": signer_pubkey.map(hex::encode),
        "signature": signature.map(hex::encode),
        "exported_at": chrono::Utc::now().to_rfc3339(),
    });
    let bytes = serde_json::to_vec(&checkpoint_json)?;

    let data_dir = data_dir_for(chain);
    let backend_config = BackendConfig::from_env(data_dir.to_str().unwrap());
    let arweave_backend = create_backend(BackendKind::Arweave, &backend_config);
    let pointer = arweave_backend.put(&bytes).await?;

    let txid = pointer
        .key
        .split_once(':')
        .map(|(_, v)| v)
        .ok_or_else(|| anyhow::anyhow!("invalid Arweave pointer returned: {}", pointer.key))?;

    pipeline
        .index
        .insert_checkpoint_anchor(chain, start_height, txid)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to store checkpoint anchor: {}", e))?;

    tracing::info!(
        "Uploaded checkpoint {} to Arweave tx {}",
        checkpoint_id,
        txid
    );
    println!(
        "Checkpoint {} anchored to Arweave successfully",
        checkpoint_id
    );
    println!("Arweave TX ID: {}", txid);
    Ok(())
}

async fn cmd_export_checkpoint(id: &str, out: Option<&str>) -> anyhow::Result<()> {
    let data_dir = dirs_data_dir();
    let kind = configured_index_kind();
    let postgres_url = std::env::var("CHRONONODE_POSTGRES_URL")
        .unwrap_or_else(|_| "postgres://localhost/chrononode".to_string());

    // Find which chain this checkpoint belongs to by scanning chains
    let chains_dir = data_dir.join("data");
    if !chains_dir.exists() {
        anyhow::bail!("No chains found in data directory");
    }

    let mut checkpoint_data = None;
    for entry in std::fs::read_dir(&chains_dir)? {
        let entry = entry?;
        if !entry.path().is_dir() {
            continue;
        }
        let _chain = entry.file_name().to_string_lossy().to_string();
        let db_path = entry.path().join("index.db");
        if !db_path.exists() {
            continue;
        }
        let index = open_index(kind, &db_path, &postgres_url).await?;
        if let Some(row) = index.get_checkpoint(id).await? {
            let (cp_id, chain_id, start_height, end_height, root_hash, signer_pubkey, signature) =
                row;
            checkpoint_data = Some((
                cp_id,
                chain_id,
                start_height,
                end_height,
                root_hash,
                signer_pubkey,
                signature,
            ));
            break;
        }
    }

    let (cp_id, chain_id, start_height, end_height, root_hash, signer_pubkey, signature) =
        checkpoint_data.ok_or_else(|| anyhow::anyhow!("Checkpoint '{}' not found", id))?;

    let export = serde_json::json!({
        "version": "chrononode-checkpoint-v1",
        "checkpoint_id": cp_id,
        "chain_id": chain_id,
        "start_height": start_height,
        "end_height": end_height,
        "root_hash": hex::encode(&root_hash),
        "signer_pubkey": signer_pubkey.map(hex::encode),
        "signature": signature.map(hex::encode),
        "exported_at": chrono::Utc::now().to_rfc3339(),
    });

    let json = serde_json::to_string_pretty(&export)?;
    match out {
        Some(path) => {
            std::fs::write(path, &json)?;
            tracing::info!("Exported checkpoint {} to {}", id, path);
        }
        None => println!("{}", json),
    }
    Ok(())
}

// ── Address Evidence Commands ─────────────────────────────────────────────

struct EvAdapter {
    inner: Box<dyn AddressEvidenceAdapter>,
}

impl EvAdapter {
    fn for_chain(chain: &str, api_url: &str, api_token: Option<&str>) -> anyhow::Result<Self> {
        match chain.to_lowercase().as_str() {
            "bitcoin" | "btc" => {
                let adapter = chrononode_adapter_bitcoin_light::BitcoinLightAdapter::new(api_url);
                Ok(Self {
                    inner: Box::new(adapter),
                })
            }
            "dogecoin" | "doge" => {
                let adapter = chrononode_adapter_doge::DogeAdapter::new_with_options(
                    vec![api_url.to_string()],
                    api_token.map(|s| s.to_string()),
                );
                Ok(Self {
                    inner: Box::new(adapter),
                })
            }
            other => anyhow::bail!(
                "unsupported chain for address evidence: {} (use bitcoin or dogecoin)",
                other
            ),
        }
    }

    /// Archive-backed evidence for chains without a provider API
    /// (luckylode, baals) — served from the local index.
    fn archive(chain: &str, index: Arc<dyn chrononode_cli::index::IndexBackend>) -> Self {
        Self {
            inner: Box::new(
                chrononode_cli::archive_evidence::ArchiveAddressEvidence::new(chain, index),
            ),
        }
    }
}

/// Provider-backed for bitcoin/dogecoin; archive-backed for everything
/// else that ChronoNode indexes (luckylode, baals).
async fn ev_adapter_for(chain: &str) -> anyhow::Result<EvAdapter> {
    match chain.to_lowercase().as_str() {
        "bitcoin" | "btc" | "dogecoin" | "doge" => {
            let api_url = ev_default_api(chain);
            EvAdapter::for_chain(chain, &api_url, None)
        }
        _ => {
            let db_path = index_path_for(chain);
            let postgres_url = std::env::var("CHRONONODE_POSTGRES_URL")
                .unwrap_or_else(|_| "postgres://localhost/chrononode".to_string());
            let index = open_index(configured_index_kind(), &db_path, &postgres_url).await?;
            Ok(EvAdapter::archive(chain, Arc::from(index)))
        }
    }
}

async fn cmd_ev_summary(chain: &str, address: &str) -> anyhow::Result<()> {
    let adapter = ev_adapter_for(chain).await?;
    let summary = adapter
        .inner
        .get_address_summary(address)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e))?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

async fn cmd_ev_txs(chain: &str, address: &str, limit: usize) -> anyhow::Result<()> {
    let adapter = ev_adapter_for(chain).await?;
    let txs = adapter
        .inner
        .get_address_txs(address, limit)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e))?;
    println!("{}", serde_json::to_string_pretty(&txs)?);
    Ok(())
}

async fn cmd_ev_activity(chain: &str, address: &str) -> anyhow::Result<()> {
    let adapter = ev_adapter_for(chain).await?;
    let activity = adapter
        .inner
        .get_last_activity(address)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e))?;
    println!("{}", serde_json::to_string_pretty(&activity)?);
    Ok(())
}

async fn cmd_ev_transfer(
    chain: &str,
    txid: &str,
    expected_to: &str,
    api_url: &str,
    api_token: Option<&str>,
) -> anyhow::Result<()> {
    let adapter = match chain.to_lowercase().as_str() {
        "bitcoin" | "btc" | "dogecoin" | "doge" => EvAdapter::for_chain(chain, api_url, api_token)?,
        _ => ev_adapter_for(chain).await?,
    };
    let evidence = adapter
        .inner
        .verify_transfer_tx(txid, expected_to)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e))?;
    println!("{}", serde_json::to_string_pretty(&evidence)?);
    Ok(())
}

fn ev_default_api(chain: &str) -> String {
    match chain.to_lowercase().as_str() {
        "bitcoin" | "btc" => "https://blockstream.info/api".to_string(),
        "dogecoin" | "doge" => "https://api.blockcypher.com/v1/doge/main".to_string(),
        _ => "".to_string(),
    }
}

async fn cmd_merge_verify(
    parent_chain: &str,
    height: u64,
    child_chain: &str,
) -> anyhow::Result<()> {
    let pipeline = build_pipeline(parent_chain, None).await?;
    let block = pipeline.get_block_by_height(parent_chain, height).await?;
    let mut commitment: Option<(Vec<u8>, Vec<u8>, u32)> = None;
    // Try to extract from first tx coinbase.
    if let Some(tx0) = block.transactions.first() {
        // coinbase scriptSig is stored in tx extra_data under "vin"
        if let Ok(extra) = serde_json::from_slice::<serde_json::Value>(&tx0.extra_data) {
            if let Some(vin) = extra.get("vin").and_then(|v| v.as_array()) {
                if let Some(cb) = vin
                    .first()
                    .and_then(|v| v.get("coinbase"))
                    .and_then(|v| v.as_str())
                {
                    commitment =
                        chrononode_adapter_bitcoin::BitcoinAdapter::parse_coinbase_commitment(cb);
                    // Fall back to luckylode parser for non-bitcoin parents.
                    if commitment.is_none() {
                        commitment = chrononode_adapter_luckylode::LuckyLodeAdapter::parse_coinbase_commitment(cb);
                    }
                }
            }
        }
    }
    // Also check block extra_data (luckylode stores auxpow_commitment there).
    if commitment.is_none() {
        if let Ok(extra) = serde_json::from_slice::<serde_json::Value>(&block.extra_data) {
            if let Some(c) = extra.get("auxpow_commitment") {
                let chain_id = c.get("chain_id").and_then(|v| v.as_str()).unwrap_or("");
                let aux_root = c.get("aux_root").and_then(|v| v.as_str()).unwrap_or("");
                let tree_size = c.get("tree_size").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let ci = hex::decode(chain_id).unwrap_or_default();
                let ar = hex::decode(aux_root).unwrap_or_default();
                if !ci.is_empty() && !ar.is_empty() {
                    commitment = Some((ci, ar, tree_size));
                }
            }
        }
    }
    match commitment {
        Some((chain_id, aux_root, tree_size)) => {
            println!("Merge commitment found:");
            println!("  parent_chain: {}", parent_chain);
            println!("  height: {}", height);
            println!("  child_chain: {}", child_chain);
            println!("  commitment chain_id: {}", hex::encode(&chain_id));
            println!("  aux_root: {}", hex::encode(&aux_root));
            println!("  tree_size: {}", tree_size);
            // Record in index, then verify linkage with the real adapter
            // instead of leaving the row at `parsed` forever.
            let index = open_index_for_chain(parent_chain).await?;
            // Reuse a previously recorded child height/hash for this parent
            // block when present (upsert key is child+height+parent).
            let mut child_height: u64 = 0;
            let mut child_hash_hex = block.block_hash_hex();
            if let Ok(rows) = index.get_merge_links_by_parent(parent_chain, height).await {
                if let Some(row) = rows.iter().find(|r| r.0 == child_chain) {
                    child_height = row.1.max(0) as u64;
                    child_hash_hex = row.2.clone();
                }
            }
            let child_hash = hex::decode(child_hash_hex.trim_start_matches("0x"))
                .unwrap_or_else(|_| block.block_hash.clone());
            let mut info = AuxPowInfo {
                child_chain_id: child_chain.to_string(),
                child_height,
                child_block_hash: child_hash,
                parent_chain_id: parent_chain.to_string(),
                parent_block_hash: block.block_hash.clone(),
                parent_height: Some(height),
                commitment_root: aux_root.clone(),
                tree_size: tree_size as u64,
                branch: Vec::new(),
                proof_type: "auxpow".to_string(),
                // The parent block was just fetched from the chain by height,
                // so it is present on-chain — real evidence, not assumed.
                parent_on_chain: true,
                status: MergeStatus::Parsed,
                zk_proof: None,
                public_inputs: None,
            };
            // verify_linkage: well-formedness of the parsed evidence.
            // verify_against_block: commitment equality + parent-hash match
            // against the real child block when it is archived locally.
            let mut verified = false;
            if child_chain == TRELLIS_CHILD_CHAIN {
                let adapter = TrellisMergeAdapter::new(parent_chain);
                let linkage_ok = adapter.verify_linkage(&info).await.unwrap_or(false);
                let mut against_ok = false;
                let against_detail: String;
                if child_height > 0 {
                    match pipeline
                        .get_block_by_height(child_chain, child_height)
                        .await
                    {
                        Ok(child_block) => {
                            against_ok = adapter
                                .verify_against_block(&child_block, &info)
                                .unwrap_or(false);
                            against_detail = format!(
                                "child {}@{} {}",
                                child_chain,
                                child_height,
                                if against_ok { "matches" } else { "MISMATCH" }
                            );
                        }
                        Err(e) => {
                            against_detail = format!(
                                "child {}@{} not archived ({})",
                                child_chain, child_height, e
                            );
                        }
                    }
                } else if let Ok(Some((_, embedded_root, _))) =
                    TrellisMergeAdapter::parse_commitment_extra_data(&block)
                {
                    // No child height recorded yet: at least require the
                    // parent block's embedded auxpow_commitment to agree with
                    // the coinbase-parsed root (commitment-equality half).
                    against_ok = embedded_root == aux_root;
                    against_detail = format!(
                        "parent-embedded commitment {}",
                        if against_ok { "matches" } else { "MISMATCH" }
                    );
                } else {
                    against_detail = "child block unavailable".to_string();
                }
                verified = linkage_ok && against_ok;
                println!(
                    "  linkage: {} ({})",
                    if linkage_ok { "ok" } else { "FAILED" },
                    against_detail
                );
            } else {
                println!(
                    "  linkage: skipped (no MergeAdapter for child chain '{}')",
                    child_chain
                );
            }
            let status = if verified {
                MergeStatus::Linked
            } else if child_chain == TRELLIS_CHILD_CHAIN {
                MergeStatus::Anomaly
            } else {
                MergeStatus::Parsed
            };
            info.status = status;
            let _ = index
                .insert_merge_link(
                    child_chain,
                    child_height,
                    &hex::encode(&info.child_block_hash),
                    parent_chain,
                    Some(height),
                    &block.block_hash_hex(),
                    &hex::encode(&aux_root),
                    tree_size as u64,
                    "[]",
                    "auxpow",
                    true,
                    status.as_str(),
                )
                .await;
            println!("  status: {}", status.as_str());
            Ok(())
        }
        None => {
            anyhow::bail!(
                "No AuxPoW commitment found in block {} on {}",
                height,
                parent_chain
            )
        }
    }
}

async fn cmd_merge_links(
    parent_chain: Option<&str>,
    child_chain: Option<&str>,
    limit: u64,
) -> anyhow::Result<()> {
    // Use a default data dir index; pick first available chain index file.
    let idx_path = std::path::PathBuf::from("./index.db");
    if !idx_path.exists() {
        println!("No index.db found in current directory.");
        return Ok(());
    }
    let index = chrononode_cli::index::sqlite::SqliteIndex::open(&idx_path).await?;
    let rows = index.list_merge_links(limit, 0).await?;
    for r in rows {
        if let (Some(pc), Some(cc)) = (parent_chain, child_chain) {
            if r.3 != pc || r.0 != cc {
                continue;
            }
        } else if let Some(pc) = parent_chain {
            if r.3 != pc {
                continue;
            }
        } else if let Some(cc) = child_chain {
            if r.0 != cc {
                continue;
            }
        }
        println!(
            "child={}@{} parent={}@{:?} status={} parent_on_chain={}",
            r.0, r.1, r.3, r.4, r.11, r.10
        );
    }
    Ok(())
}

async fn open_index_for_chain(
    chain: &str,
) -> anyhow::Result<chrononode_cli::index::sqlite::SqliteIndex> {
    let path = chrononode_cli::settings::index_path_for(chain);
    // Ensure parent dir exists.
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    Ok(chrononode_cli::index::sqlite::SqliteIndex::open(&path).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::sleep;

    struct TestReloadAdapter {
        display_name: String,
    }

    #[async_trait::async_trait]
    impl chrononode_core::ChainAdapter for TestReloadAdapter {
        fn chain_id(&self) -> &str {
            "reload_test"
        }
        fn display_name(&self) -> &str {
            &self.display_name
        }
        fn block_model(&self) -> chrononode_core::BlockModel {
            chrononode_core::BlockModel::EventLedger
        }
        async fn latest_height(&self) -> chrononode_core::Result<u64> {
            Ok(0)
        }
        async fn fetch_block(
            &self,
            _h: u64,
        ) -> chrononode_core::Result<chrononode_core::ChronoBlock> {
            Err(chrononode_core::CoreError::NotFound("test".to_string()))
        }
        async fn fetch_block_by_hash(
            &self,
            _hash: &[u8],
        ) -> chrononode_core::Result<chrononode_core::ChronoBlock> {
            Err(chrononode_core::CoreError::NotFound("test".to_string()))
        }
    }

    #[tokio::test]
    async fn test_adapter_config_hot_reload() {
        // 1. Create a unique test adapter registration
        chrononode_adapter_sdk::registry::register("reload_test", "Reload Test", |config| {
            let display_name = config
                .get("display_name")
                .and_then(|v| v.as_str())
                .unwrap_or("Default Display")
                .to_string();
            Ok(Arc::new(TestReloadAdapter { display_name }))
        });

        // 2. Set up temp data directory
        let temp = tempfile::tempdir().unwrap();
        let canonical_temp = std::fs::canonicalize(temp.path()).unwrap();
        std::env::set_var("CHRONONODE_DATA_DIR", &canonical_temp);

        // 3. Create initial config.toml
        let config_path = canonical_temp.join("config.toml");
        let initial_toml = r#"
[adapters.reload_test]
display_name = "Initial Version"
"#;
        std::fs::write(&config_path, initial_toml).unwrap();

        // 4. Create pipeline
        let initial_config = load_adapter_config("reload_test");
        let adapter = registry::create("reload_test", initial_config).unwrap();
        let storage = create_backend(
            BackendKind::LocalFs,
            &BackendConfig::from_env(canonical_temp.to_str().unwrap()),
        );
        let db_path = canonical_temp.join("index.db");
        let index = open_index(IndexKind::Sqlite, &db_path, "").await.unwrap();

        let pipeline = Arc::new(ArchivePipeline::new(adapter, storage, index));

        // Check initial display name
        assert_eq!(
            pipeline.get_adapter().await.display_name(),
            "Initial Version"
        );

        // 5. Start config watcher
        start_config_watcher("reload_test", Arc::clone(&pipeline));

        // Wait a brief moment to ensure watcher is registered
        sleep(Duration::from_millis(200)).await;

        // 6. Modify config.toml
        let updated_toml = r#"
[adapters.reload_test]
display_name = "Reloaded Version"
"#;
        std::fs::write(&config_path, updated_toml).unwrap();

        // 7. Wait and assert
        // Give the notify watcher & debounce logic time to trigger and swap the adapter
        let mut reloaded = false;
        for _ in 0..40 {
            sleep(Duration::from_millis(100)).await;
            if pipeline.get_adapter().await.display_name() == "Reloaded Version" {
                reloaded = true;
                break;
            }
        }

        assert!(reloaded, "Adapter config was not reloaded successfully");
    }

    #[tokio::test]
    async fn test_dormancy_scan_to_attestation_integration() {
        let (index, _dir) = {
            let dir = tempfile::tempdir().unwrap();
            let db_path = dir.path().join("test.db");
            let index = open_index(IndexKind::Sqlite, &db_path, "").await.unwrap();
            (index, dir)
        };

        let chain = "bitcoin";
        let address = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa";

        index
            .add_watched_address(chain, address, 100_000, Some("satoshi"), None)
            .await
            .unwrap();

        index
            .record_activity(
                chain,
                address,
                500_000,
                "abcdef1234567890abcdef1234567890abcdef1234567890abcdef1234567890",
            )
            .await
            .unwrap();

        let key_dir = tempfile::tempdir().unwrap();
        let key_path = key_dir.path().join("baals.key");
        let keypair = chrononode_core::OperatorKeypair::generate();
        let seed = keypair.signing_key_bytes();
        std::fs::write(&key_path, seed).unwrap();

        let mut mock_server = mockito::Server::new_async().await;
        let mock = mock_server
            .mock("POST", "/api/v1/oracle/attest")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"status":"ok","attestation":{"baals_signature":"integration_tx_abc"}}"#)
            .expect_at_least(1)
            .create_async()
            .await;

        let mut config = CoreConfig::default();
        config.attestation.baals_api_url = Some(mock_server.url());
        config.attestation.baals_key_path = Some(key_path.to_string_lossy().to_string());
        config.attestation.auto_submit = true;

        let submitter = BaalsSubmitter::new(&config);
        assert!(submitter.is_configured());

        let current_height = 800_000u64;
        let threshold = config.dormancy.threshold_for(chain);

        let watched = index.list_watched_addresses(chain).await.unwrap();
        assert_eq!(watched.len(), 1);

        let mut dormant_count = 0u64;

        for (addr, _added_at, _label, _evm_wallet) in &watched {
            let last_seen = index.get_last_seen(chain, addr).await.unwrap();
            let is_currently_dormant = index
                .get_dormancy_status(chain, addr)
                .await
                .unwrap()
                .is_some();

            match last_seen {
                Some((last_height, _)) => {
                    let blocks_since = current_height.saturating_sub(last_height);
                    assert!(
                        blocks_since >= threshold,
                        "expected address to be dormant at this height"
                    );

                    index
                        .set_dormant(chain, addr, last_height, threshold, current_height)
                        .await
                        .unwrap();
                    dormant_count += 1;

                    let newly_dormant = !is_currently_dormant;
                    assert!(newly_dormant);

                    if newly_dormant && config.attestation.auto_submit && submitter.is_configured()
                    {
                        let proof = DormancyProof {
                            version: "chrononode:dormancy:v1".to_string(),
                            chain_id: chain.to_string(),
                            address: addr.clone(),
                            dormant_since_block: last_height,
                            current_block: current_height,
                            threshold_blocks: threshold,
                            signer_pubkey: None,
                            signature: None,
                            evm_wallet: None,
                            claim_type: 5,
                            proof_type: "ed25519".to_string(),
                            zk_proof: None,
                            zk_proof_bincode: None,
                            public_inputs: None,
                            confidence_tier: 2,

                            zk_proof_version: 0,
                            checkpoint: None,
                            checkpoint_signature: None,
                            source_address_hash: None,
                            proof_hash_v2: None,
                            activity_proof: None,
                        };
                        let result = submitter
                            .submit_dormancy_proof(&proof, index.as_ref())
                            .await
                            .unwrap();
                        assert!(result.is_some(), "attestation should have been submitted");
                    }
                }
                None => {
                    panic!("expected to find last_seen for watched address");
                }
            }
        }

        assert_eq!(dormant_count, 1);

        let dormant = index.list_dormant_addresses(chain).await.unwrap();
        assert_eq!(dormant.len(), 1);
        assert_eq!(dormant[0].0, address);

        let attestations = index.list_attestations(chain).await.unwrap();
        assert_eq!(attestations.len(), 1);
        assert_eq!(attestations[0].0, address);
        assert_eq!(attestations[0].2, Some("integration_tx_abc".to_string()));

        mock.assert_async().await;
    }

    #[test]
    fn check_watchable_refuses_luckylode_identities_only() {
        let mut payload = vec![102u8];
        payload.extend_from_slice(&[0x22u8; 20]);
        let identity = bs58::encode(payload).with_check().into_string();
        assert!(check_watchable("luckylode", &identity).is_err());
        assert!(check_watchable("LuckyLode", "alice@").is_err());

        let mut payload = vec![48u8];
        payload.extend_from_slice(&[0x22u8; 20]);
        let l_addr = bs58::encode(payload).with_check().into_string();
        assert!(check_watchable("luckylode", &l_addr).is_ok());

        // Other chains are not checked here.
        assert!(check_watchable("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa").is_ok());
    }
}

/// Resolve the API bind host from `CHRONONODE_API_HOST`: unset or empty means `0.0.0.0`; anything
/// else must be an IP address, so a typo fails at startup instead of binding somewhere else.
fn api_bind_host(value: Option<String>) -> anyhow::Result<std::net::IpAddr> {
    match value.as_deref().map(str::trim) {
        None | Some("") => Ok(std::net::IpAddr::from([0, 0, 0, 0])),
        Some(v) => v
            .parse()
            .map_err(|_| anyhow::anyhow!("CHRONONODE_API_HOST must be an IP address, got {v:?}")),
    }
}

#[cfg(test)]
mod api_bind_host_tests {
    use super::api_bind_host;

    #[test]
    fn defaults_to_all_interfaces() {
        assert_eq!(api_bind_host(None).unwrap().to_string(), "0.0.0.0");
        assert_eq!(
            api_bind_host(Some(" ".into())).unwrap().to_string(),
            "0.0.0.0"
        );
    }

    #[test]
    fn accepts_loopback() {
        assert_eq!(
            api_bind_host(Some("127.0.0.1".into())).unwrap().to_string(),
            "127.0.0.1"
        );
        assert_eq!(
            api_bind_host(Some("::1".into())).unwrap().to_string(),
            "::1"
        );
    }

    #[test]
    fn rejects_hostnames() {
        assert!(api_bind_host(Some("localhost".into())).is_err());
    }
}
