# ChronoNode → Resurgence Integration Guide

## Architecture
```
User registers BTC wallet in NonEvmStakingPool (on Arbitrum)
    ↓
ChronoNode watches address for dormancy (5-year threshold)
    ↓
Dormancy detected → ed25519-signed proof generated
    ↓
BaaLS node attests proof → stores on BaaLS chain
    ↓
BaaLS operator submits to RewardDistributor on Arbitrum
    ↓
RESURGE minted to staker
```

## Quick Start (Local Testnet)

### 1. ChronoNode Setup
```bash
# Build
cargo build --release

# Create config
mkdir -p ~/.local/share/chrononode/data/bitcoin
cp config/chrononode.toml.example ~/.local/share/chrononode/config.toml

# Generate operator keypair (ed25519)
chrononode init

# Import watch list
chrononode watch import --chain bitcoin --file config/watchlist-bitcoin.txt
chrononode watch import --chain dogecoin --file config/watchlist-dogecoin.txt
```

### 2. Run Dormancy Scan
```bash
# Scan Bitcoin addresses (uses Blockstream light adapter by default)
chrononode dormancy scan --chain bitcoin

# Scan Dogecoin addresses
chrononode dormancy scan --chain dogecoin

# Scan with specific current height (useful for testing)
chrononode dormancy scan --chain bitcoin --current-height 550000
```

### 3. Configure Attestation

Edit `~/.local/share/chrononode/config.toml`:
```toml
[attestation]
baals_api_url = "http://198.71.49.148:18080"
baals_key_path = "/etc/chrononode/baals.key"
auto_submit = true
evm_rpc_url = "https://sepolia-rollup.arbitrum.io/rpc"
evm_contract_address = "0x..."  # RewardDistributor address
```

### 4. Start API Server
```bash
# Serve API on port 8080
chrononode serve --chain bitcoin --port 8080 --api-key your-secret

# Or use systemd (after deployment):
sudo systemctl enable --now chrononode-ingest@bitcoin
sudo systemctl enable --now chrononode-api@bitcoin
```

### 5. Manual Attestation (REST API)
```bash
# Check dormancy status for an address (public)
curl http://localhost:8080/v1/chains/bitcoin/addresses/1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa/dormancy

# Get signed dormancy proof (API-key protected)
curl -H "X-API-Key: your-secret" \
  http://localhost:8080/v1/chains/bitcoin/addresses/1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa/dormancy/proof

# Manually submit attestation to BaaLS (API-key protected)
curl -X POST http://localhost:8080/v1/attestations/submit \
  -H "Content-Type: application/json" \
  -H "X-API-Key: your-secret" \
  -d '{"chain_id": "bitcoin", "address": "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa"}'

# Prometheus metrics (public unless [metrics] enabled = false)
curl http://localhost:8080/metrics
```

Mutating endpoints (and `.../dormancy/proof`) need the `X-API-Key` header. If the
server has no API key configured they answer `503`; with a wrong key, `401`.

## Contract Wiring (after deploy)

Once RewardDistributor and NonEvmStakingPool are deployed to Arbitrum Sepolia:

```bash
# Export addresses from deploy output
export REWARD_DISTRIBUTOR=0x...
export NON_EVM_POOL=0x...
export BAALS_OPERATOR=0x...

# 1. Set reward per dormancy attestation (1000 RESURGE)
cast send $REWARD_DISTRIBUTOR \
  "setNonEvmRewardAmount(uint256)" 1000000000000000000000 \
  --rpc-url $ARBITRUM_SEPOLIA_RPC \
  --account timelock

# 2. Authorize BaaLS operator
DORMANCY_ROLE=$(cast keccak "DORMANCY_ORACLE_ROLE")
cast send $REWARD_DISTRIBUTOR \
  "grantRole(bytes32,address)" $DORMANCY_ROLE $BAALS_OPERATOR \
  --rpc-url $ARBITRUM_SEPOLIA_RPC \
  --account timelock

# 3. Verify
cast call $REWARD_DISTRIBUTOR \
  "hasRole(bytes32,address)" $DORMANCY_ROLE $BAALS_OPERATOR
# Expected: 0x00...01 (true)

# 4. Register a test wallet
cast send $NON_EVM_POOL \
  "registerWallet(bytes32,string)" \
  0x626974636f696e0000000000000000000000000000000000000000000000000000 \
  "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa" \
  --rpc-url $ARBITRUM_SEPOLIA_RPC

# 5. Submit dormancy proof as operator
STAKER=$(cast call $NON_EVM_POOL \
  "getStaker(bytes32,string)" \
  0x626974636f696e0000000000000000000000000000000000000000000000000000 \
  "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa")

cast send $REWARD_DISTRIBUTOR \
  "submitDormancyProof(bytes32,address,uint256,uint256,uint256,bytes32,bytes)" \
  0x626974636f696e0000000000000000000000000000000000000000000000000000 \
  $STAKER \
  500000 526280 262800 \
  0x0000000000000000000000000000000000000000000000000000000000000000 \
  0x \
  --rpc-url $ARBITRUM_SEPOLIA_RPC \
  --account oracle
```

## Key Commands Reference

| Command | Description |
|---------|-------------|
| `chrononode watch add --chain bitcoin --address <addr> --label <lbl>` | Watch one address |
| `chrononode watch import --chain bitcoin --file <path>` | Bulk import |
| `chrononode watch list --chain bitcoin` | List watched |
| `chrononode dormancy scan --chain bitcoin` | Scan for dormancy |
| `chrononode dormancy status --chain bitcoin --address <addr>` | Check one |
| `chrononode serve --chain bitcoin --port 8080` | Start API |
| `chrononode ingest --chain baals --follow` | Follow BaaLS chain |

## File Layout
```
~/.local/share/chrononode/
├── config.toml              # Main config
├── operator_key             # ed25519 keypair (generated by chrononode init)
├── artifact_pointers.json   # Artifact registry (API-submitted artifacts)
└── data/
    ├── bitcoin/
    │   ├── index.db         # SQLite: watched_addresses, address_activity, dormancy_index, attestations
    │   └── <sha256>         # Archived block payloads (local_fs backend, one file per block)
    └── dogecoin/
        ├── index.db
        └── <sha256>
```

Set `CHRONONODE_DATA_DIR` to relocate the whole tree, or `[storage] base_path` /
`[index] db_path` in `config.toml` to relocate the per-chain data and index
directories independently.
