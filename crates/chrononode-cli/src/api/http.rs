use axum::body::{Body, Bytes};
use axum::{
    extract::{Path, Query, State},
    http::header::CONTENT_TYPE,
    http::StatusCode,
    middleware,
    response::{IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};
use futures::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use utoipa::{OpenApi, ToSchema};
use utoipa_swagger_ui::SwaggerUi;

use crate::archive::pipeline::ArchivePipeline;
use crate::metrics::ApiMetrics;

#[derive(Clone)]
pub struct ApiState {
    pub pipeline: Option<Arc<ArchivePipeline>>,
    pub metrics: ApiMetrics,
    pub api_key: Option<String>,
    pub rate_limiter: RateLimiter,
    pub operator_keypair: Option<chrononode_core::OperatorKeypair>,
    pub artifact_registry_path: Option<std::path::PathBuf>,
}

const MAX_CHECKPOINT_RANGE: u64 = 1000;

/// Whether this server may serve mock SP1 proofs. Requires BOTH explicit
/// server-side opt-ins: `[zkvm] use_mock_verifier = true` in config AND the
/// `CHRONONODE_ALLOW_MOCK_SP1=1` environment variable. A bare `?mock=true`
/// query parameter is never enough on its own, and requests without an
/// explicit `mock` parameter never default to mock — so production builds
/// (which lack both flags) always run the real prover/verifier.
fn mock_sp1_allowed(config: &chrononode_core::CoreConfig) -> bool {
    config.zkvm.use_mock_verifier && std::env::var("CHRONONODE_ALLOW_MOCK_SP1").is_ok()
}

#[derive(Clone)]
pub struct RateLimiter {
    pub max_per_second: u64,
    baseline: Instant,
    state: Arc<std::sync::atomic::AtomicU64>,
}

impl RateLimiter {
    const TOKENS_MASK: u64 = 0xFF_FFFF; // 24 bits
    const TIME_MASK: u64 = 0xFF_FFFF_FFFF; // 40 bits (milliseconds since baseline)

    pub fn new(max_per_second: u64) -> Self {
        // Keep within the 24-bit token field.
        let max_per_second = max_per_second.clamp(1, Self::TOKENS_MASK);
        Self {
            max_per_second,
            baseline: Instant::now(),
            state: Arc::new(std::sync::atomic::AtomicU64::new(max_per_second)),
        }
    }

    pub fn allow(&self) -> bool {
        let now_ms = self.baseline.elapsed().as_millis() as u64 & Self::TIME_MASK;
        self.allow_at_ms(now_ms)
    }

    fn allow_at_ms(&self, now_ms: u64) -> bool {
        let mut current = self.state.load(std::sync::atomic::Ordering::Acquire);
        loop {
            let last_refill_ms = current >> 24;
            let current_tokens = current & Self::TOKENS_MASK;

            let elapsed_ms = if now_ms >= last_refill_ms {
                now_ms - last_refill_ms
            } else {
                ((Self::TIME_MASK + 1) - last_refill_ms) + now_ms
            };

            let refilled_tokens = (self.max_per_second * elapsed_ms) / 1000;
            let new_tokens = current_tokens.saturating_add(refilled_tokens);

            let (next_tokens, next_refill_ms) = if new_tokens >= self.max_per_second {
                (self.max_per_second, now_ms & Self::TIME_MASK)
            } else {
                let time_consumed_ms = (refilled_tokens * 1000) / self.max_per_second;
                (
                    new_tokens,
                    last_refill_ms.wrapping_add(time_consumed_ms) & Self::TIME_MASK,
                )
            };

            if next_tokens == 0 {
                return false;
            }

            let final_tokens = next_tokens - 1;
            let next = (next_refill_ms << 24) | final_tokens;

            match self.state.compare_exchange_weak(
                current,
                next,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }
}

type ApiResult<T> = std::result::Result<Json<T>, (StatusCode, String)>;

static ARTIFACT_POINTER_INDEX: std::sync::OnceLock<tokio::sync::RwLock<HashMap<String, String>>> =
    std::sync::OnceLock::new();

fn artifact_pointer_index() -> &'static tokio::sync::RwLock<HashMap<String, String>> {
    ARTIFACT_POINTER_INDEX.get_or_init(|| tokio::sync::RwLock::new(HashMap::new()))
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

fn load_artifact_registry(path: &std::path::Path) -> HashMap<String, String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn persist_artifact_registry(
    path: &std::path::Path,
    content_hash: &str,
    pointer: &str,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut registry = load_artifact_registry(path);
    registry.insert(content_hash.to_string(), pointer.to_string());
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&registry).unwrap())?;
    std::fs::rename(tmp, path)
}

pub fn preload_artifact_registry(path: &std::path::Path) {
    let registry = load_artifact_registry(path);
    if registry.is_empty() {
        return;
    }
    let index = artifact_pointer_index();
    if let Ok(mut lock) = index.try_write() {
        lock.extend(registry);
    }
}

fn is_allowed_evidence_api_url(chain_id: &str, api_url: &str) -> bool {
    let default = default_ev_api(chain_id);
    if api_url == default {
        return true;
    }
    api_url.starts_with("http://127.0.0.1")
        || api_url.starts_with("http://localhost")
        || api_url.starts_with("https://127.0.0.1")
        || api_url.starts_with("https://localhost")
}

#[derive(Serialize, ToSchema)]
pub struct HealthResponse {
    pub status: String,
    pub uptime_seconds: u64,
}

#[derive(Serialize, Clone, ToSchema)]
pub struct ChainInfo {
    pub chain_id: String,
    pub display_name: String,
}

#[derive(Serialize, Clone, ToSchema)]
pub struct BlockResponse {
    pub chain_id: String,
    pub height: u64,
    pub block_hash: String,
    pub timestamp: u64,
    pub tx_count: usize,
    pub event_count: usize,
}

#[derive(Deserialize, ToSchema)]
pub struct RangeQuery {
    pub from: u64,
    pub to: u64,
    pub format: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct VerifyRequest {
    pub proof_json: serde_json::Value,
}

#[derive(Serialize, ToSchema)]
pub struct VerifyResponse {
    pub valid: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct VerifySp1Request {
    pub proof_hex: String,
    pub public_inputs_hex: String,
    pub mock: Option<bool>,
}

#[derive(Serialize, ToSchema)]
pub struct ArtifactSubmitResponse {
    pub storage_pointer: String,
    pub content_hash: String,
    pub checkpoint_id: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ArtifactLookupResponse {
    pub storage_pointer: String,
    pub content_hash: String,
    pub checkpoint_id: Option<String>,
}

async fn health(State(state): State<Arc<ApiState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        uptime_seconds: state.metrics.start_time.elapsed().as_secs(),
    })
}

async fn list_chains(
    State(state): State<Arc<ApiState>>,
    Query(limit_query): Query<LimitQuery>,
) -> ApiResult<Vec<ChainInfo>> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let page = limit_query.page.unwrap_or(1).max(1);
    let per_page = limit_query
        .per_page
        .or(limit_query.limit)
        .unwrap_or(20)
        .min(100);
    let offset = (page - 1) * per_page;

    let rows = pipeline
        .index
        .get_chain_list(per_page, offset)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let chains = rows
        .into_iter()
        .map(|(chain_id, display_name)| ChainInfo {
            chain_id,
            display_name,
        })
        .collect();
    Ok(Json(chains))
}

async fn get_block(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, height)): Path<(String, u64)>,
) -> ApiResult<BlockResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let block = pipeline
        .get_block_by_height(&chain_id, height)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    state.metrics.increment_blocks_served(&chain_id);
    Ok(Json(BlockResponse {
        chain_id: block.chain_id.clone(),
        height: block.height,
        block_hash: block.block_hash_hex(),
        timestamp: block.timestamp,
        tx_count: block.transactions.len(),
        event_count: block.events.len(),
    }))
}

async fn get_block_range(
    State(state): State<Arc<ApiState>>,
    Path(chain_id): Path<String>,
    Query(range): Query<RangeQuery>,
) -> Response {
    state.metrics.increment_requests();
    if range.to < range.from {
        return (
            StatusCode::BAD_REQUEST,
            "`to` must be greater than or equal to `from`",
        )
            .into_response();
    }
    if (range.to - range.from) >= 1_000 {
        return (
            StatusCode::BAD_REQUEST,
            "range too large; max 1000 blocks per request",
        )
            .into_response();
    }
    let pipeline = match state.pipeline.as_ref() {
        Some(p) => p.clone(),
        None => {
            return (StatusCode::SERVICE_UNAVAILABLE, "pipeline not initialized").into_response();
        }
    };
    let chain_id_clone = chain_id.clone();

    if range.format.as_deref() == Some("ndjson") {
        let stream = stream::iter(range.from..=range.to)
            .then(move |h| {
                let pipeline = pipeline.clone();
                let chain_id = chain_id_clone.clone();
                async move {
                    match pipeline.get_block_by_height(&chain_id, h).await {
                        Ok(b) => {
                            let resp = BlockResponse {
                                chain_id: b.chain_id.clone(),
                                height: b.height,
                                block_hash: b.block_hash_hex(),
                                timestamp: b.timestamp,
                                tx_count: b.transactions.len(),
                                event_count: b.events.len(),
                            };
                            match serde_json::to_string(&resp) {
                                Ok(json) => Ok(format!("{}\n", json)),
                                Err(e) => Err(format!("serialization error: {}\n", e)),
                            }
                        }
                        Err(_) => Err("not found".to_string()),
                    }
                }
            })
            .filter_map(|result| async move { result.ok() });

        Response::new(Body::from_stream(stream.map(|line| {
            Ok::<Bytes, std::convert::Infallible>(Bytes::from(line.into_bytes()))
        })))
    } else {
        let mut blocks = Vec::new();
        for h in range.from..=range.to {
            match pipeline.get_block_by_height(&chain_id, h).await {
                Ok(b) => {
                    state.metrics.increment_blocks_served(&chain_id);
                    blocks.push(BlockResponse {
                        chain_id: b.chain_id.clone(),
                        height: b.height,
                        block_hash: b.block_hash_hex(),
                        timestamp: b.timestamp,
                        tx_count: b.transactions.len(),
                        event_count: b.events.len(),
                    });
                }
                Err(_) => break,
            }
        }
        Json(blocks).into_response()
    }
}

async fn verify_proof_endpoint(
    State(state): State<Arc<ApiState>>,
    Json(req): Json<VerifyRequest>,
) -> Json<VerifyResponse> {
    state.metrics.increment_requests();
    let proof_json = serde_json::from_value(req.proof_json);
    let valid = proof_json
        .as_ref()
        .ok()
        .map(crate::verification::verify_proof_json)
        .unwrap_or(false);
    state.metrics.increment_proofs_verified(valid);
    Json(VerifyResponse { valid })
}

async fn verify_sp1_proof_endpoint(
    State(state): State<Arc<ApiState>>,
    Json(req): Json<VerifySp1Request>,
) -> ApiResult<VerifyResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;

    let mock_requested = req.mock.unwrap_or(false);
    let mock = mock_requested && mock_sp1_allowed(&pipeline.config);
    if mock {
        tracing::warn!("serving MOCK SP1 verification (explicit server opt-in; not a real proof)");
    }
    if mock && state.api_key.is_none() {
        return Err((
            StatusCode::FORBIDDEN,
            "mock SP1 verification requires API authentication".to_string(),
        ));
    }
    let valid = if mock {
        chrononode_core::zkvm::verify_sp1_proof(&[], &req.proof_hex, &req.public_inputs_hex, true)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    } else if mock_requested {
        return Err((
            StatusCode::BAD_REQUEST,
            "mock SP1 verification is disabled on this server (requires [zkvm] use_mock_verifier=true and CHRONONODE_ALLOW_MOCK_SP1=1)".to_string(),
        ));
    } else {
        let elf =
            crate::settings::resolve_sp1_elf_bytes_with(pipeline.config.zkvm.sp1_elf_path.clone())
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
        chrononode_core::zkvm::verify_sp1_proof(&elf, &req.proof_hex, &req.public_inputs_hex, false)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    };

    state.metrics.increment_proofs_verified(valid);
    Ok(Json(VerifyResponse { valid }))
}

fn parse_content_hash(content_hash: &str) -> Option<&str> {
    let hash_hex = content_hash.strip_prefix("sha256:")?;
    if hash_hex.len() == 64 && hash_hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(hash_hex)
    } else {
        None
    }
}

async fn resolve_artifact_pointer(
    state: &ApiState,
    content_hash: &str,
) -> std::result::Result<chrononode_core::StoragePointer, (StatusCode, String)> {
    let hash_hex = parse_content_hash(content_hash).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            "invalid content hash; expected sha256:<64-hex>".to_string(),
        )
    })?;

    if let Some(pointer_str) = artifact_pointer_index()
        .read()
        .await
        .get(content_hash)
        .cloned()
    {
        if let Some(pointer) = chrononode_core::StoragePointer::from_string(&pointer_str) {
            return Ok(pointer);
        }
    }

    // Recovery path for local_fs-like deterministic pointers.
    let local_fs_pointer = chrononode_core::StoragePointer::new("local_fs", hash_hex.to_string());
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    if pipeline.storage.get(&local_fs_pointer).await.is_ok() {
        let pointer_str = local_fs_pointer.to_string();
        artifact_pointer_index()
            .write()
            .await
            .insert(content_hash.to_string(), pointer_str);
        return Ok(local_fs_pointer);
    }

    Err((StatusCode::NOT_FOUND, "artifact not found".to_string()))
}

async fn submit_artifact(
    State(state): State<Arc<ApiState>>,
    body: Bytes,
) -> ApiResult<ArtifactSubmitResponse> {
    state.metrics.increment_requests();
    if body.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "empty artifact body".to_string()));
    }
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;

    let hash_hex = hex::encode(Sha256::digest(&body));
    let content_hash = format!("sha256:{}", hash_hex);

    let pointer = pipeline
        .storage
        .put(&body)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    pipeline
        .storage
        .pin(&pointer)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let pointer_str = pointer.to_string();
    artifact_pointer_index()
        .write()
        .await
        .insert(content_hash.clone(), pointer_str.clone());
    if let Some(path) = &state.artifact_registry_path {
        if let Err(e) = persist_artifact_registry(path, &content_hash, &pointer_str) {
            tracing::warn!("Failed to persist artifact registry: {}", e);
        }
    }

    Ok(Json(ArtifactSubmitResponse {
        storage_pointer: pointer_str,
        content_hash,
        checkpoint_id: None,
    }))
}

async fn get_artifact_metadata(
    State(state): State<Arc<ApiState>>,
    Path(content_hash): Path<String>,
) -> ApiResult<ArtifactLookupResponse> {
    state.metrics.increment_requests();
    let pointer = resolve_artifact_pointer(&state, &content_hash).await?;
    Ok(Json(ArtifactLookupResponse {
        storage_pointer: pointer.to_string(),
        content_hash,
        checkpoint_id: None,
    }))
}

async fn get_artifact_bytes(
    State(state): State<Arc<ApiState>>,
    Path(content_hash): Path<String>,
) -> Result<Response, (StatusCode, String)> {
    state.metrics.increment_requests();
    let pointer = resolve_artifact_pointer(&state, &content_hash).await?;
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;

    let bytes = pipeline
        .storage
        .get(&pointer)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let response = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(bytes))
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(response)
}

async fn metrics_prometheus() -> String {
    crate::metrics::render_metrics()
}

#[derive(Serialize, ToSchema)]
pub struct ProofResponse {
    #[schema(value_type = Object)]
    pub proof: serde_json::Value,
}

#[derive(Serialize, ToSchema)]
pub struct CheckpointResponse {
    pub checkpoint_id: String,
    pub chain_id: String,
    pub start_height: i64,
    pub end_height: i64,
    pub root_hash: String,
    pub signer_pubkey: Option<String>,
    pub signature: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct CheckpointAnchorResponse {
    pub chain_id: String,
    pub height: u64,
    pub arweave_tx_id: String,
}

#[derive(Deserialize, ToSchema)]
pub struct LimitQuery {
    pub limit: Option<u64>,
    pub page: Option<u64>,
    pub per_page: Option<u64>,
}

async fn get_block_by_hash(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, block_hash)): Path<(String, String)>,
) -> ApiResult<BlockResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let block = pipeline
        .get_block_by_hash(&chain_id, &block_hash)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    state.metrics.increment_blocks_served(&chain_id);
    Ok(Json(BlockResponse {
        chain_id: block.chain_id.clone(),
        height: block.height,
        block_hash: block.block_hash_hex(),
        timestamp: block.timestamp,
        tx_count: block.transactions.len(),
        event_count: block.events.len(),
    }))
}

async fn get_block_proof(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, height)): Path<(String, u64)>,
) -> ApiResult<ProofResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let block = pipeline
        .get_block_by_height(&chain_id, height)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let location = pipeline
        .index
        .get_block_location(&chain_id, height)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let pointer = chrononode_core::StoragePointer::from_string(&location.1).ok_or_else(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "invalid pointer".to_string(),
        )
    })?;
    let cp_config = pipeline.config.clone();
    let builder = crate::verification::checkpoint::CheckpointBuilder::new(cp_config);
    let result = builder
        .build_checkpoint(&[(block, pointer)], &chain_id, height)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let proof = chrononode_core::proof::generate_proof(&result.leaves, 0).ok_or_else(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to generate proof".to_string(),
        )
    })?;
    let proof_json = crate::verification::merkle::proof_to_json(
        &proof,
        &result.checkpoint_id,
        result.start_height,
        result.signer_pubkey,
        result.signature,
        None,
        None,
    );
    let proof_value = serde_json::to_value(&proof_json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(ProofResponse { proof: proof_value }))
}

async fn get_checkpoint(
    State(state): State<Arc<ApiState>>,
    Path(checkpoint_id): Path<String>,
) -> ApiResult<CheckpointResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let row = pipeline
        .index
        .get_checkpoint(&checkpoint_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let (cp_id, chain_id, start, end, root, pubkey, sig) =
        row.ok_or_else(|| (StatusCode::NOT_FOUND, "checkpoint not found".to_string()))?;
    Ok(Json(CheckpointResponse {
        checkpoint_id: cp_id,
        chain_id,
        start_height: start,
        end_height: end,
        root_hash: hex::encode(root),
        signer_pubkey: pubkey.map(hex::encode),
        signature: sig.map(hex::encode),
    }))
}

async fn get_checkpoint_anchor(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, height)): Path<(String, u64)>,
) -> ApiResult<CheckpointAnchorResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let tx_id = pipeline
        .index
        .get_checkpoint_anchor(&chain_id, height)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                "checkpoint anchor not found".to_string(),
            )
        })?;
    Ok(Json(CheckpointAnchorResponse {
        chain_id,
        height,
        arweave_tx_id: tx_id,
    }))
}

async fn require_auth_middleware(
    State(state): State<Arc<ApiState>>,
    req: axum::extract::Request,
    next: middleware::Next,
) -> Result<axum::response::Response, StatusCode> {
    let Some(expected) = state.api_key.as_ref() else {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    };
    let header = req.headers().get("X-API-Key").and_then(|v| v.to_str().ok());
    match header {
        Some(key) if constant_time_eq(key, expected) => Ok(next.run(req).await),
        _ => Err(StatusCode::UNAUTHORIZED),
    }
}

async fn rate_limit_middleware(
    State(state): State<Arc<ApiState>>,
    req: axum::extract::Request,
    next: middleware::Next,
) -> Result<axum::response::Response, StatusCode> {
    if !state.rate_limiter.allow() {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    Ok(next.run(req).await)
}

async fn get_txs_by_sender(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, sender)): Path<(String, String)>,
    Query(limit_query): Query<LimitQuery>,
) -> ApiResult<Vec<serde_json::Value>> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let page = limit_query.page.unwrap_or(1).max(1);
    let per_page = limit_query
        .per_page
        .or(limit_query.limit)
        .unwrap_or(20)
        .min(100);
    let offset = (page - 1) * per_page;

    let txs = pipeline
        .index
        .get_txns_by_sender(&chain_id, &sender, per_page, offset)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(txs))
}

async fn get_txs_by_recipient(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, recipient)): Path<(String, String)>,
    Query(limit_query): Query<LimitQuery>,
) -> ApiResult<Vec<serde_json::Value>> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let page = limit_query.page.unwrap_or(1).max(1);
    let per_page = limit_query
        .per_page
        .or(limit_query.limit)
        .unwrap_or(20)
        .min(100);
    let offset = (page - 1) * per_page;

    let txs = pipeline
        .index
        .get_txns_by_recipient(&chain_id, &recipient, per_page, offset)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(txs))
}

async fn get_events_by_type(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, event_type)): Path<(String, String)>,
    Query(limit_query): Query<LimitQuery>,
) -> ApiResult<Vec<serde_json::Value>> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let page = limit_query.page.unwrap_or(1).max(1);
    let per_page = limit_query
        .per_page
        .or(limit_query.limit)
        .unwrap_or(20)
        .min(100);
    let offset = (page - 1) * per_page;

    let events = pipeline
        .index
        .get_events_by_type(&chain_id, &event_type, per_page, offset)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(events))
}

#[derive(Deserialize, ToSchema)]
pub struct CreateCheckpointRequest {
    pub from: u64,
    pub to: u64,
}

#[derive(Serialize, ToSchema)]
pub struct CreateCheckpointResponse {
    pub checkpoint_id: String,
    pub chain_id: String,
    pub start_height: u64,
    pub end_height: u64,
    pub root_hash: String,
    pub leaf_count: u64,
    pub signer_pubkey: Option<String>,
    pub signature: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct LastSeenResponse {
    pub chain_id: String,
    pub address: String,
    pub last_block_height: Option<u64>,
    pub last_tx_hash: Option<String>,
}

async fn get_address_last_seen(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, address)): Path<(String, String)>,
) -> ApiResult<LastSeenResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;
    let last_seen = pipeline
        .index
        .get_last_seen(&chain_id, &address)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(LastSeenResponse {
        chain_id,
        address,
        last_block_height: last_seen.as_ref().map(|(h, _)| *h),
        last_tx_hash: last_seen.map(|(_, tx)| tx),
    }))
}

#[derive(Serialize, ToSchema)]
pub struct DormancyStatusResponse {
    pub chain_id: String,
    pub address: String,
    pub status: String,
    pub dormant_since_block: Option<u64>,
    pub threshold_blocks: Option<u64>,
    pub determined_at_block: Option<u64>,
    pub last_block_height: Option<u64>,
    pub last_tx_hash: Option<String>,
}

async fn get_dormancy_status(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, address)): Path<(String, String)>,
) -> ApiResult<DormancyStatusResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;

    let dormant = pipeline
        .index
        .get_dormancy_status(&chain_id, &address)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let last_seen = pipeline
        .index
        .get_last_seen(&chain_id, &address)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let (status_str, dormant_since, threshold, determined) = match dormant {
        Some((s, t, d)) => ("dormant".to_string(), Some(s), Some(t), Some(d)),
        None => ("active".to_string(), None, None, None),
    };

    Ok(Json(DormancyStatusResponse {
        chain_id,
        address,
        status: status_str,
        dormant_since_block: dormant_since,
        threshold_blocks: threshold,
        determined_at_block: determined,
        last_block_height: last_seen.as_ref().map(|(h, _)| *h),
        last_tx_hash: last_seen.map(|(_, tx)| tx),
    }))
}

#[derive(Serialize, ToSchema)]
pub struct DormancyProofResponse {
    #[schema(value_type = Object)]
    pub proof: chrononode_core::DormancyProof,
}

#[derive(Deserialize, ToSchema)]
pub struct DormancyProofQuery {
    pub evm_wallet: Option<String>,
}

async fn get_dormancy_proof(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, address)): Path<(String, String)>,
    Query(query): Query<DormancyProofQuery>,
) -> ApiResult<DormancyProofResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;

    let keypair = state.operator_keypair.clone().ok_or_else(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "no operator keypair configured".to_string(),
        )
    })?;

    let dormant = pipeline
        .index
        .get_dormancy_status(&chain_id, &address)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("address {} is not dormant on chain {}", address, chain_id),
            )
        })?;

    let current_block = pipeline
        .get_adapter()
        .await
        .latest_height()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let threshold_blocks = dormant.1;
    let dormant_since_block = dormant.0;
    if current_block < dormant_since_block {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "current block {} is before dormant since block {}",
                current_block, dormant_since_block
            ),
        ));
    }
    let dormant_window = current_block - dormant_since_block;
    if dormant_window < threshold_blocks {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "dormancy window ({} blocks) does not satisfy threshold ({} blocks)",
                dormant_window, threshold_blocks
            ),
        ));
    }

    let mut proof = chrononode_core::DormancyProof {
        version: "chrononode:dormancy:v1".to_string(),
        chain_id: chain_id.clone(),
        address: address.clone(),
        dormant_since_block,
        current_block,
        threshold_blocks,
        signer_pubkey: None,
        signature: None,
        evm_wallet: query.evm_wallet,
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
    proof.sign(&keypair);

    Ok(Json(DormancyProofResponse { proof }))
}

#[derive(Deserialize, ToSchema)]
pub struct Sp1ProofQuery {
    pub mock: Option<bool>,
    /// EVM address that will receive the reward; committed in the proof's public values.
    pub recipient: Option<String>,
}

#[allow(unused_variables, unused_mut)]
async fn get_sp1_proof(
    State(state): State<Arc<ApiState>>,
    Path(address): Path<String>,
    Query(query): Query<Sp1ProofQuery>,
) -> ApiResult<DormancyProofResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;

    let adapter = pipeline.get_adapter().await;
    let chain_id = adapter.chain_id().to_string();

    let recipient = query.recipient.clone().unwrap_or_default();
    chrononode_core::public_values::chain_id_bytes32(&chain_id).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            format!(
                "chain {} cannot be used for an SP1 dormancy proof: {}",
                chain_id, e
            ),
        )
    })?;
    chrononode_core::public_values::parse_evm_address(&recipient)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid recipient: {}", e)))?;

    let dormant = pipeline
        .index
        .get_dormancy_status(&chain_id, &address)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("address {} is not dormant on chain {}", address, chain_id),
            )
        })?;

    let current_block = pipeline
        .latest_archived_height(&chain_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "No blocks archived for this chain".to_string(),
            )
        })?;

    let dormant_since_block = dormant.0;
    let threshold_blocks = dormant.1;

    if current_block < dormant_since_block {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Current block {} is less than dormant since block {}",
                current_block, dormant_since_block
            ),
        ));
    }
    let diff = current_block - dormant_since_block;
    if diff < threshold_blocks {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Dormancy window ({} blocks) does not satisfy the threshold ({} blocks)",
                diff, threshold_blocks
            ),
        ));
    }

    #[cfg(feature = "zkvm")]
    let mut blocks: Vec<chrononode_core::zkvm::BlockSummary> = Vec::new();
    #[cfg(not(feature = "zkvm"))]
    let mut blocks: Vec<()> = Vec::new();
    for height in dormant_since_block..=current_block {
        let block = pipeline
            .get_block_by_height(&chain_id, height)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        #[cfg(feature = "zkvm")]
        let transactions = crate::proof_inputs::block_tx_summaries(
            pipeline.index.as_ref(),
            &chain_id,
            &block.transactions,
        )
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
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
            chain_id: chain_id.clone(),
            address: address.clone(),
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
            recipient: recipient.clone(),
        };

        // Never default to mock: an absent `?mock=` param means real proving.
        // Mock additionally requires explicit server opt-in (config flag +
        // CHRONONODE_ALLOW_MOCK_SP1=1); otherwise the request is rejected.
        let mock_requested = query.mock.unwrap_or(false);
        let mock = mock_requested && mock_sp1_allowed(&pipeline.config);
        if mock_requested && !mock {
            return Err((
                StatusCode::BAD_REQUEST,
                "mock SP1 proving is disabled on this server (requires [zkvm] use_mock_verifier=true and CHRONONODE_ALLOW_MOCK_SP1=1)".to_string(),
            ));
        }
        if mock {
            tracing::warn!(
                "serving MOCK SP1 dormancy proof (explicit server opt-in; not a real proof)"
            );
        }

        let (zk_proof, public_inputs, zk_proof_bincode) = if mock {
            chrononode_core::zkvm::generate_sp1_proof_onchain(&[], &input, true)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        } else {
            let elf = crate::settings::resolve_sp1_elf_bytes_with(
                pipeline.config.zkvm.sp1_elf_path.clone(),
            )
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
            chrononode_core::zkvm::generate_sp1_proof_onchain(&elf, &input, false)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        };

        let proof = chrononode_core::DormancyProof {
            version: "chrononode:dormancy:v1".to_string(),
            chain_id,
            address,
            dormant_since_block,
            current_block,
            threshold_blocks,
            signer_pubkey: None,
            signature: None,
            evm_wallet: Some(recipient),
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

        Ok(Json(DormancyProofResponse { proof }))
    }

    #[cfg(not(feature = "zkvm"))]
    {
        let _ = address;
        let _ = query;
        let _ = chain_id;
        let _ = dormant_since_block;
        let _ = threshold_blocks;
        let _ = blocks;
        let _ = recipient;
        Err((
            StatusCode::NOT_IMPLEMENTED,
            "zkVM feature is not enabled. Build with --features zkvm to enable SP1 proving."
                .to_string(),
        ))
    }
}

#[derive(Deserialize, ToSchema)]
pub struct AttestationSubmitRequest {
    pub chain_id: String,
    pub address: String,
    pub evm_wallet: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct AttestationSubmitResponse {
    pub status: String,
    pub tx_hash: Option<String>,
    pub message: String,
}

#[derive(Serialize, ToSchema)]
pub struct AttestationEntry {
    pub chain_id: String,
    pub address: String,
    pub dormant_since_block: i64,
    pub baals_tx_hash: Option<String>,
    pub status: String,
    pub submitted_at: Option<i64>,
}

#[derive(Deserialize, ToSchema)]
pub struct AttestationListQuery {
    pub chain_id: Option<String>,
}

async fn list_attestations(
    State(state): State<Arc<ApiState>>,
    Query(query): Query<AttestationListQuery>,
) -> ApiResult<Vec<AttestationEntry>> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;

    let chain_id = query.chain_id.ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            "chain_id query parameter is required".to_string(),
        )
    })?;

    let rows = pipeline
        .index
        .list_attestations(&chain_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let entries: Vec<AttestationEntry> = rows
        .into_iter()
        .map(
            |(address, dormant_since_block, baals_tx_hash, status, submitted_at)| {
                AttestationEntry {
                    chain_id: chain_id.clone(),
                    address,
                    dormant_since_block,
                    baals_tx_hash,
                    status,
                    submitted_at,
                }
            },
        )
        .collect();

    Ok(Json(entries))
}

async fn submit_attestation(
    State(state): State<Arc<ApiState>>,
    Json(req): Json<AttestationSubmitRequest>,
) -> ApiResult<AttestationSubmitResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;

    let dormant = pipeline
        .index
        .get_dormancy_status(&req.chain_id, &req.address)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!(
                    "address {} is not dormant on chain {}",
                    req.address, req.chain_id
                ),
            )
        })?;

    let current = pipeline
        .get_adapter()
        .await
        .latest_height()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let config = &pipeline.config;
    let submitter = crate::attestation::BaalsSubmitter::new(config);

    if !submitter.is_configured() {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "BaaLS submitter not configured".to_string(),
        ));
    }

    let proof = chrononode_core::DormancyProof {
        version: "chrononode:dormancy:v1".to_string(),
        chain_id: req.chain_id.clone(),
        address: req.address.clone(),
        dormant_since_block: dormant.0,
        current_block: current,
        threshold_blocks: dormant.1,
        signer_pubkey: None,
        signature: None,
        evm_wallet: req.evm_wallet,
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
        .submit_dormancy_proof(&proof, pipeline.index.as_ref())
        .await
    {
        Ok(Some(tx_hash)) => Ok(Json(AttestationSubmitResponse {
            status: "submitted".to_string(),
            tx_hash: Some(tx_hash),
            message: "Attestation submitted successfully".to_string(),
        })),
        Ok(None) => Ok(Json(AttestationSubmitResponse {
            status: "already_exists".to_string(),
            tx_hash: None,
            message: "Attestation already exists for this address+block".to_string(),
        })),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Attestation submission failed: {}", e),
        )),
    }
}

async fn get_address_evidence(
    State(state): State<Arc<ApiState>>,
    Path((chain_id, address)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    use chrononode_core::address_evidence::AddressEvidenceAdapter;

    let adapter: Box<dyn AddressEvidenceAdapter> = match chain_id.to_lowercase().as_str() {
        // Provider-backed for BTC/DOGE (allowlisted evidence APIs).
        "bitcoin" | "btc" | "dogecoin" | "doge" => {
            let api_url = params
                .get("api_url")
                .cloned()
                .unwrap_or_else(|| default_ev_api(&chain_id));
            if !is_allowed_evidence_api_url(&chain_id, &api_url) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "custom api_url is not allowed; omit api_url to use the default provider"
                        .to_string(),
                ));
            }
            let api_token = params.get("api_token").cloned();
            match chain_id.to_lowercase().as_str() {
                "bitcoin" | "btc" => Box::new(
                    chrononode_adapter_bitcoin_light::BitcoinLightAdapter::new(&api_url),
                ),
                _ => Box::new(chrononode_adapter_doge::DogeAdapter::new_with_options(
                    vec![api_url],
                    api_token,
                )),
            }
        }
        // Archive-backed for chains ChronoNode indexes (luckylode, baals):
        // served from the local index populated during ingest.
        _ => {
            let pipeline = state.pipeline.as_ref().ok_or((
                StatusCode::SERVICE_UNAVAILABLE,
                "archive not configured".to_string(),
            ))?;
            Box::new(crate::archive_evidence::ArchiveAddressEvidence::new(
                &chain_id,
                Arc::clone(&pipeline.index),
            ))
        }
    };

    let summary = adapter
        .get_address_summary(&address)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let activity = adapter
        .get_last_activity(&address)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let txs = adapter
        .get_address_txs(&address, 5)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(serde_json::json!({
        "chain_id": chain_id,
        "address": address,
        "summary": summary,
        "last_activity": activity,
        "recent_txs": txs,
    })))
}

fn default_ev_api(chain: &str) -> String {
    match chain.to_lowercase().as_str() {
        "bitcoin" | "btc" => "https://blockstream.info/api".to_string(),
        "dogecoin" | "doge" => "https://api.blockcypher.com/v1/doge/main".to_string(),
        _ => "".to_string(),
    }
}

async fn create_checkpoint(
    State(state): State<Arc<ApiState>>,
    Path(chain_id): Path<String>,
    Json(req): Json<CreateCheckpointRequest>,
) -> ApiResult<CreateCheckpointResponse> {
    state.metrics.increment_requests();
    let pipeline = state.pipeline.as_ref().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "pipeline not initialized".to_string(),
        )
    })?;

    if req.to < req.from {
        return Err((
            StatusCode::BAD_REQUEST,
            "`to` must be greater than or equal to `from`".to_string(),
        ));
    }
    let range_size = req.to.saturating_sub(req.from).saturating_add(1);
    if range_size > MAX_CHECKPOINT_RANGE {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "range too large; max {} blocks per checkpoint",
                MAX_CHECKPOINT_RANGE
            ),
        ));
    }

    let mut blocks_with_pointers = Vec::new();
    for h in req.from..=req.to {
        let block = pipeline
            .get_block_by_height(&chain_id, h)
            .await
            .map_err(|e| (StatusCode::NOT_FOUND, format!("block {}: {}", h, e)))?;
        let location = pipeline
            .index
            .get_block_location(&chain_id, h)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let pointer =
            chrononode_core::StoragePointer::from_string(&location.1).ok_or_else(|| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "invalid storage pointer".to_string(),
                )
            })?;
        blocks_with_pointers.push((block, pointer));
    }

    let cp_config = pipeline.config.clone();
    let builder = crate::verification::checkpoint::CheckpointBuilder::new(cp_config);
    let result = builder
        .build_checkpoint(&blocks_with_pointers, &chain_id, req.from)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    pipeline
        .index
        .insert_checkpoint(
            &result.checkpoint_id,
            &chain_id,
            result.start_height,
            result.end_height,
            &result.root_hash,
            result.signer_pubkey.as_ref(),
            result.signature.as_ref(),
        )
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    crate::metrics::record_checkpoint_created(&chain_id);

    Ok(Json(CreateCheckpointResponse {
        checkpoint_id: result.checkpoint_id,
        chain_id: result.chain_id,
        start_height: result.start_height,
        end_height: result.end_height,
        root_hash: hex::encode(result.root_hash),
        leaf_count: result.leaf_count,
        signer_pubkey: result.signer_pubkey.map(hex::encode),
        signature: result.signature.map(hex::encode),
    }))
}

#[derive(OpenApi)]
#[openapi(components(schemas(
    HealthResponse,
    ChainInfo,
    BlockResponse,
    ProofResponse,
    CheckpointResponse,
    CreateCheckpointRequest,
    CreateCheckpointResponse,
    RangeQuery,
    VerifyRequest,
    VerifyResponse,
    LimitQuery,
    LastSeenResponse,
    DormancyStatusResponse,
    DormancyProofResponse,
    AttestationSubmitRequest,
    AttestationSubmitResponse,
    ArtifactSubmitResponse,
    ArtifactLookupResponse,
    Sp1ProofQuery
)))]
struct ApiDoc;

pub fn build_router(state: Arc<ApiState>) -> Router {
    use crate::api::rpc::ChronoRpcServer;

    let gql_schema = async_graphql::Schema::build(
        crate::api::graphql::Query,
        async_graphql::EmptyMutation,
        async_graphql::EmptySubscription,
    )
    .data(state.clone())
    .finish();

    let rpc_impl = crate::api::rpc::ChronoRpcImpl {
        state: state.clone(),
    };
    let rpc_module = Arc::new(ChronoRpcServer::into_rpc(rpc_impl));

    let mut public_router = Router::new()
        .route("/health", get(health))
        .route("/v1/chains", get(list_chains))
        .route("/v1/chains/{chain_id}/blocks/{height}", get(get_block))
        .route(
            "/v1/chains/{chain_id}/blocks/hash/{block_hash}",
            get(get_block_by_hash),
        )
        .route("/v1/chains/{chain_id}/blocks", get(get_block_range))
        .route(
            "/v1/chains/{chain_id}/proofs/block/{height}",
            get(get_block_proof),
        )
        .route("/v1/checkpoints/{checkpoint_id}", get(get_checkpoint))
        .route(
            "/v1/chains/{chain_id}/checkpoints/{height}/anchor",
            get(get_checkpoint_anchor),
        )
        .route("/v1/proofs/verify", post(verify_proof_endpoint))
        .route("/v1/proofs/{address}/sp1", get(get_sp1_proof))
        .route("/v1/artifacts/{content_hash}", get(get_artifact_metadata))
        .route(
            "/v1/artifacts/{content_hash}/bytes",
            get(get_artifact_bytes),
        )
        .route(
            "/v1/chains/{chain_id}/txs/sender/{sender}",
            get(get_txs_by_sender),
        )
        .route(
            "/v1/chains/{chain_id}/txs/recipient/{recipient}",
            get(get_txs_by_recipient),
        )
        .route(
            "/v1/chains/{chain_id}/events/{event_type}",
            get(get_events_by_type),
        )
        .route(
            "/v1/chains/{chain_id}/addresses/{address}/last-seen",
            get(get_address_last_seen),
        )
        .route(
            "/v1/chains/{chain_id}/addresses/{address}/dormancy",
            get(get_dormancy_status),
        )
        .route("/v1/attestations", get(list_attestations))
        .route(
            "/v1/chains/{chain_id}/addresses/{address}/evidence",
            get(get_address_evidence),
        )
        .route(
            "/graphql",
            get(crate::api::graphql::graphql_playground).post(crate::api::graphql::graphql_handler),
        )
        .route("/rpc", post(crate::api::rpc::rpc_handler))
        .merge(SwaggerUi::new("/api-docs").url("/api-docs/openapi.json", ApiDoc::openapi()));

    // `/metrics` can be turned off with `[metrics] enabled = false`.
    if crate::settings::metrics_enabled() {
        public_router = public_router.route("/metrics", get(metrics_prometheus));
    }

    let public_router = public_router
        .layer(axum::Extension(gql_schema))
        .layer(axum::Extension(rpc_module))
        .with_state(state.clone());

    let protected_router = Router::new()
        .route("/v1/chains/{chain_id}/checkpoints", post(create_checkpoint))
        .route("/v1/proofs/verify/sp1", post(verify_sp1_proof_endpoint))
        .route("/v1/artifacts", post(submit_artifact))
        .route(
            "/v1/chains/{chain_id}/addresses/{address}/dormancy/proof",
            get(get_dormancy_proof),
        )
        .route("/v1/attestations/submit", post(submit_attestation))
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_auth_middleware,
        ));

    let mut router = public_router.merge(protected_router);

    router = router.layer(middleware::from_fn_with_state(
        state.clone(),
        rate_limit_middleware,
    ));

    let cors = tower_http::cors::CorsLayer::new()
        .allow_origin(tower_http::cors::Any)
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::OPTIONS,
        ])
        .allow_headers(tower_http::cors::Any);

    router = router.layer(cors);

    router
}

#[cfg(test)]
mod rate_limiter_tests {
    use super::RateLimiter;

    #[test]
    fn deterministic_refill_rate() {
        let limiter = RateLimiter::new(4);

        // Drain initial burst capacity at t=0.
        assert!(limiter.allow_at_ms(0));
        assert!(limiter.allow_at_ms(0));
        assert!(limiter.allow_at_ms(0));
        assert!(limiter.allow_at_ms(0));
        assert!(!limiter.allow_at_ms(0));

        // 4 tokens/sec => 1 token every 250ms.
        assert!(limiter.allow_at_ms(250));
        assert!(!limiter.allow_at_ms(250));

        assert!(limiter.allow_at_ms(500));
        assert!(!limiter.allow_at_ms(500));
    }

    #[test]
    fn deterministic_burst_cap_after_idle() {
        let limiter = RateLimiter::new(3);

        // Consume all tokens.
        assert!(limiter.allow_at_ms(0));
        assert!(limiter.allow_at_ms(0));
        assert!(limiter.allow_at_ms(0));
        assert!(!limiter.allow_at_ms(0));

        // Long idle should refill to max, not beyond max.
        assert!(limiter.allow_at_ms(10_000));
        assert!(limiter.allow_at_ms(10_000));
        assert!(limiter.allow_at_ms(10_000));
        assert!(!limiter.allow_at_ms(10_000));
    }
}
