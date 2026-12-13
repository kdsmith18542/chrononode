# Systemd Deployment

These units run ChronoNode as services per chain:

- `chrononode-ingest@<chain>.service` — continuous block ingestion
- `chrononode-api@<chain>.service` — HTTP API server
- `chrononode-anchor@<chain>.timer` — weekly Arweave checkpoint anchoring
- `chrononode-dormancy-scan@<chain>.timer` — dormancy scan every 6 hours

Non-templated units (single chain, e.g. `baals`):

- `chrononode-ingest.service` — continuous block ingestion
- `chrononode-api.service` — HTTP API server
- `chrononode.target` — pulls in both of the above

Example chain IDs (luckylode-first; baals on hold):
- `luckylode`
- `mock`
- `bitcoin` (maps to the bitcoin-light Esplora adapter)
- `dogecoin`
- `baals` (on hold)

## Prerequisites

1. Binary installed at `/usr/local/bin/chrononode-cli`
2. Config at `/etc/chrononode/config.toml` (copy from `config/chrononode.toml.example`)
3. Operator key at `/etc/chrononode/operator_key` (generated via `chrononode init`)
4. BaaLS signing key at `/etc/chrononode/baals.key` (32 bytes raw ed25519 seed)
5. Watch lists imported:
   ```bash
   chrononode-cli watch import --chain bitcoin --file config/watchlist-bitcoin.txt
   chrononode-cli watch import --chain dogecoin --file config/watchlist-dogecoin.txt
   ```
   When the archive starts near the tip instead of genesis, backfill the last
   activity for each watched address so the first dormancy scan is meaningful:
   ```bash
   python3 scripts/seed_watch_activity.py \
     --db /var/lib/chrononode/data/bitcoin/index.db --chain bitcoin
   python3 scripts/seed_watch_activity.py \
     --db /var/lib/chrononode/data/dogecoin/index.db --chain dogecoin
   ```
   The script writes the same `address_activity` row as the ingest pipeline,
   keeps the newest height, and is safe to re-run. It is a provider-assisted
   backfill, not a substitute for the archive.
6. Optional DOGE API token for higher BlockCypher limits:
   ```bash
   echo 'CHRONONODE_DOGE_API_TOKEN=replace-with-token' | sudo tee -a /etc/chrononode/evm.env
   sudo chmod 600 /etc/chrononode/evm.env
   ```
7. Alternative BTC provider (recommended when Esplora endpoints are rate-limited):
   set `[adapters.bitcoin-light] mode = "rpc"` and `rpc_url` in config, then restart ingest.
8. Alternative DOGE provider (recommended when BlockCypher is rate-limited):
   set `[adapters.dogecoin] mode = "rpc"` and `rpc_url` in config, then restart ingest.

## Install

```bash
# Binary
sudo install -m 0755 target/release/chrononode-cli /usr/local/bin/chrononode-cli

# User + dirs
sudo useradd --system --home /var/lib/chrononode --create-home --shell /usr/sbin/nologin chrononode || true
sudo install -d -m 0750 -o chrononode -g chrononode /etc/chrononode
sudo install -d -m 0750 -o chrononode -g chrononode /var/lib/chrononode

# Config
sudo cp config/chrononode.toml.example /etc/chrononode/config.toml
sudo chown chrononode:chrononode /etc/chrononode/config.toml
sudo chmod 0640 /etc/chrononode/config.toml

# Units
sudo cp deploy/systemd/chrononode-ingest@.service /etc/systemd/system/
sudo cp deploy/systemd/chrononode-api@.service /etc/systemd/system/
sudo cp deploy/systemd/chrononode-anchor@.service /etc/systemd/system/
sudo cp deploy/systemd/chrononode-anchor@.timer /etc/systemd/system/
sudo cp deploy/systemd/chrononode-dormancy-scan@.service /etc/systemd/system/
sudo cp deploy/systemd/chrononode-dormancy-scan@.timer /etc/systemd/system/
sudo cp deploy/systemd/chrononode.target /etc/systemd/system/
sudo systemctl daemon-reload

# Enable (luckylode-first; baals on hold)
sudo systemctl enable --now chrononode-ingest@luckylode.service
sudo systemctl enable --now chrononode-ingest@bitcoin.service
sudo systemctl enable --now chrononode-ingest@dogecoin.service
sudo systemctl enable --now chrononode-api@luckylode.service
sudo systemctl enable --now chrononode-api@bitcoin.service
sudo systemctl enable --now chrononode-anchor@luckylode.timer
sudo systemctl enable --now chrononode-anchor@bitcoin.timer
sudo systemctl enable --now chrononode-anchor@dogecoin.timer
sudo systemctl enable --now chrononode-dormancy-scan@luckylode.timer
sudo systemctl enable --now chrononode-dormancy-scan@bitcoin.timer
sudo systemctl enable --now chrononode-dormancy-scan@dogecoin.timer
```

## Operations

```bash
sudo systemctl status chrononode-ingest@baals.service
sudo systemctl status chrononode-ingest@bitcoin.service
sudo systemctl status chrononode-ingest@dogecoin.service
sudo systemctl status chrononode-api@baals.service
sudo systemctl status chrononode-anchor@bitcoin.timer
sudo systemctl status chrononode-dormancy-scan@bitcoin.timer
sudo journalctl -u chrononode-ingest@baals.service -f
sudo journalctl -u chrononode-api@baals.service -f
sudo journalctl -u chrononode-anchor@bitcoin.service -f
sudo journalctl -u chrononode-dormancy-scan@bitcoin.service -f
```

## Data paths
```
/var/lib/chrononode/data/<chain>/index.db     # SQLite index
/var/lib/chrononode/data/<chain>/<hash>       # Archived block data (local_fs backend)
/var/lib/chrononode/config.toml               # Alternative config location
```

## Scale-out
- Move `chrononode-ingest@<chain>` to another VPS when needed
- Keep `chrononode-api@<chain>` on the API-facing node
- Same unit files, env layout

## See Also
- `docs/integration.md` — full ChronoNode → Resurgence integration guide
- `config/chrononode.toml.example` — config reference with `[dormancy]` and `[attestation]` sections
