# Operations Guide

## Deployment Modes

### Single VPS (recommended starting point)

Run ChronoNode as two long-running services on the same VPS:
- `ingest` service: continuously archives new blocks.
- `api` service: serves queries and proofs from the local index/storage.

This matches the current scalable topology and lets you move either service to another VPS later.

### Easy Scale-Out Path

When traffic grows:
- Keep `chrononode-api` on VPS-A.
- Move `chrononode-ingest` to VPS-B.
- Keep storage backend configuration stable (`local_fs`, `ipfs`, or `pinata`).

## Docker (single VPS)

```bash
docker compose up -d
```

This starts:
- `chrononode-ingest` (follow mode)
- `chrononode-api` on port `8080`

Optional: run local IPFS on the same VPS:

```bash
docker compose --profile ipfs up -d
```

## IPFS-first (stateless) deployment

The v2 model keeps only CID pointers locally; raw blocks live in content-addressed
storage. The default `local_fs` backend keeps every block on the VPS disk — fine for
small chains, but it is *not* the stateless configuration. To run pointer-only:

```bash
CHRONONODE_STORAGE_BACKEND=ipfs \
CHRONONODE_IPFS_API_URL=http://127.0.0.1:5001 \
chrononode ingest --chain luckylode --follow
```

or with Pinata instead of a local node (`CHRONONODE_STORAGE_BACKEND=pinata` +
`CHRONONODE_PINATA_JWT`). Effects:

- Disk usage drops to the SQLite index (~64 bytes/block of pointers) + cache.
- Query latency now depends on the IPFS/Pinata fetch; the local `CacheLayer`
  absorbs hot blocks.
- Losing the node is survivable: the index + CIDs are enough to re-fetch
  everything and re-verify against Merkle checkpoints.
- Reorg/repair flows re-pin rather than rewrite local files.

Use `CHRONONODE_STORAGE_BACKEND=fallback` (primary `local_fs` + secondary `ipfs`)
when migrating an existing archive off local disk. The secondary can be switched
with `CHRONONODE_FALLBACK_SECONDARY=pinata`. Writes land on the primary and are
mirrored to the secondary; reads fall through to the secondary on a primary miss.

## Systemd (single VPS)

ChronoNode includes production-ready unit templates under:

```text
deploy/systemd/
```

Quick install flow:

```bash
# 1) Build and install binary
cargo build --release --workspace
sudo install -m 0755 target/release/chrononode-cli /usr/local/bin/chrononode

# 2) Create service user/dirs
sudo useradd --system --home /var/lib/chrononode --create-home --shell /usr/sbin/nologin chrononode || true
sudo install -d -m 0750 -o chrononode -g chrononode /etc/chrononode /var/lib/chrononode

# 3) Configure environment
sudo cp config/chrononode.env.example /etc/chrononode/chrononode.env
sudo chown root:chrononode /etc/chrononode/chrononode.env
sudo chmod 0640 /etc/chrononode/chrononode.env

# 4) Install units
sudo cp deploy/systemd/chrononode-ingest@.service /etc/systemd/system/
sudo cp deploy/systemd/chrononode-api@.service /etc/systemd/system/
sudo cp deploy/systemd/chrononode-anchor@.service /etc/systemd/system/
sudo cp deploy/systemd/chrononode-anchor@.timer /etc/systemd/system/
sudo cp deploy/systemd/chrononode-dormancy-scan@.service /etc/systemd/system/
sudo cp deploy/systemd/chrononode-dormancy-scan@.timer /etc/systemd/system/
sudo systemctl daemon-reload

# 5) Start chain instance (mock example)
sudo systemctl enable --now chrononode-ingest@mock.service
sudo systemctl enable --now chrononode-api@mock.service
```

Weekly Arweave anchoring and the 6-hourly dormancy scan are enabled with timers:

```bash
sudo systemctl enable --now chrononode-anchor@mock.timer
sudo systemctl enable --now chrononode-dormancy-scan@mock.timer
```

For a real chain, replace `mock` with `baals` (or another adapter ID).

## Manual Runtime

```bash
# Initialize
chrononode init

# Ingest loop
chrononode ingest --chain mock --from 0 --follow

# API server (serves real pipeline data for selected chain)
chrononode serve --chain mock --port 8080 --rate-limit 100
```

## Resurgence Wiring (Operational)

Use the deploy scripts to complete one-time wiring tasks in each environment.

### 1) Authorize ChronoNode Oracle in RewardDistributor

```bash
export REWARD_DISTRIBUTOR=0x...
export CHRONONODE_ORACLE_ADDRESS=0x...
export ARBITRUM_SEPOLIA_RPC=https://sepolia-rollup.arbitrum.io/rpc
# Optional, defaults to "timelock"
export TIMELOCK_ACCOUNT=timelock

./deploy/scripts/authorize-dormancy-oracle.sh
```

### 2) Bootstrap BTC/DOGE Watch Lists

```bash
# Uses config/watchlist-bitcoin.txt and config/watchlist-dogecoin.txt by default
./deploy/scripts/import-watchlists.sh
```

Optional overrides:

```bash
export CHRONONODE_BIN=chrononode
export BTC_WATCHLIST_FILE=/path/to/watchlist-bitcoin.txt
export DOGE_WATCHLIST_FILE=/path/to/watchlist-dogecoin.txt
./deploy/scripts/import-watchlists.sh
```

## Runtime Configuration

Environment variables:

```bash
# Storage backend
CHRONONODE_STORAGE_BACKEND=local_fs    # or ipfs or pinata

# IPFS
CHRONONODE_IPFS_API_URL=http://127.0.0.1:5001

# Pinata
CHRONONODE_PINATA_JWT=...
CHRONONODE_PINATA_API_BASE=https://api.pinata.cloud
CHRONONODE_PINATA_GATEWAY_BASE=https://gateway.pinata.cloud

# API auth (optional)
CHRONONODE_API_KEY=...

# Fallback storage: secondary backend (ipfs by default)
CHRONONODE_FALLBACK_SECONDARY=ipfs

# Operator ed25519 key (hex) — overrides the key in the data directory
CHRONONODE_OPERATOR_KEY=...
```

The same settings can live in `config.toml` next to the operator key
(`$CHRONONODE_DATA_DIR/config.toml`); the CLI flag wins over the environment
variable, which wins over the config file. See
`config/chrononode.toml.example` for the full set of keys — every key in that
file is read by the binary.

## Monitoring

Prometheus-style metrics are exposed at:

```text
/metrics
```

Health endpoint:

```text
/health
```

Systemd logs:

```bash
sudo journalctl -u chrononode-ingest@mock.service -f
sudo journalctl -u chrononode-api@mock.service -f
```

## Backup

Use CLI backup/restore for the SQLite index:

```bash
chrononode backup --chain mock --out /backup/index-mock.db
chrononode restore --chain mock --from /backup/index-mock.db
```

Also back up the storage directory for `local_fs` backend:

```bash
# default interactive path (when XDG_DATA_HOME is not set):
~/.local/share/chrononode/data/<chain>/

# systemd template path (XDG_DATA_HOME=/var/lib):
/var/lib/chrononode/data/<chain>/
```

## zk v2 activity index and checkpoint proof (2026-12-14)

`chrononode-cli` maintains the persistent sparse activity tree in
`<data_dir>/<chain>/activity_index.json` and produces checkpoint-anchored v2 proofs:

```bash
# Build/advance the index from archived blocks (or --refresh to re-read provider blocks with
# prevout input addresses; --reset --from <height> rebuilds from scratch). The index is
# persisted every --flush-every blocks (default 1000) and once at completion with the cached
# SMT root; --flush-every 10000 reduces full-file JSON rewrites during large historical backfills.
CHRONONODE_DATA_DIR=/var/lib/chrononode-zk \
  chrononode-cli index-activity --chain bitcoin --from 980044 --to 980056 --refresh --reset

# checkpoint-publish --out writes newly signed checkpoints atomically; when a run skips because
# the latest BaaLS checkpoint is younger than --min-interval-seconds, it refreshes --out from
# GET /api/v1/oracle/checkpoint/latest/<chain> so local evidence never lags BaaLS.

# Produce a v2 proof, fetch/EIP-712-attach the signed checkpoint from BaaLS, and POST it to
# BaaLS /api/v1/oracle/attest so the separate EVMSubmitter loop submits submitZkDormancyClaimV2.
CHRONONODE_DATA_DIR=/var/lib/chrononode-zk \
CHRONONODE_SP1_ELF_V2=/var/lib/chrononode-zk/chrononode-dormancy-v2 \
  chrononode-cli prove --chain bitcoin --address <bitcoin-address> \
  --recipient <evm-address> --zkvm sp1v2 --out /tmp/zk-v2.json --submit
```

The v2 prover uses only the stored SMT proof and the tip block hash; it refuses to fetch the
dormancy window. The BaaLS checkpoint endpoint is loopback-only and requires
`BAALS_CHECKPOINT_VERIFIER`, `BAALS_CHECKPOINT_CHAIN_ID`, and either the separate
`BAALS_CHECKPOINT_PRIVATE_KEY` (EOA mode) or the Safe mode variables
`BAALS_CHECKPOINT_SAFE_ADDRESS` plus at least two `BAALS_CHECKPOINT_SAFE_OWNER_KEYS`.

Esplora pagination stops at the header `tx_count` and captures `vin[].prevout` addresses.
`CHRONONODE_ESPLORA_PAGE_DELAY_MS` (default 250) paces pages to avoid public-endpoint HTTP 429.

### Local Bitcoin Core RPC instead of public Esplora

`[adapters.bitcoin-light]` also supports `mode = "rpc"` with `rpc_url` (basic auth or API-key
headers). In RPC mode the block fetcher calls `getblock <hash> 3`, which includes
`vin[].prevout.scriptPubKey.address(es)` for unpruned blocks; `index-activity` consumes that
prevout data exactly like Esplora's `scriptpubkey_address`. For historical backfill and the v2
dormancy index use an **unpruned** Bitcoin Core node (`prune=0`, `blocksonly=1` is fine) so
prevout metadata is available for every block. Standard address-evidence commands still use the
Esplora REST methods, so keep an Esplora endpoint as a fallback or query the local activity index
directly. A pruned node can serve recent-block prevouts only and cannot replace a full archive.
