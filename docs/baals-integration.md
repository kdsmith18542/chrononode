# BaaLS Integration Guide

## Overview

BaaLS is ChronoNode's first reference adapter. ChronoNode ingests BaaLS blocks via
the `ChainAdapter` trait — no BaaLS internal crates are imported in core.

The adapter was rewritten against the live node API (2026-10-15) after the previous
wire shape turned out to be incompatible with the `baals` node. The endpoints and
payload shapes below are the ones the adapter actually speaks.

## Architecture

```
BaaLS REST API → BaalsAdapter → ChronoBlock → archive pipeline
```

## API Endpoints

The adapter talks to these BaaLS node routes:

| Operation | Endpoint | Method |
|-----------|----------|--------|
| Latest height | `/api/v1/blocks/latest` | GET |
| Block by height | `/api/v1/blocks/{height}` | GET |
| Block by hash | `/api/v1/blocks/hash/{hash}` | GET |
| Transaction detail | `/api/v1/transactions/{hash}` | GET |

The flat block payload carries no transaction payload information, so the adapter
fetches `/api/v1/transactions/{hash}` per transaction to recover the payload and
derive events. Detail fetch failures degrade to the flat mapping (amount only, no
events) instead of failing the whole block.

> Earlier revisions of this document referenced `/api/v1/chain/head` and
> `/api/v1/blocks/by_hash/{hash}`. Neither exists on the node; do not use them.

## Schema Mapping

### Block wire → ChronoBlock

| BaaLS field | ChronoBlock field | Notes |
|-------------|-------------------|-------|
| `height` (or `number`) | `height` | `max(height, number)` |
| `hash` (hex) | `block_hash` | Hex-decoded |
| `parentHash` (hex) | `prev_hash` | Hex-decoded |
| `timestamp` | `timestamp` | Unix seconds |
| `transactions` | `transactions` | See below |
| — | `block_model` | `Account` |
| — | `hash_algorithm` | `sha256` |

### Transaction wire → ChronoTx

With the transaction detail available:

| BaaLS field | ChronoTx field | Notes |
|-------------|----------------|-------|
| `transaction.hash` (bytes) | `tx_hash` | Raw byte array |
| `transaction.sender` (bytes) | `sender` | Raw byte array |
| `transaction.recipient` | `recipient` | `Wallet(pk)` → pk bytes, `Contract(id)` → contract id bytes |
| `payload.amount` / `payload.value` | `amount` | `Transfer` amount, `ContractCall` value, else 0 |
| `transaction.nonce` | `nonce` | |
| `transaction.gas_limit` | `gas_limit` | |
| `gasUsed` (flat block) | `gas_used` | From the flat block listing |
| `payload` | `payload` | `ContractCall` → `method:arg,arg`; `ContractDeploy` → wasm bytes; `Data` → data; else empty |

Without the detail (degraded path), the flat listing is used: `hash`/`from`/`to` are
hex-decoded, `value` is a decimal string parsed as base units, `gas` → `gas_limit`,
`gasUsed` → `gas_used`, and no payload/events are produced.

### Payload → ChronoEvent

| Payload type | Event type | Emitter | Event payload |
|--------------|------------|---------|---------------|
| `ContractCall` | `contract_call` | recipient | method name |
| `ContractDeploy` | `contract_deploy` | recipient | empty |
| `Transfer` | (none) | — | — |
| `Data` | (none) | — | — |
| `ValidatorSetChange` | (none) | — | — |

## Configuration

The adapter reads its endpoint from `[adapters.baals]` in `config.toml`:

```toml
[adapters.baals]
url = "http://localhost:9070"
```

```bash
# Ingest the BaaLS chain (follow mode)
chrononode ingest --chain baals --follow

# Serve the API for that chain
chrononode serve --chain baals --port 8080
```

## Adapter Source

See `crates/chrononode-adapter-baals/src/lib.rs`

## Testing

Run BAAALS adapter tests:
```bash
cargo test -p chrononode-adapter-baals
```

Run with clippy checks:
```bash
cargo clippy -p chrononode-adapter-baals -- -D warnings
```
