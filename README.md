# ChronoNode

<p align="center">
  <img src="chrononodelogo.png" alt="ChronoNode Logo" width="360" />
</p>

ChronoNode is an independent verifiable archival layer for blockchain and app-ledger history.

It archives blocks and events from supported networks into content-addressed storage, stores compact metadata locally, and serves historical queries with Merkle proofs.

## Quick Start

```bash
docker compose up
```

That starts two services on one VPS:
- `chrononode-ingest` (continuous ingest loop)
- `chrononode-api` (HTTP API on `:8080`)

If you want local IPFS on the same VPS:

```bash
docker compose --profile ipfs up
```

Or build from source:

```bash
cargo build --release --workspace
./target/release/chrononode-cli init
./target/release/chrononode-cli ingest --chain mock --from 0
./target/release/chrononode-cli query block --chain mock --height 0
./target/release/chrononode-cli prove --chain mock --height 0
```

### Storage Backend Selection

ChronoNode uses `local_fs` by default. You can switch backend with
`CHRONONODE_STORAGE_BACKEND` (or `[storage] backend` in `config.toml`):

```bash
# local filesystem (default)
CHRONONODE_STORAGE_BACKEND=local_fs

# local IPFS node
CHRONONODE_STORAGE_BACKEND=ipfs
CHRONONODE_IPFS_API_URL=http://127.0.0.1:5001

# Pinata
CHRONONODE_STORAGE_BACKEND=pinata
CHRONONODE_PINATA_JWT=your_jwt_here
# Optional overrides:
# CHRONONODE_PINATA_API_BASE=https://api.pinata.cloud
# CHRONONODE_PINATA_GATEWAY_BASE=https://gateway.pinata.cloud

# Arweave (Irys) — used for checkpoint anchoring
CHRONONODE_STORAGE_BACKEND=arweave
# CHRONONODE_ARWEAVE_BUNDLER=https://node2.irys.xyz

# S3-compatible object storage
CHRONONODE_STORAGE_BACKEND=s3
# CHRONONODE_S3_BUCKET=... CHRONONODE_S3_REGION=... CHRONONODE_S3_ENDPOINT=...

# Fallback: local_fs primary + remote secondary (reads fall through on a miss)
CHRONONODE_STORAGE_BACKEND=fallback
CHRONONODE_FALLBACK_SECONDARY=ipfs   # or pinata
```

### Configuration File

`chrononode init` writes `config.toml` next to the operator key
(`$CHRONONODE_DATA_DIR/config.toml`, default
`~/.local/share/chrononode/config.toml`). It holds the API, storage, index,
logging, metrics, dormancy, attestation, zkVM, repair, pruning and per-adapter
settings. See [`config/chrononode.toml.example`](config/chrononode.toml.example).

Precedence is **CLI flag > environment variable > `config.toml` > default**.

### Index Backend Selection

Set `CHRONONODE_INDEX_BACKEND` to select index persistence:

```bash
CHRONONODE_INDEX_BACKEND=sqlite   # default
CHRONONODE_INDEX_BACKEND=postgres
# Feature-gated compatibility aliases:
CHRONONODE_INDEX_BACKEND=mongodb
CHRONONODE_INDEX_BACKEND=scylla
```

## First Supported Network

BaaLS is the first reference adapter. ChronoNode is not limited to BaaLS; additional networks can be supported through the ChainAdapter interface.

## One VPS Now, Easy Scale Later

Run ingest and API as separate processes (or containers) even on one VPS. This keeps scale-out simple:
- Move `chrononode-ingest` to a second VPS later.
- Keep `chrononode-api` on the first VPS.
- Keep storage backend env config stable (`local_fs`, `ipfs`, or `pinata`).

Systemd templates for this topology are included in:

```text
deploy/systemd/
```

## MVP Flow

```
BaaLS block -> ChronoBlock protobuf -> IPFS/local storage -> SQLite index -> query API -> Merkle proof
```

## Project Structure

```
crates/
|-- chrononode-core/            # Models, traits, proof logic, signing, dormancy (no I/O)
|-- chrononode-cli/             # CLI binary: adapters, storage, index, API, verification
|-- chrononode-sdk/             # Rust async client SDK
|-- chrononode-adapter-sdk/     # Adapter registry and retry utilities
|-- chrononode-adapter-mock/    # Deterministic mock chain for testing
|-- chrononode-adapter-baals/   # BaaLS JSON-RPC adapter
|-- chrononode-adapter-localfile/   # Local file import adapter
|-- chrononode-adapter-bitcoin/     # bitcoind JSON-RPC (full node)
|-- chrononode-adapter-bitcoin-light/  # Esplora/Blockstream REST
|-- chrononode-adapter-doge/        # BlockCypher REST
|-- chrononode-adapter-ethereum/    # Ethereum JSON-RPC
|-- chrononode-adapter-luckylode/   # verusd-family JSON-RPC (EmberHash)
`-- chrononode-zkvm-program/    # SP1 guest program (workspace-excluded; runs in zkVM)
proto/                          # Protobuf schema (ChronoBlock, ChronoTx, ChronoEvent)
sdk/python/                     # Python SDK
deploy/                         # systemd, docker, Caddy, Prometheus, Grafana, k8s
docs/                           # Architecture, specs, integration guides
```

The v2 architecture and what remains to be built:
[`docs/ChronoNode_v2_Efficiency_Spec.md`](docs/ChronoNode_v2_Efficiency_Spec.md).

## CLI Commands

```bash
# Initialization
chrononode init                          # Create config, keypair, directories
chrononode config show                   # Show current configuration

# Ingestion
chrononode ingest --chain mock --from 0  # Ingest blocks from height 0
chrononode ingest --chain mock --follow  # Follow new blocks continuously
chrononode ingest --chain local-file --from 0  # Import from local JSON files

# Queries
chrononode query block --chain mock --height 0
chrononode query txs-by-sender --chain mock --sender <hex>
chrononode query txs-by-recipient --chain mock --recipient <hex>
chrononode query events-by-type --chain mock --event-type <type>

# Proofs & Checkpoints
chrononode prove --chain mock --height 0 --out proof.json
chrononode verify proof.json
chrononode checkpoint create --chain mock --from 0 --to 999
chrononode export-checkpoint --id mock-0-999 --out checkpoint.json

# Maintenance
chrononode repair --chain mock --height 500
chrononode verify-archive --chain mock --from 0 --to 1000
chrononode stats --chain mock
chrononode backup --chain mock --out backup.db
chrononode restore --chain mock --from backup.db

# Checkpoint anchoring
chrononode checkpoint anchor --chain bitcoin --height 1000    # upload to Arweave

# Watch list & dormancy (dormancy-oracle track)
chrononode watch add --chain bitcoin --address <addr> [--evm-wallet 0x...]
chrononode watch import --chain bitcoin --file watchlist.txt
chrononode watch list --chain bitcoin
chrononode watch remove --chain bitcoin --address <addr>
chrononode dormancy scan --chain bitcoin [--current-height N]
chrononode dormancy status --chain bitcoin --address <addr>
chrononode prove --chain bitcoin --address <addr> --zkvm sp1 [--mock]  # SP1 proof

# Address evidence
chrononode ev summary --chain bitcoin --address <addr>
chrononode ev txs --chain bitcoin --address <addr>
chrononode ev activity --chain bitcoin --address <addr>
chrononode ev transfer --chain bitcoin --txid <txid> --expected-to <addr> --api-url <url>

# API Server
chrononode serve --port 8080 --chain mock

# Adapters
chrononode adapters                        # List registered adapters
```

## HTTP API

Start the API server with `chrononode serve`, then:

```bash
GET  /health
GET  /metrics                              # Prometheus metrics
GET  /api-docs                             # OpenAPI/Swagger UI

# Chains & blocks
GET  /v1/chains
GET  /v1/chains/{chain_id}/blocks/{height}
GET  /v1/chains/{chain_id}/blocks?from=0&to=100
GET  /v1/chains/{chain_id}/blocks/hash/{block_hash}

# Proofs & checkpoints
GET  /v1/chains/{chain_id}/proofs/block/{height}
POST /v1/proofs/verify
POST /v1/proofs/verify/sp1                 # verify an SP1 Groth16 proof
GET  /v1/proofs/{address}/sp1              # generate SP1 dormancy proof
GET  /v1/checkpoints/{checkpoint_id}
POST /v1/chains/{chain_id}/checkpoints     # create checkpoint
GET  /v1/chains/{chain_id}/checkpoints/{height}/anchor

# Transactions, events, artifacts
GET  /v1/chains/{chain_id}/txs/sender/{sender}
GET  /v1/chains/{chain_id}/txs/recipient/{recipient}
GET  /v1/chains/{chain_id}/events/{event_type}
POST /v1/artifacts
GET  /v1/artifacts/{content_hash}
GET  /v1/artifacts/{content_hash}/bytes

# Addresses, dormancy, attestations
GET  /v1/chains/{chain_id}/addresses/{address}/last-seen
GET  /v1/chains/{chain_id}/addresses/{address}/dormancy
GET  /v1/chains/{chain_id}/addresses/{address}/dormancy/proof     # API-key protected
GET  /v1/chains/{chain_id}/addresses/{address}/evidence
GET  /v1/attestations
POST /v1/attestations/submit

# GraphQL & JSON-RPC
GET/POST /graphql                          # + GraphiQL playground
POST /rpc
```

Mutating endpoints (and `GET .../dormancy/proof`) require `CHRONONODE_API_KEY`,
sent as the `X-API-Key` header; without a key configured they return 503, with a
wrong key 401.

## Status

Active development with live VPS deployment for API + ingest services (bitcoin-light
and dogecoin watch lists). Core archival, Merkle proof, dormancy, attestation, and
EVM submission flows are implemented and covered by passing tests. The SP1 zkVM
dormancy-proof track is feature-gated and pre-production. Outstanding work is tracked
in local planning notes (``TODO.md``, not tracked) and the remaining-work plan at [`docs/superpowers/plans/2026-10-22-chrononode-remaining-work.md`](docs/superpowers/plans/2026-10-22-chrononode-remaining-work.md).

## License

MIT OR Apache-2.0
