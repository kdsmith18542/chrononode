use chrononode_adapter_baals::BaalsAdapter;
use chrononode_core::ChainAdapter;
use mockito::{Matcher, Server};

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

#[tokio::test]
async fn test_baals_latest_height() {
    let mut server = Server::new_async().await;
    let m = server
        .mock("GET", "/api/v1/blocks/latest")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"height":42,"hash":"abcd","timestamp":1700000042,"tx_count":1}"#)
        .create_async()
        .await;
    let adapter = BaalsAdapter::new(&server.url());
    let height = adapter.latest_height().await.unwrap();
    assert_eq!(height, 42);
    m.assert();
}

#[tokio::test]
async fn test_baals_fetch_block_by_height() {
    let mut server = Server::new_async().await;
    let hash = "aaaa000000000000000000000000000000000000000000000000000000000000";
    let block_mock = server
        .mock("GET", "/api/v1/blocks/7")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(flat_block_json(7, hash).to_string())
        .create_async()
        .await;
    // Per-tx detail is fetched for payload recovery.
    let tx_mock = server
        .mock("GET", Matcher::Regex(r"^/api/v1/transactions/[0-9a-f]{64}$".to_string()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            serde_json::json!({
                "hash": format!("{:0>64}", "aa7"),
                "status": "Confirmed",
                "finality": {"final": true, "confirmations": 3, "required": 2, "block_height": 7, "status": "Confirmed"},
                "transaction": tx_detail_json()
            })
            .to_string(),
        )
        .create_async()
        .await;
    let adapter = BaalsAdapter::new(&server.url());
    let block = adapter.fetch_block(7).await.unwrap();
    assert_eq!(block.height, 7);
    assert_eq!(block.chain_id, "baals");
    assert_eq!(block.block_hash_hex(), hash);
    assert_eq!(block.timestamp, 1700000007);
    assert_eq!(block.transactions.len(), 1);
    assert_eq!(block.transactions[0].amount, 1000);
    assert_eq!(block.transactions[0].sender, vec![0x11; 32]);
    block_mock.assert();
    tx_mock.assert();
}

#[tokio::test]
async fn test_baals_fetch_block_by_hash_uses_hash_route() {
    let mut server = Server::new_async().await;
    let hash = "aaaa000000000000000000000000000000000000000000000000000000000000";
    let block_mock = server
        .mock(
            "GET",
            Matcher::Exact(format!("/api/v1/blocks/hash/{}", hash)),
        )
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(flat_block_json(7, hash).to_string())
        .create_async()
        .await;
    server
        .mock("GET", Matcher::Regex(r"^/api/v1/transactions/".to_string()))
        .with_status(404)
        .with_body(r#"{"error":"Transaction not found"}"#)
        .create_async()
        .await;
    let adapter = BaalsAdapter::new(&server.url());
    let block = adapter
        .fetch_block_by_hash(&hex::decode(hash).unwrap())
        .await
        .unwrap();
    assert_eq!(block.height, 7);
    assert_eq!(block.block_hash_hex(), hash);
    block_mock.assert();
}

#[tokio::test]
async fn test_baals_missing_tx_detail_degrades_to_flat_mapping() {
    let mut server = Server::new_async().await;
    let hash = "aaaa000000000000000000000000000000000000000000000000000000000000";
    server
        .mock("GET", "/api/v1/blocks/7")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(flat_block_json(7, hash).to_string())
        .create_async()
        .await;
    server
        .mock("GET", Matcher::Regex(r"^/api/v1/transactions/".to_string()))
        .with_status(404)
        .with_body(r#"{"error":"Transaction not found"}"#)
        .create_async()
        .await;
    let adapter = BaalsAdapter::new(&server.url());
    let block = adapter.fetch_block(7).await.unwrap();
    // Still archived from the flat shape; no events without payload info.
    assert_eq!(block.transactions.len(), 1);
    assert_eq!(block.transactions[0].amount, 1000);
    assert!(block.events.is_empty());
}
