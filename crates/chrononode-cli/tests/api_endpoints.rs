use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrononode_adapter_mock::MockAdapter;
use chrononode_cli::api::http::{build_router, ApiState, RateLimiter};
use chrononode_cli::archive::pipeline::ArchivePipeline;
use chrononode_cli::index::sqlite::{ArchivedBlockInsert, SqliteIndex};
use chrononode_cli::metrics::ApiMetrics;
use chrononode_cli::storage::{create_backend, BackendConfig, BackendKind};
use chrononode_core::{ChainAdapter, ChronoBlock, ChronoEvent, ChronoTx};
use http_body_util::BodyExt;
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

fn make_test_block(height: u64) -> ChronoBlock {
    ChronoBlock {
        schema_version: 1,
        chain_id: "mock".to_string(),
        height,
        block_hash: vec![height as u8; 32],
        prev_hash: if height == 0 {
            vec![0u8; 32]
        } else {
            vec![(height - 1) as u8; 32]
        },
        timestamp: 1700000000 + height,
        block_model: "EventLedger".to_string(),
        hash_algorithm: "sha256".to_string(),
        transactions: vec![ChronoTx {
            tx_hash: {
                let mut h = vec![height as u8; 31];
                h.push(0x11);
                h
            },
            sender: vec![0x01; 32],
            recipient: vec![0x02; 32],
            amount: 1000 + height,
            nonce: height,
            payload: vec![],
            gas_limit: 21000,
            gas_used: 21000,
            extra_data: vec![],
        }],
        events: vec![ChronoEvent {
            event_type: if height.is_multiple_of(2) {
                "transfer"
            } else {
                "swap"
            }
            .to_string(),
            emitter: vec![0xaa; 32],
            tx_index: 0,
            event_index: 0,
            payload: vec![],
        }],
        extra_data: vec![],
    }
}

async fn setup_test_state() -> (Arc<ArchivePipeline>, TempDir) {
    let dir = TempDir::new().unwrap();
    let adapter: Arc<dyn ChainAdapter> = Arc::new(MockAdapter::new());
    let storage = create_backend(
        BackendKind::LocalFs,
        &BackendConfig::from_env(dir.path().to_str().unwrap()),
    );
    let db_path = dir.path().join("index.db");
    let index = SqliteIndex::open(&db_path).await.unwrap();
    index
        .register_chain("mock", "Mock Chain", "mock", "EventLedger")
        .await
        .unwrap();

    let mut pipeline = ArchivePipeline::new(adapter, storage, Box::new(index));
    pipeline.config.zkvm.use_mock_verifier = true;
    let pipeline = Arc::new(pipeline);

    for h in 0..5 {
        let block = make_test_block(h);
        let bytes = chrononode_cli::archive::serializer::serialize_block(&block, false).unwrap();
        let pointer = pipeline.storage.put(&bytes).await.unwrap();
        pipeline.storage.pin(&pointer).await.unwrap();
        let pointer_str = pointer.to_string();

        let insert = ArchivedBlockInsert {
            chain_id: &block.chain_id,
            height: h,
            block_hash: &block.block_hash,
            block_hash_hex: &block.block_hash_hex(),
            prev_hash: &block.prev_hash,
            storage_backend: &pointer.backend,
            storage_pointer: &pointer_str,
            timestamp: block.timestamp,
            byte_size: bytes.len() as u64,
        };
        pipeline
            .index
            .archive_block_atomic(&insert, &block.transactions, &block.events)
            .await
            .unwrap();
    }

    (pipeline, dir)
}

async fn body_to_string(body: Body) -> String {
    let bytes = body.collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn test_api_health_endpoint() {
    let (_pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: None,
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_artifact_submit_metadata_and_bytes_roundtrip() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: Some("test-key".to_string()),
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let artifact_bytes = b"canvas-artifact-roundtrip".to_vec();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/artifacts")
                .header("content-type", "application/octet-stream")
                .header("X-API-Key", "test-key")
                .body(Body::from(artifact_bytes.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let submit_body = body_to_string(response.into_body()).await;
    let submit_json: serde_json::Value = serde_json::from_str(&submit_body).unwrap();
    let content_hash = submit_json["content_hash"].as_str().unwrap().to_string();
    assert!(content_hash.starts_with("sha256:"));
    assert!(submit_json["storage_pointer"]
        .as_str()
        .unwrap()
        .contains(':'));

    let encoded_hash = content_hash.replace(':', "%3A");
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/v1/artifacts/{}", encoded_hash))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let meta_body = body_to_string(response.into_body()).await;
    let meta_json: serde_json::Value = serde_json::from_str(&meta_body).unwrap();
    assert_eq!(meta_json["content_hash"].as_str().unwrap(), content_hash);

    let response = app
        .oneshot(
            Request::builder()
                .uri(format!("/v1/artifacts/{}/bytes", encoded_hash))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let downloaded = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(downloaded.to_vec(), artifact_bytes);
}

#[tokio::test]
async fn test_artifact_lookup_rejects_invalid_hash() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/artifacts/not-a-content-hash")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_api_list_chains() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/chains")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    assert!(body.contains("mock"));
    assert!(body.contains("Mock Chain"));
}

#[tokio::test]
async fn test_api_get_block_by_height() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/chains/mock/blocks/2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    assert!(body.contains("\"height\":2"));
    assert!(body.contains("\"tx_count\":1"));
}

#[tokio::test]
async fn test_api_get_block_not_found() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/chains/mock/blocks/999")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_api_get_block_by_hash() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let block_hash = hex::encode(vec![2u8; 32]);
    let uri = format!("/v1/chains/mock/blocks/hash/{}", block_hash);
    let response = app
        .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_api_block_range_json() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/chains/mock/blocks?from=0&to=2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let blocks: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0]["height"], 0);
    assert_eq!(blocks[2]["height"], 2);
}

#[tokio::test]
async fn test_api_block_range_ndjson() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/chains/mock/blocks?from=0&to=2&format=ndjson")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let lines: Vec<&str> = body.trim().split('\n').collect();
    assert_eq!(lines.len(), 3);
    for line in lines {
        let block: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(block.get("height").is_some());
    }
}

#[tokio::test]
async fn test_api_block_range_too_large() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/chains/mock/blocks?from=0&to=2000")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_api_get_block_proof() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/chains/mock/proofs/block/0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    assert!(body.contains("proof"));
}

#[tokio::test]
async fn test_api_verify_proof() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let proof_body = serde_json::json!({
        "proof_json": {
            "leaves": [],
            "target_index": 0,
            "proof_hashes": [],
            "root_hash": "0000000000000000000000000000000000000000000000000000000000000000"
        }
    });
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/proofs/verify")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_string(&proof_body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    assert!(body.contains("valid"));
}

#[tokio::test]
async fn test_api_txs_by_sender() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let sender_hex = hex::encode(vec![0x01; 32]);
    let uri = format!("/v1/chains/mock/txs/sender/{}?limit=10", sender_hex);
    let response = app
        .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let txs: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(txs.len(), 5);
    assert_eq!(txs[0]["sender"], sender_hex);
}

#[tokio::test]
async fn test_api_txs_by_recipient() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let recipient_hex = hex::encode(vec![0x02; 32]);
    let uri = format!("/v1/chains/mock/txs/recipient/{}?limit=3", recipient_hex);
    let response = app
        .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let txs: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(txs.len(), 3);
}

#[tokio::test]
async fn test_api_events_by_type() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/chains/mock/events/transfer?limit=10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let events: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(events.len(), 3);
    for event in &events {
        assert_eq!(event["event_type"], "transfer");
    }
}

#[tokio::test]
async fn test_api_auth_middleware_rejects_missing_key() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: Some("secret-key".to_string()),
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/artifacts")
                .header("content-type", "application/octet-stream")
                .body(Body::from("protected"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_api_auth_middleware_accepts_valid_key() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: Some("secret-key".to_string()),
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/artifacts")
                .header("content-type", "application/octet-stream")
                .header("X-API-Key", "secret-key")
                .body(Body::from("protected"))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_api_openapi_docs_available() {
    let (_pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: None,
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .uri("/api-docs/openapi.json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    assert!(body.contains("openapi"));
}

#[tokio::test]
async fn test_api_pagination() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let sender_hex = hex::encode(vec![0x01; 32]);

    // Page 1, per_page 2 -> elements 0 and 1
    let uri = format!(
        "/v1/chains/mock/txs/sender/{}?page=1&per_page=2",
        sender_hex
    );
    let response = app
        .clone()
        .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let txs1: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(txs1.len(), 2);

    // Page 2, per_page 2 -> elements 2 and 3
    let uri = format!(
        "/v1/chains/mock/txs/sender/{}?page=2&per_page=2",
        sender_hex
    );
    let response = app
        .clone()
        .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let txs2: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(txs2.len(), 2);

    // Assert that elements are different
    assert_ne!(txs1[0]["tx_hash"], txs2[0]["tx_hash"]);

    // Page 3, per_page 2 -> element 4
    let uri = format!(
        "/v1/chains/mock/txs/sender/{}?page=3&per_page=2",
        sender_hex
    );
    let response = app
        .clone()
        .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let txs3: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(txs3.len(), 1);

    // Page 4, per_page 2 -> empty
    let uri = format!(
        "/v1/chains/mock/txs/sender/{}?page=4&per_page=2",
        sender_hex
    );
    let response = app
        .clone()
        .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let txs4: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(txs4.len(), 0);
}

#[tokio::test]
async fn test_api_list_chains_pagination() {
    let (pipeline, _dir) = setup_test_state().await;
    // Register another chain so we have two chains to paginate
    pipeline
        .index
        .register_chain("mock2", "Mock Chain 2", "mock", "EventLedger")
        .await
        .unwrap();

    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    // Page 1, per_page 1 -> returns 1 chain
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/chains?page=1&per_page=1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let chains1: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(chains1.len(), 1);

    // Page 2, per_page 1 -> returns the second chain
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/chains?page=2&per_page=1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let chains2: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(chains2.len(), 1);
    assert_ne!(chains1[0]["chain_id"], chains2[0]["chain_id"]);

    // Page 3, per_page 1 -> returns empty
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/chains?page=3&per_page=1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_to_string(response.into_body()).await;
    let chains3: Vec<serde_json::Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(chains3.len(), 0);
}

#[tokio::test]
async fn test_api_get_sp1_proof() {
    // Mock SP1 proving requires explicit server opt-in (config flag in
    // setup_test_state plus this env var); see mock_sp1_allowed.
    std::env::set_var("CHRONONODE_ALLOW_MOCK_SP1", "1");
    let (pipeline, _dir) = setup_test_state().await;

    let address = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa".to_string();
    pipeline
        .index
        .add_watched_address("mock", &address, 0, None, None)
        .await
        .unwrap();
    pipeline
        .index
        .set_dormant("mock", &address, 0, 1, 4)
        .await
        .unwrap();

    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    let uri = format!(
        "/v1/proofs/{}/sp1?mock=true&recipient={}",
        address, TEST_RECIPIENT
    );
    let response = app
        .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();

    #[cfg(feature = "zkvm")]
    {
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_to_string(response.into_body()).await;
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        let proof = &json["proof"];
        assert_eq!(proof["proof_type"].as_str().unwrap(), "sp1_groth16");
        assert!(proof["zk_proof"].is_string());
        assert!(proof["public_inputs"].is_string());
        assert_eq!(proof["address"].as_str().unwrap(), address);
        assert_eq!(proof["evm_wallet"].as_str().unwrap(), TEST_RECIPIENT);
    }
    #[cfg(not(feature = "zkvm"))]
    {
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    }
}

const TEST_RECIPIENT: &str = "0x00000000000000000000000000000000000000aa";

#[tokio::test]
async fn test_api_get_sp1_proof_requires_recipient() {
    let (pipeline, _dir) = setup_test_state().await;
    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: None,
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    for uri in [
        "/v1/proofs/1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa/sp1?mock=true".to_string(),
        "/v1/proofs/1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa/sp1?mock=true&recipient=0x1234".to_string(),
        "/v1/proofs/1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa/sp1?mock=true&recipient=0x0000000000000000000000000000000000000000".to_string(),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{}", uri);
    }
}

#[tokio::test]
async fn test_api_verify_sp1_proof() {
    std::env::set_var("CHRONONODE_ALLOW_MOCK_SP1", "1");
    let (pipeline, _dir) = setup_test_state().await;

    let address = "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa".to_string();
    pipeline
        .index
        .add_watched_address("mock", &address, 0, None, None)
        .await
        .unwrap();
    pipeline
        .index
        .set_dormant("mock", &address, 0, 1, 4)
        .await
        .unwrap();

    let state = Arc::new(ApiState {
        pipeline: Some(pipeline),
        metrics: ApiMetrics::new(),
        api_key: Some("test-key".to_string()),
        rate_limiter: RateLimiter::new(1000),
        operator_keypair: None,
        artifact_registry_path: None,
    });
    let app = build_router(state);

    #[cfg(feature = "zkvm")]
    {
        // 1. Get the mock SP1 proof
        let uri = format!(
            "/v1/proofs/{}/sp1?mock=true&recipient={}",
            address, TEST_RECIPIENT
        );
        let response = app
            .clone()
            .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_to_string(response.into_body()).await;
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        let proof = &json["proof"];
        let zk_proof = proof["zk_proof"].as_str().unwrap().to_string();
        let public_inputs = proof["public_inputs"].as_str().unwrap().to_string();

        // 2. Post the proof to /v1/proofs/verify/sp1
        let verify_body = serde_json::json!({
            "proof_hex": zk_proof,
            "public_inputs_hex": public_inputs,
            "mock": true
        });
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/proofs/verify/sp1")
                    .header("content-type", "application/json")
                    .header("X-API-Key", "test-key")
                    .body(Body::from(serde_json::to_string(&verify_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let verify_body_str = body_to_string(response.into_body()).await;
        let verify_json: serde_json::Value = serde_json::from_str(&verify_body_str).unwrap();
        assert!(verify_json["valid"].as_bool().unwrap());
    }
    #[cfg(not(feature = "zkvm"))]
    {
        // In non-zkvm mode, get_sp1_proof returns NOT_IMPLEMENTED, so we can't fetch it,
        // but we can still POST a manual mock proof directly to /v1/proofs/verify/sp1!
        let verify_body = serde_json::json!({
            "proof_hex": hex::encode(b"MOCK_SP1_GROTH16_PROOF_BYTES"),
            "public_inputs_hex": hex::encode(serde_json::to_vec(&chrononode_core::zkvm::GuestInput {
                mode: String::new(),
                chain_id: "mock".to_string(),
                address,
                dormant_since_block: 0,
                current_block: 4,
                threshold_blocks: 1,
                blocks: vec![],
                parent_chain_id: String::new(),
                parent_header_hex: String::new(),
                parent_target_hex: String::new(),
                aux_root_hex: String::new(),
                tree_size: 0,
                commitment_hex: String::new(),
                recipient: String::new(),
            }).unwrap()),
            "mock": true
        });
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/proofs/verify/sp1")
                    .header("content-type", "application/json")
                    .header("X-API-Key", "test-key")
                    .body(Body::from(serde_json::to_string(&verify_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let verify_body_str = body_to_string(response.into_body()).await;
        let verify_json: serde_json::Value = serde_json::from_str(&verify_body_str).unwrap();
        assert!(verify_json["valid"].as_bool().unwrap());
    }
}
