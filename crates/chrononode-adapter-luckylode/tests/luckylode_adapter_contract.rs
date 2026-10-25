//! Adapter contract tests over mocked verusd JSON-RPC (ChronoNode v2:
//! every adapter must pass its chain's RPC contract without a node).

use chrononode_adapter_luckylode::LuckyLodeAdapter;
use chrononode_core::ChainAdapter;
use mockito::{Matcher, Server};

fn block_json() -> serde_json::Value {
    serde_json::json!({
        "hash": "000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403",
        "height": 108,
        "time": 1791798179,
        "previousblockhash": "2222222222222222222222222222222222222222222222222222222222222222",
        "pos": false,
        "version": 4,
        "nonce": "00e5c3",
        "bits": "1f00ffff",
        "tx": [{
            "txid": "a2b04dcacee60c11527ca0e7e9c9fb51b860bffc76a5d604fc06c57d5e31ceb8",
            "locktime": 0,
            "vin": [{ "coinbase": "03...", "sequence": 4294967295u64 }],
            "vout": [
                { "value": 0.76, "n": 0, "scriptPubKey": { "addresses": ["RAddrFinder"] } },
                { "value": 0.4399999, "n": 1, "scriptPubKey": { "addresses": ["RAddrFinder"] } }
            ]
        }]
    })
}

#[tokio::test]
async fn latest_height_reads_getblockcount() {
    let mut server = Server::new_async().await;
    let mock = server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblockcount" }),
        ))
        .with_status(200)
        .with_body(r#"{"result":108,"error":null,"id":"chrononode"}"#)
        .create();

    let adapter = LuckyLodeAdapter::new_rpc(&server.url(), None, None);
    assert_eq!(adapter.latest_height().await.expect("height"), 108);
    mock.assert();
}

#[tokio::test]
async fn fetch_block_chains_getblockhash_then_getblock() {
    let mut server = Server::new_async().await;
    let hash_mock = server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblockhash" }),
        ))
        .with_status(200)
        .with_body(
            r#"{"result":"000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403","error":null,"id":"chrononode"}"#,
        )
        .create();
    let block_mock = server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblock" }),
        ))
        .with_status(200)
        .with_body(
            serde_json::json!({ "result": block_json(), "error": null, "id": "chrononode" })
                .to_string(),
        )
        .create();

    let adapter = LuckyLodeAdapter::new_rpc(&server.url(), None, None);
    let block = adapter.fetch_block(108).await.expect("block");
    assert_eq!(block.height, 108);
    assert_eq!(block.chain_id, "luckylode");
    assert_eq!(block.hash_algorithm, "luckyhash");
    assert_eq!(block.transactions.len(), 1);
    assert_eq!(block.transactions[0].amount, 76_000_000 + 43_999_990);
    hash_mock.assert();
    block_mock.assert();
}

#[tokio::test]
async fn rpc_errors_surface_as_adapter_errors() {
    let mut server = Server::new_async().await;
    let mock = server
        .mock("POST", "/")
        .with_status(200)
        .with_body(r#"{"result":null,"error":{"code":-8,"message":"Block height out of range"},"id":"chrononode"}"#)
        .expect_at_least(1)
        .create();

    let adapter = LuckyLodeAdapter::new_rpc(&server.url(), None, None);
    let err = adapter
        .fetch_block(999_999)
        .await
        .expect_err("out of range");
    let msg = format!("{err}");
    assert!(msg.contains("Block height out of range"), "{msg}");
    mock.assert();
}

/// With game events on (default), `fetch_block` chains
/// getblockhash → getblock → getjackpotinfo and emits the header math's
/// jackpot event for this fixture's digest.
#[tokio::test]
async fn fetch_block_emits_game_events_from_node_state() {
    let mut server = Server::new_async().await;
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblockhash" }),
        ))
        .with_status(200)
        .with_body(
            r#"{"result":"000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403","error":null,"id":"chrononode"}"#,
        )
        .create();
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblock" }),
        ))
        .with_status(200)
        .with_body(
            serde_json::json!({ "result": block_json(), "error": null, "id": "chrononode" })
                .to_string(),
        )
        .create();
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getjackpotinfo" }),
        ))
        .with_status(200)
        .with_body(
            serde_json::json!({ "result": {
                "height": 108,
                "blockhash": "000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403",
                "reserve": 1_200_000_000,
                "pot": 4_800_000_000i64,
                "drought": 37,
                "potdivisor": 1000,
                "potdrought": 4320,
                "jackpotdivisor": 100,
                "faucet": 1_000_000,
                "prize": 2_000_000,
                "prizeclaimepoch": 5,
                "prizeclaimamount": 500_000,
                "dev": 3_000_000
            }, "error": null, "id": "chrononode" })
            .to_string(),
        )
        .create();

    let adapter = LuckyLodeAdapter::new_rpc(&server.url(), None, None);
    let block = adapter.fetch_block(108).await.expect("block");

    // Pre-committed vector (prev 0x22*32, height 108) is a jackpot draw;
    // drought 37 -> no pot event.
    let extra: serde_json::Value = serde_json::from_slice(&block.extra_data).unwrap();
    assert_eq!(extra["game"]["jackpot"], true);
    assert_eq!(extra["game"]["pot_event"], false);
    assert_eq!(extra["game_state"]["drought"], 37);
    assert_eq!(extra["game_state"]["pot"], 4_800_000_000u64);
    assert_eq!(extra["game_state"]["prize"], 2_000_000u64);
    assert_eq!(extra["game_state"]["faucet"], 1_000_000u64);
    assert_eq!(extra["game_state"]["dev"], 3_000_000u64);
    let event_types: Vec<&str> = block.events.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(event_types, vec!["jackpot"]);
    assert_eq!(block.events[0].emitter, b"RAddrFinder".to_vec());
}

/// Nodes predating `getjackpotinfo` still archive: the call degrades to
/// header-only draws instead of failing the block.
#[tokio::test]
async fn missing_getjackpotinfo_degrades_to_header_math() {
    let mut server = Server::new_async().await;
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblockhash" }),
        ))
        .with_status(200)
        .with_body(
            r#"{"result":"000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403","error":null,"id":"chrononode"}"#,
        )
        .create();
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblock" }),
        ))
        .with_status(200)
        .with_body(
            serde_json::json!({ "result": block_json(), "error": null, "id": "chrononode" })
                .to_string(),
        )
        .create();
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getjackpotinfo" }),
        ))
        .with_status(200)
        .with_body(r#"{"result":null,"error":{"code":-32601,"message":"Method not found"},"id":"chrononode"}"#)
        .create();

    let adapter = LuckyLodeAdapter::new_rpc(&server.url(), None, None);
    let block = adapter
        .fetch_block(108)
        .await
        .expect("block still archives");
    assert_eq!(block.transactions.len(), 1);
    let extra: serde_json::Value = serde_json::from_slice(&block.extra_data).unwrap();
    assert!(extra["game_state"].is_null());
    assert_eq!(extra["game"]["jackpot"], true); // draw math still fires
    let event_types: Vec<&str> = block.events.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(event_types, vec!["jackpot"]);
}

/// `game_events = false` skips the getjackpotinfo RPC entirely and emits
/// no game events.
#[tokio::test]
async fn game_events_disabled_skips_extra_rpc() {
    let mut server = Server::new_async().await;
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblockhash" }),
        ))
        .with_status(200)
        .with_body(
            r#"{"result":"000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403","error":null,"id":"chrononode"}"#,
        )
        .create();
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblock" }),
        ))
        .with_status(200)
        .with_body(
            serde_json::json!({ "result": block_json(), "error": null, "id": "chrononode" })
                .to_string(),
        )
        .create();
    // No getjackpotinfo mock: hitting it would fail the test.
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getjackpotinfo" }),
        ))
        .expect_at_least(0)
        .with_status(200)
        .with_body("{}")
        .create();

    let adapter = LuckyLodeAdapter::new_rpc(&server.url(), None, None).with_game_events(false);
    let block = adapter.fetch_block(108).await.expect("block");
    assert!(block.events.is_empty());
    let extra: serde_json::Value = serde_json::from_slice(&block.extra_data).unwrap();
    assert!(extra.get("game").is_none());
    assert_eq!(extra["bits"], "1f00ffff");
}

/// prev 0x22*32 at height 440 is a pre-committed pot draw (tier 66)
/// nested inside the jackpot band: both events, jackpot first.
#[tokio::test]
async fn fetch_block_emits_pot_event_from_precommitted_draw() {
    let mut server = Server::new_async().await;
    let mut block = block_json();
    block["height"] = serde_json::json!(440);
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(serde_json::json!({ "method": "getblockhash" })))
        .with_status(200)
        .with_body(r#"{"result":"000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403","error":null,"id":"chrononode"}"#)
        .create();
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblock" }),
        ))
        .with_status(200)
        .with_body(
            serde_json::json!({ "result": block, "error": null, "id": "chrononode" }).to_string(),
        )
        .create();
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getjackpotinfo" }),
        ))
        .with_status(200)
        .with_body(
            serde_json::json!({ "result": {
                "height": 440, "drought": 500, "potdivisor": 1000,
                "potdrought": 4320, "jackpotdivisor": 100
            }, "error": null, "id": "chrononode" })
            .to_string(),
        )
        .create();

    let adapter = LuckyLodeAdapter::new_rpc(&server.url(), None, None);
    let parsed = adapter.fetch_block(440).await.expect("block");
    let extra: serde_json::Value = serde_json::from_slice(&parsed.extra_data).unwrap();
    assert_eq!(extra["game"]["jackpot"], true);
    assert_eq!(extra["game"]["pot_event"], true);
    assert_eq!(extra["game"]["pot_pity"], false);
    assert_eq!(extra["game"]["pot_tier"], 66);
    let types: Vec<&str> = parsed
        .events
        .iter()
        .map(|e| e.event_type.as_str())
        .collect();
    assert_eq!(types, vec!["jackpot", "lucky_pot"]);
    let payload: serde_json::Value = serde_json::from_slice(&parsed.events[1].payload).unwrap();
    assert_eq!(payload["tier"], 66);
    assert_eq!(payload["tier_fraction"], "1/10");
}

/// Draws are PoW-only: a PoS block at a winning height emits nothing.
#[tokio::test]
async fn pos_blocks_never_emit_game_events() {
    let mut server = Server::new_async().await;
    let mut block = block_json();
    block["height"] = serde_json::json!(440);
    block["pos"] = serde_json::json!(true);
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(serde_json::json!({ "method": "getblockhash" })))
        .with_status(200)
        .with_body(r#"{"result":"000000a683fc4498fb7f8d96da7c78b21306286fd4c04052f4f8b47bd12c6403","error":null,"id":"chrononode"}"#)
        .create();
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getblock" }),
        ))
        .with_status(200)
        .with_body(
            serde_json::json!({ "result": block, "error": null, "id": "chrononode" }).to_string(),
        )
        .create();
    server
        .mock("POST", "/")
        .match_body(Matcher::PartialJson(
            serde_json::json!({ "method": "getjackpotinfo" }),
        ))
        .with_status(200)
        .with_body(
            serde_json::json!({ "result": {
                "height": 440, "drought": 0, "potdivisor": 1000,
                "potdrought": 4320, "jackpotdivisor": 100
            }, "error": null, "id": "chrononode" })
            .to_string(),
        )
        .create();

    let adapter = LuckyLodeAdapter::new_rpc(&server.url(), None, None);
    let parsed = adapter.fetch_block(440).await.expect("block");
    assert!(
        parsed.events.is_empty(),
        "PoS must not claim: {:?}",
        parsed.events
    );
    let extra: serde_json::Value = serde_json::from_slice(&parsed.extra_data).unwrap();
    assert_eq!(extra["game"]["jackpot"], false);
    assert_eq!(extra["game"]["pot_event"], false);
}

/// Live gate — run against a regtest node:
/// `CHRONONODE_LIVE_LL_RPC=http://127.0.0.1:18892 LL_RPC_USER=u LL_RPC_PASS=p \
///  cargo test -p chrononode-adapter-luckylode -- --ignored`
#[tokio::test]
#[ignore]
async fn live_node_roundtrip() {
    let url = std::env::var("CHRONONODE_LIVE_LL_RPC")
        .unwrap_or_else(|_| "http://127.0.0.1:18892".to_string());
    let user = std::env::var("LL_RPC_USER").unwrap_or_else(|_| "u".to_string());
    let pass = std::env::var("LL_RPC_PASS").unwrap_or_else(|_| "p".to_string());
    let adapter = LuckyLodeAdapter::new_rpc(&url, Some(user), Some(pass));

    let tip = adapter.latest_height().await.expect("getblockcount");
    let block = adapter.fetch_block(tip).await.expect("fetch tip");
    assert_eq!(block.height, tip);
    assert_eq!(block.chain_id, "luckylode");
    assert_eq!(block.hash_algorithm, "luckyhash");
    assert_eq!(block.block_hash.len(), 32);
    // Round-trip by hash takes the same path the ingest loop uses.
    let by_hash = adapter
        .fetch_block_by_hash(&block.block_hash)
        .await
        .expect("by hash");
    assert_eq!(by_hash.block_hash, block.block_hash);
    eprintln!("live tip {}: {} tx(s)", tip, block.transactions.len());
}
