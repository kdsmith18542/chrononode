# ChronoNode v2.0 — Specification

**Version**: 2.0
**Date**: May 2026
**Status**: Living spec — describes the deployed system, not a proposal.

ChronoNode v2.0 is a single-node, verifiable archival layer. It stores blockchain
history in decentralized storage, keeps only pointer metadata locally, and serves
queries with Merkle inclusion proofs. This document supersedes `CN2SPEC.md` (draft,
removed) and sections of the v1 blueprint. Where this document and the code differ,
the code is correct — open an issue against this file.

**Supersedes**: Sections 2.3, 4.2, 5, 6, 7 of `ChronoNodePB.md` (ZK-SNARKs, $CHN
token, Consensus Layer). The Rust stack, API design, observability, and testing
sections of `ChronoNodeTB.md` remain the implementation backbone.

---

## 1. The Pivot

v1.x assumed a decentralized network of incentivized operators running ZK-provers, a
consensus chain, and a native token. That architecture requires a team, funding, and a
launched network before it delivers any value.

v2.0 changes the model from **hosting data** to **verifying pointers**:

| Concept | v1.x | v2.0 |
|--------|------|------|
| Storage | Full chain history on operator SSDs | Raw blocks in IPFS/Arweave; local index holds 64-byte pointers |
| Verification | ZK-SNARKs for state transitions | Merkle inclusion proofs (implemented today) |
| Economics | $CHN token, DAO, staking, slashing | VPS + pay-as-you-go pinning |
| Network | Decentralized operators | One node; federation later |
| Multi-chain | BTC + ETH + Solana from day one | BaaLS first; chains added as adapter crates |
| Budget | $200–500/mo operator hardware | $28–33/mo |

An optional second track exists for app-ledger use cases (the Resurgence dormancy
oracle, §7): it produces SP1 Groth16 zkVM proofs. It is additive — archival
verification remains Merkle-based, per §4.4.

## 2. Architecture

Four layers, implemented as crates in one Rust workspace:

```
┌──────────────────────────────────────────────────────────────┐
│ LAYER 4: Query API Gateway      (chrononode-cli/src/api/)     │
│ REST + GraphQL + JSON-RPC. Merkle proofs in responses.        │
├──────────────────────────────────────────────────────────────┤
│ LAYER 3: Metadata Index         (chrononode-cli/src/index/)   │
│ SQLite (default) / PostgreSQL. {chain, height, hash → CID}.   │
├──────────────────────────────────────────────────────────────┤
│ LAYER 2: Cold Storage Gateway   (chrononode-cli/src/storage/) │
│ local_fs, IPFS, Pinata, Arweave (Irys), S3, fallback.         │
├──────────────────────────────────────────────────────────────┤
│ LAYER 1: Chain Ingestion (CAC)  (chrononode-adapter-*/)       │
│ JSON-RPC / REST adapters → ChronoBlock → protobuf+zstd.       │
└──────────────────────────────────────────────────────────────┘
```

### 2.1 Layer 1: Chain Ingestion (CAC)

Each supported chain is an adapter crate implementing the `ChainAdapter` trait from
`chrononode-core` (`chain_id`, `display_name`, `block_model`, `hash_algorithm`,
`latest_height`, `fetch_block`, `fetch_block_by_hash`; `fetch_range` has a default
implementation). See `docs/adapter-authoring.md`.

One archive cycle per block:

1. **Fetch** the block via the adapter into the canonical `ChronoBlock` model.
2. **Serialize** to Protobuf, then zstd-compress (§6).
3. **Store** the bytes in the configured `StorageBackend`; receive a storage pointer
   (content hash / CID).
4. **Index** `{chain_id, height, block_hash, backend, pointer, merkle_root}` in SQLite.
5. **Checkpoint** — every `checkpoint_size` blocks (default 1000) a Merkle root is
   computed over the range and signed by the operator keypair.

### 2.2 Layer 2: Cold Storage Gateway

`StorageBackend` implementations (feature/env-selectable via
`CHRONONODE_STORAGE_BACKEND`):

| Backend | Role |
|---------|------|
| `local_fs` | Default. Content-addressed files under the data dir. |
| `ipfs` | Active retrieval; self-hosted node. |
| `pinata` | Managed IPFS pinning. |
| `arweave` | Permanent pins via Irys HTTP API; used for checkpoint anchoring. |
| `s3` | S3-compatible object storage. |
| `fallback` | Primary `local_fs` + secondary remote (`ipfs` by default, `CHRONONODE_FALLBACK_SECONDARY=pinata` to change). Writes go to the primary and are mirrored to the secondary; reads fall through on a primary miss. |

If a stored block fails integrity checks, the pipeline re-fetches from the source
chain and re-pins (`chrononode repair`, repair policies in config).

### 2.3 Layer 3: Metadata Index

SQLite is the primary index and holds all pointer metadata; PostgreSQL is available
for structured/recent-data queries (`CHRONONODE_INDEX_BACKEND=postgres`). The
`mongodb` and `scylla` values are compatibility aliases: unless compiled with that
feature they resolve to SQLite. When the feature *is* compiled in, the native backend
is not wired yet and the node falls back to SQLite only when
`CHRONONODE_ALLOW_INDEX_FALLBACK=1` is set (otherwise it fails loudly).

Storage math: ~64 bytes of pointers per block. 10M blocks ≈ 640 MB of index — fits
any VPS. Note that with `local_fs` (the default) the node still holds raw block bytes
on the same disk; running IPFS/Pinata/S3 as the backend is what realizes the
"stores nothing" model.

### 2.4 Layer 4: Query API Gateway

- **REST** — blocks, ranges, proofs, checkpoints, txs, events, address evidence
- **GraphQL** — `/graphql` with GraphiQL playground
- **JSON-RPC** — `/rpc` (jsonrpsee)
- **OpenAPI** — Swagger UI at `/api-docs`
- **Ops** — `/health`, `/metrics` (Prometheus)

Every proof response carries a Merkle inclusion proof the client can verify against
the signed checkpoint root (§4). Rate limiting (token bucket), API-key auth for
mutating endpoints, and `page`/`per_page` pagination are implemented.

Server knobs resolve as **CLI flag > environment variable > `config.toml` > default**:
`config.toml` lives next to the operator key in the data directory
(`$CHRONONODE_DATA_DIR/config.toml`) and is read for `[api]`, `[api.rate_limiting]`,
`[storage]`, `[index]`, `[logging]`, `[metrics]`, `[dormancy]`, `[attestation]`,
`[zkvm]`, `[repair]`, `[pruning]`, and `[adapters.<chain>]`.

gRPC was specified for v1 internal traffic and is **not implemented**; the single-node
deployment does not need it.

## 3. Data Flow: End-to-End

```
Adapter (baals / bitcoin-light / doge / …)
   │  JSON-RPC or REST
   ▼
ChronoBlock (canonical model)
   │  serialize_block(): protobuf → zstd(3), 1-byte framing header
   ▼
StorageBackend.put()  ──► content hash / CID  ──► SQLite index row
   │                                                  (backend, pointer, merkle_root)
   ▼                                                  │
every N blocks (default 1000) ◄───────────────────────┘
   │
   ▼
CheckpointBuilder ──► Merkle root + ed25519 signature ──► stored, optionally anchored
                                                        to Arweave / on-chain tx hash

User query ──► index lookup ──► storage fetch ──► block + Merkle proof ──► client verifies
```

## 4. Verification Strategy

### 4.1 Merkle Proofs

Every `checkpoint_size` blocks (default 1000), the node computes a Merkle root over
the block hashes in the range:

- Leaf hash: SHA-256 over a length-prefixed domain-separated encoding
  (`chrononode:v1:block` tag, chain_id, height, block_hash, storage backend, storage
  pointer) — see `docs/proof-model.md`.
- Tree: standard binary Merkle tree; odd levels duplicate the last node.
- The checkpoint root is signed by the operator's ed25519 keypair
  (`chrononode init` generates it) so clients can distinguish a genuine checkpoint
  from a fabricated one.

A block query returns the block data, the inclusion proof, and the checkpoint root;
verification is `MerkleProof.verify(leaf, root)` locally.

### 4.2 Checkpoint Anchoring

Checkpoints can be anchored externally for historical verifiability: uploaded to
Arweave (via Irys) with the TX id stored in the `checkpoint_anchors` table, or
referenced by an on-chain transaction hash. A systemd timer performs weekly
idempotent anchoring of the latest checkpoint.

### 4.3 Why Merkle, Not ZK-SNARKs

| Factor | ZK-SNARKs | Merkle |
|--------|-----------|--------|
| Implementation cost | 6–12 months specialized crypto | Standard library call |
| Generation cost | Heavy CPU/GPU, minutes | Effectively free (SHA-256) |
| Proof size | ~200 bytes (Groth16) | ~1 KB per 1,000-leaf tree |
| Verification | ~3 ms | ~0.01 ms |
| Trusted setup | Yes (Groth16) | No |
| Sufficient for archival | Yes | Yes — Bitcoin-SPV-grade security |

### 4.4 ZK Path (Implemented Only for the Dormancy Track)

The v2 archival layer does not use ZK proofs. The one exception is the SP1 Groth16
track built for the Resurgence dormancy oracle (§7): an SP1 guest program proves
dormancy-window arithmetic, enabling trustless on-chain minting without a trusted
oracle key. It is feature-gated (`--features zkvm`), not part of CI, and not yet
production-deployed. General-purpose ZK state proofs remain Future Research.

## 5. Multi-Chain Support

Chains are adapter crates. Registered adapters (`chrononode adapters`):

| Adapter | Chain | Source | Block model |
|---------|-------|--------|-------------|
| `mock` | mock | deterministic, testing | — |
| `baals` | baals | BaaLS JSON-RPC | app-ledger |
| `localfile` | local-file | local JSON files | — |
| `bitcoin` | bitcoin | bitcoind JSON-RPC (full node) | UTXO |
| `bitcoin-light` | bitcoin | Esplora/Blockstream REST | UTXO |
| `doge` | dogecoin | BlockCypher REST | UTXO |
| `ethereum` | ethereum | Ethereum JSON-RPC | account |
| `luckylode` | luckylode | verusd-family JSON-RPC (EmberHash) | UTXO |

Chains beyond this list are added by writing an adapter crate — no core changes
(`docs/adapter-authoring.md`). **Development focus: `luckylode` and `baals`** — the
ecosystem chains. BTC/DOGE remain the production dormancy-oracle path (28 BTC + 5
DOGE watched addresses); other adapters are frozen as-is.

## 6. Wire Format

Blocks are stored as Protobuf + zstd, not JSON. Schema: `proto/chrononode.proto`.

```protobuf
syntax = "proto3";
package chrononode.v1;

message ChronoBlock {
  uint32 schema_version = 1;      // 1
  string chain_id = 2;
  uint64 height = 3;
  bytes block_hash = 4;
  bytes prev_hash = 5;
  uint64 timestamp = 6;
  string block_model = 7;         // "Utxo" | "Account" | …
  string hash_algorithm = 8;      // "sha256" | "emberhash" | …
  repeated ChronoTx transactions = 9;
  repeated ChronoEvent events = 10;
  bytes extra_data = 11;          // chain-specific JSON
}

message ChronoTx {
  bytes tx_hash = 1; bytes sender = 2; bytes recipient = 3;
  uint64 amount = 4; uint64 nonce = 5;
  bytes payload = 6; uint64 gas_limit = 7; uint64 gas_used = 8;
  bytes extra_data = 9;
}

message ChronoEvent {
  string event_type = 1; bytes emitter = 2;
  uint64 tx_index = 3; uint64 event_index = 4; bytes payload = 5;
}
```

Framing: `[0x00]` + protobuf bytes, or `[0x01]` + zstd(protobuf, level 3). The byte
is a compression flag; deserialization branches on it (`archive/serializer.rs`).
`ChronoBlock` is content-addressed by its hash — identical blocks deduplicate
automatically.

## 7. Dormancy Oracle Track (Add-On)

ChronoNode also runs a live dormancy oracle for the Resurgence protocol — an
app-ledger use case that reuses the archival pipeline:

```
Watch list ─► activity index ─► dormancy scan (threshold per chain)
   ─► DormancyProof (ed25519-signed, production path)
      └─ SP1 Groth16 proof (--features zkvm, pre-production)
   ─► BaaLS attestation ─► EVM submitter ─► RewardDistributor (Arbitrum Sepolia)
```

Production path (verified end-to-end 2026-05-24): ed25519-signed proofs attested on
BaaLS and submitted to `RewardDistributor.submitDormancyProof()` via a trusted
oracle role. The SP1 path (`prove --zkvm sp1`, `SP1DormancyVerifier`,
`RewardDistributor.verifyAndMint()`) removes the trusted-oracle requirement but is
not yet production-deployed — see `TODO.md` and `PHASE7_SP1_OPERATIONS.md`.

This track is why an archival node carries any ZK code at all. It is not part of the
archival verification model.

## 8. Budget

Solo-operator monthly cost for one VPS:

| Component | Provider | Cost |
|-----------|----------|------|
| VPS (2 vCPU / 4 GB / 40 GB SSD) | Hetzner CX22 or equivalent | $5–7 |
| IPFS pinning | Pinata (or self-hosted → $0 + disk) | $20 |
| Arweave permanent pins | checkpoints only (~10 MB/mo) | $2–5 |
| Domain | annual | ~$1 |
| Monitoring | Grafana Cloud free tier | $0 |
| **Total** | | **$28–33** |

Self-hosting IPFS trades the $20 for ~$10–20 of VPS disk once pinned data exceeds the
free tier. A second VPS for HA adds $5–7 when uptime becomes critical.

## 9. Removed From v1.x (And Why)

| v1.x component | v2.0 disposition | Reason |
|----------------|------------------|--------|
| ZK-SNARK/STARK prover service | Removed → Future Research | Crypto expertise, GPU hardware, trusted setup |
| Consensus Layer | Removed → Future Work | Needs a token economy; overkill for single-node |
| $CHN token & tokenomics | Removed → Future Work | Legal, audit, listing, community — premature |
| DAO governance | Removed | No token, no DAO |
| Operator staking/slashing | Removed | Requires CL + token |
| Hardware acceleration (GPU/FPGA/ASIC) | Removed → Future Research | Solves a problem v2.0 doesn't have |
| Filecoin/Storj DSN | Deferred | IPFS + Arweave are sufficient |
| Cross-chain orchestration (CCIP, LayerZero) | Deferred | Needs 3+ supported chains first |

Preserved from v1.x: the Rust microservice crate layout, REST/GraphQL/JSON-RPC API
design, the `ChainAdapter` plugin pattern, PostgreSQL indexing option, the DSN
gateway abstraction, Prometheus/Grafana observability, Docker/k8s deployment, and
the property/benchmark testing stack.

## 10. Ecosystem Integration

- **BaaLS → ChronoNode**: one-way data flow. BaaLS exposes JSON-RPC; ChronoNode
  consumes it as the reference adapter. No BaaLS changes needed
  (`docs/baals-integration.md`).
- **CanvasContracts → ChronoNode**: ChronoNode archives contract deployment and
  execution history, enabling historical state for the Canvas debugger and verifiable
  "deployed at block X" proofs.
- **BaaLS community pinning (later)**: wallets could optionally pin shards of chain
  history, distributing storage at $0 marginal cost. Not required for v2.0.
- **Trellis → ChronoNode (future)**: .NET nodes as additional CAC sources; the
  Protobuf schema is language-agnostic.

## 11. Implementation Status

### Implemented

- Layer 1: 8 adapters, follow-mode ingest, repair pipeline, retry/backoff
- Layer 2: 6 storage backends incl. fallback + re-pin-on-failure
- Layer 3: SQLite + PostgreSQL index (MongoDB/Scylla aliases → SQLite)
- Layer 4: REST + GraphQL + JSON-RPC + OpenAPI, rate limiting, API-key auth, pagination
- Verification: Merkle proofs, signed checkpoints, Arweave/on-chain anchoring
- Wire format: Protobuf + zstd with versioned schema
- Dormancy oracle: watch list, dormancy scan, ed25519 proofs, BaaLS attestation,
  EVM submission (production path); SP1 Groth16 track (pre-production)
- Address evidence: archive-backed `AddressEvidenceAdapter` for the focus chains
  (`chrononode ev` + `/v1/.../evidence` on luckylode/baals via the local index),
  provider-backed for BTC/DOGE; LACE multi-source evidence layer with confidence tiers
- Ops: docker compose, systemd units + timers, Caddy, fail2ban, Prometheus metrics +
  alert rules, Grafana dashboard, k8s manifests
- SDKs: Rust (`chrononode-sdk`), Python (`sdk/python`)
- Tests: 207 workspace tests; property tests (Merkle/proof/signing invariants);
  Criterion benchmarks

### Open (see `TODO.md` for the live list)

- SP1 track: real-proof E2E on Arbitrum Sepolia; security audit; then migrate off the
  trusted `DORMANCY_ORACLE_ROLE`; ship the guest ELF in docker
- IPFS-first deployment defaults (today `local_fs` default keeps raw blocks local)
- gRPC gateway
- Federated checkpoint cross-signing (multiple operators)

## 12. Appendix A: Future Research (Not Roadmap)

- **ZK-SNARKs for state-transition proofs**: revisit when Rust ZK libraries mature and
  GPU proving is accessible. Estimate 2027+.
- **$CHN token economy**: revisit at 3+ active adapters, external users, demonstrated
  willingness to pay.
- **Decentralized operator network**: revisit when multiple independent operators
  want to run ChronoNode nodes.
- **Cross-chain data orchestration**: revisit at 3+ chains with cross-chain demand.
- **RocksDB index backend**: if index size ever outgrows SQLite's comfort zone.
