use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "chrononode",
    about = "Independent verifiable archival layer for blockchain history"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Initialize ChronoNode (create config, keypair, directories)
    Init,

    /// Show current configuration
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// Ingest blocks from a chain
    Ingest {
        /// Chain identifier (mock, baals, local-file, bitcoin, ethereum)
        #[arg(long)]
        chain: String,

        /// Start height (default: 0)
        #[arg(long, default_value_t = 0)]
        from: u64,

        /// Follow new blocks continuously
        #[arg(long, default_value_t = false)]
        follow: bool,

        /// Re-archive already-indexed blocks
        #[arg(long, default_value_t = false)]
        force: bool,

        /// Index backend to use (sqlite, postgres, mongodb, scylla)
        #[arg(long)]
        index_backend: Option<String>,
    },

    /// Query archived data
    Query {
        #[command(subcommand)]
        action: QueryAction,
    },

    /// Generate a Merkle proof for a block, or a zkVM dormancy proof
    Prove {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Block height (required for Merkle proof)
        #[arg(long)]
        height: Option<u64>,

        /// Output file for proof JSON
        #[arg(long)]
        out: Option<String>,

        /// ZKVM type to use (e.g. sp1)
        #[arg(long)]
        zkvm: Option<String>,

        /// Address to generate dormancy proof for (required for zkVM proof)
        #[arg(long)]
        address: Option<String>,

        /// EVM address that will receive the reward (required for zkVM proof; committed in the proof)
        #[arg(long)]
        recipient: Option<String>,

        /// Generate mock proof (fast execution, no cryptography)
        #[arg(long, default_value_t = false)]
        mock: bool,

        /// Submit the signed proof to BaaLS `/api/v1/oracle/attest` after generating it
        #[arg(long, default_value_t = false)]
        submit: bool,

        /// Override BaaLS API URL for checkpoint fetch/submission (default: config attestation.baals_api_url)
        #[arg(long)]
        baals_url: Option<String>,

        /// Override dormancy threshold in blocks (default: config.dormancy)
        #[arg(long)]
        threshold_blocks: Option<u64>,
    },

    /// Build/advance the persistent v2 activity SMT index from archived blocks
    #[command(name = "index-activity")]
    IndexActivity {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// First height to index (required for a new/reset index)
        #[arg(long)]
        from: Option<u64>,

        /// Last height to index (default: latest archived height)
        #[arg(long)]
        to: Option<u64>,

        /// Rebuild from provider blocks instead of archived copies (captures prevout addresses)
        #[arg(long, default_value_t = false)]
        refresh: bool,

        /// Discard any existing index and rebuild from --from
        #[arg(long, default_value_t = false)]
        reset: bool,

        /// Persist the activity index after this many blocks (final state is always persisted)
        #[arg(long, default_value_t = 1000)]
        flush_every: u64,
    },

    /// Advance the activity index to the archive tip and publish a signed checkpoint to BaaLS
    #[command(name = "checkpoint-publish")]
    CheckpointPublish {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Override BaaLS API URL (default: config attestation.baals_api_url)
        #[arg(long)]
        baals_url: Option<String>,

        /// Skip publishing when the latest checkpoint is younger than this many seconds
        #[arg(long, default_value_t = 240)]
        min_interval_seconds: u64,

        /// Publish even if the latest checkpoint is within the minimum interval
        #[arg(long, default_value_t = false)]
        force: bool,

        /// Write the signed checkpoint response JSON to this path (atomic replace)
        #[arg(long)]
        out: Option<String>,
    },

    /// Verify a proof file
    Verify {
        /// Path to proof JSON file
        proof_file: String,
    },

    /// Repair a degraded block
    Repair {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Block height
        #[arg(long)]
        height: u64,
    },

    /// Verify archive integrity for a range
    VerifyArchive {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Start height
        #[arg(long, default_value_t = 0)]
        from: u64,

        /// End height
        #[arg(long)]
        to: u64,
    },

    /// Start the HTTP API server
    Serve {
        /// Port to listen on (default: 8080, or `[api] port` in config.toml)
        #[arg(long)]
        port: Option<u16>,

        /// Default chain served by this node (mock, baals, bitcoin, ethereum)
        #[arg(long, default_value = "mock")]
        chain: String,

        /// Optional API key for authentication
        #[arg(long)]
        api_key: Option<String>,

        /// Rate limit (requests per second; default: 100, or
        /// `[api.rate_limiting] requests_per_second` in config.toml)
        #[arg(long)]
        rate_limit: Option<u64>,

        /// Index backend to use (sqlite, postgres, mongodb, scylla)
        #[arg(long)]
        index_backend: Option<String>,
    },

    /// Backup the SQLite index database
    Backup {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Output path for backup file
        #[arg(long)]
        out: String,
    },

    /// Restore the SQLite index database from a backup
    Restore {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Path to backup file
        #[arg(long)]
        from: String,
    },

    /// Show archive statistics
    Stats {
        /// Chain identifier
        #[arg(long)]
        chain: String,
    },

    /// List registered adapters
    Adapters,

    /// Create a Merkle checkpoint for a block range
    Checkpoint {
        #[command(subcommand)]
        action: CheckpointAction,
    },

    /// Dormancy detection commands
    Dormancy {
        #[command(subcommand)]
        action: DormancyAction,
    },

    /// Manage watched addresses for activity tracking
    Watch {
        #[command(subcommand)]
        action: WatchAction,
    },

    /// Export a checkpoint to JSON
    ExportCheckpoint {
        /// Checkpoint ID (e.g., baals-0-999)
        #[arg(long)]
        id: String,

        /// Output file path (prints to stdout if not specified)
        #[arg(long)]
        out: Option<String>,
    },

    /// Address-level evidence lookup (cheaper than block scanning)
    #[command(name = "ev")]
    AddrEvidence {
        #[command(subcommand)]
        action: AddrEvidenceAction,
    },

    /// Merged-mining evidence commands
    Merge {
        #[command(subcommand)]
        action: MergeAction,
    },
}

#[derive(Subcommand, Debug)]
pub enum CheckpointAction {
    /// Create a new checkpoint for a block range
    Create {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Start height
        #[arg(long)]
        from: u64,

        /// End height (inclusive)
        #[arg(long)]
        to: u64,
    },

    /// Anchor a checkpoint to an external chain or upload it to Arweave
    Anchor {
        /// Chain identifier (the chain the blocks belong to)
        #[arg(long)]
        chain: String,

        /// Checkpoint ID (e.g., baals-0-999). Required when using a manual tx_hash anchor.
        #[arg(long)]
        id: Option<String>,

        /// Start height of the checkpoint to anchor via Arweave.
        #[arg(long)]
        height: Option<u64>,

        /// Transaction hash on the anchor chain (hex) for manual anchor.
        #[arg(long)]
        tx_hash: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Print current configuration
    Show,
}

#[derive(Subcommand, Debug)]
pub enum DormancyAction {
    /// Scan watched addresses and update dormancy status
    Scan {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Current block height (fetched from adapter if not specified)
        #[arg(long)]
        current_height: Option<u64>,
    },

    /// Show dormancy status for a specific address
    Status {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Address to check
        #[arg(long)]
        address: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum WatchAction {
    /// Add an address to the watch list
    Add {
        /// Chain identifier (bitcoin, doge, ethereum, baals, etc.)
        #[arg(long)]
        chain: String,

        /// Address to watch (hex)
        #[arg(long)]
        address: String,

        /// Optional label for the address
        #[arg(long)]
        label: Option<String>,

        /// EVM wallet address to receive rewards when dormancy is attested
        #[arg(long)]
        evm_wallet: Option<String>,
    },

    /// Bulk import addresses from a file (one address per line, optional format: address,label)
    Import {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Path to file with addresses (one per line)
        #[arg(long)]
        file: String,
    },

    /// Remove an address from the watch list
    Remove {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Address to remove
        #[arg(long)]
        address: String,
    },

    /// List all watched addresses for a chain
    List {
        /// Chain identifier
        #[arg(long)]
        chain: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum QueryAction {
    /// Query a block by height
    Block {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Block height
        #[arg(long)]
        height: u64,
    },

    /// Query transactions by sender address
    TxsBySender {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Sender address (hex)
        #[arg(long)]
        sender: String,

        /// Maximum results
        #[arg(long, default_value_t = 20)]
        limit: u64,
    },

    /// Query transactions by recipient address
    TxsByRecipient {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Recipient address (hex)
        #[arg(long)]
        recipient: String,

        /// Maximum results
        #[arg(long, default_value_t = 20)]
        limit: u64,
    },

    /// Query events by type
    EventsByType {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Event type
        #[arg(long)]
        event_type: String,

        /// Maximum results
        #[arg(long, default_value_t = 20)]
        limit: u64,
    },
}

#[derive(Subcommand, Debug)]
pub enum AddrEvidenceAction {
    /// Get address summary (balance, tx count, dormancy)
    Summary {
        /// Chain identifier (bitcoin, dogecoin)
        #[arg(long)]
        chain: String,

        /// Address to query
        #[arg(long)]
        address: String,
    },

    /// Get transaction history for an address
    Txs {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Address to query
        #[arg(long)]
        address: String,

        /// Max results (default 10)
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },

    /// Get last activity for an address
    Activity {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Address to query
        #[arg(long)]
        address: String,
    },

    /// Verify a specific transfer transaction
    Transfer {
        /// Chain identifier
        #[arg(long)]
        chain: String,

        /// Transaction hash/ID
        #[arg(long)]
        txid: String,

        /// Expected destination address
        #[arg(long)]
        expected_to: String,

        /// Provider API URL (Esplora for BTC, BlockCypher for DOGE)
        #[arg(long)]
        api_url: String,

        /// Optional API token
        #[arg(long)]
        api_token: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum MergeAction {
    /// Verify a parent block's PoW commitment and record a merge link
    Verify {
        /// Parent chain identifier (e.g. bitcoin, luckylode)
        #[arg(long)]
        parent_chain: String,

        /// Parent block height
        #[arg(long)]
        height: u64,

        /// Child chain identifier (e.g. trellis)
        #[arg(long)]
        child_chain: String,
    },

    /// List recorded merge links
    Links {
        /// Optional parent chain filter
        #[arg(long)]
        parent_chain: Option<String>,

        /// Optional child chain filter
        #[arg(long)]
        child_chain: Option<String>,

        /// Max rows to return
        #[arg(long, default_value_t = 50)]
        limit: u64,
    },
}
