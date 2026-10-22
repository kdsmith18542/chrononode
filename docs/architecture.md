# ChronoNode Architecture

## Overview

One Rust workspace, 12 member crates plus one excluded guest program. The split is
deliberate: `chrononode-core` holds every trait, model, and proof algorithm with no
I/O, so adapters and storage backends are leaf crates that can be added without
touching core.

```text
chrononode-core              # models (ChronoBlock/ChronoTx/ChronoEvent), traits,
                             # Merkle proofs, signing, dormancy, evidence, policy, config
chrononode-cli               # the binary: CLI, HTTP API, storage backends, index,
                             # archive pipeline, verification, attestation, EVM submitter
chrononode-sdk               # async Rust client SDK (Python SDK lives in sdk/python)
chrononode-adapter-sdk       # adapter registry, retry/backoff helpers
chrononode-adapter-mock      # deterministic test chain
chrononode-adapter-baals     # BaaLS JSON-RPC (reference chain)
chrononode-adapter-localfile # local JSON file import
chrononode-adapter-bitcoin   # bitcoind JSON-RPC (full node)
chrononode-adapter-bitcoin-light  # Esplora/Blockstream REST
chrononode-adapter-doge      # BlockCypher REST
chrononode-adapter-ethereum  # Ethereum JSON-RPC
chrononode-adapter-luckylode # verusd-family JSON-RPC (EmberHash)
chrononode-zkvm-program      # SP1 guest — workspace-excluded, runs inside the zkVM
```

## Runtime Topology

Two long-running processes, one VPS, split so each can move to its own node later:

```text
chrononode ingest --follow   # archives new blocks continuously
chrononode serve             # REST + GraphQL + JSON-RPC API on :8080
~/.local/share/chrononode/   # config, keypair, SQLite index, local_fs storage
```

Mutations over HTTP require an API key; without one the server starts with mutating
endpoints returning 503. Server settings resolve as CLI flag > environment variable >
`config.toml` > default; `config.toml` lives next to the operator key in the data
directory and carries `[api]`, `[api.rate_limiting]`, `[storage]`, `[index]`,
`[logging]`, `[metrics]`, `[dormancy]`, `[attestation]`, `[zkvm]`, `[repair]`,
`[pruning]`, and `[adapters.<chain>]`.

## Data Flow

```text
ChainAdapter.fetch_block(height)
  -> ChronoBlock (canonical model)
  -> archive::serializer::serialize_block   # protobuf (prost) -> zstd, 1-byte framing
  -> StorageBackend.put                     # local_fs | ipfs | pinata | arweave | s3 | fallback
  -> SQLite/PostgreSQL index insert         # chain, height, hash, backend, pointer, merkle_root
  -> CheckpointBuilder every N blocks       # Merkle root + ed25519 signature (default N=1000)
  -> optional Arweave / on-chain anchor
  -> HTTP API: block + Merkle inclusion proof; client verifies against checkpoint root
```

Failure handling: a block that fails verification is re-fetched from the source chain
and re-pinned (`repair` policies: `skip`, `refetch`, `refetch-and-replace`, set in
`[repair] policy`). API rate limiting is a token bucket; list endpoints paginate via
`page`/`per_page`.

## Key Traits

- `ChainAdapter` — fetch blocks from any network (`chain.rs`)
- `ChainEvidenceAdapter` — dormancy/activity evidence for watched addresses
- `AddressEvidenceAdapter` — address summaries, tx history, transfer evidence
- `StorageBackend` — content-addressed put/get/head/health
- `TxLookupBackend` — tx lookup for evidence verification

## Verification Model

Merkle inclusion proofs over per-1000-block checkpoints, signed by the operator
ed25519 keypair. Leaf format, tree rules, and proof JSON: `docs/proof-model.md`.
Optional SP1 Groth16 proofs exist only for the dormancy-oracle track
(`--features zkvm`): `docs/ChronoNode_v2_Efficiency_Spec.md` §7.

## Related Docs

- `ChronoNode_v2_Efficiency_Spec.md` — the v2 architecture and status (start here)
- `proof-model.md` — leaf/tree/proof formats
- `adapter-authoring.md` — adding a chain adapter
- `baals-integration.md` — BaaLS wire protocol
- `integration.md` — Resurgence dormancy pipeline
- `operations.md` — deployment, systemd, docker, monitoring
