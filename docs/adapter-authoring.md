# Adapter Authoring Guide (v2)

Adapters are **separate crates** in the workspace (v2 plugin pattern).
Reference implementations: `chrononode-adapter-bitcoin-light` (REST +
JSON-RPC), `chrononode-adapter-luckylode` (pure JSON-RPC, newest).

## Steps

1. Create `crates/chrononode-adapter-<chain>/` with the standard
   workspace `Cargo.toml` (deps: `chrononode-core`,
   `chrononode-adapter-sdk`, `async-trait`, `reqwest` with `json`,
   `serde`, `serde_json`, `hex`; dev-deps: `mockito`, `tokio` with
   `macros` + `rt-multi-thread` for `#[tokio::test]`).
2. Implement the `ChainAdapter` trait from `chrononode-core`
   (`chain_id`, `display_name`, `block_model`, `latest_height`,
   `fetch_block`, `fetch_block_by_hash`; `fetch_range` has a default).
3. Register the factory in `pub fn init()` via
   `chrononode_adapter_sdk::registry::register(id, display, |config| …)`;
   read endpoint + credentials from the per-chain config, falling back
   to `CHRONONODE_<CHAIN>_RPC_USERNAME` / `_PASSWORD` env vars.
4. Wire it in: workspace `members` in the root `Cargo.toml`, a
   dependency in `crates/chrononode-cli/Cargo.toml`, and a call in
   `init_adapters()` (`crates/chrononode-cli/src/main.rs`).
5. Tests: pure parse/unit tests in `src/lib.rs`, mocked RPC contract
   tests in `tests/<chain>_adapter_contract.rs` (`mockito` with
   `Matcher::PartialJson` on the JSON-RPC `method`), and an `#[ignore]`d
   live-node smoke test gated by env (see the luckylode adapter).

## Conventions

- Retries: `chrononode_adapter_sdk::retry::retry_with_backoff_predicate`;
  only transport/5xx/429 are retryable, RPC errors are fatal.
- `ChronoBlock` mapping: `hash_algorithm` names the real PoW (e.g.
  `"emberhash"`), `block_model` names the accounting model, chain
  specifics belong in `extra_data` (serialized JSON is fine).
- Multi-chain quirks go in the adapter, never in `chrononode-core`.
