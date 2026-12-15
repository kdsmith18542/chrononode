use chrononode_core::Result;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};
use std::path::Path;
use std::time::Duration;

pub type CheckpointRow = (
    String,
    String,
    i64,
    i64,
    Vec<u8>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
);
pub type LatestCheckpointRow = (String, i64, i64, Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>);

pub type AttestationRow = (String, i64, Option<String>, String, Option<i64>);

pub type MergeLinkRow = (
    String,      // child_chain_id
    i64,         // child_height
    String,      // child_block_hash (hex)
    String,      // parent_chain_id
    Option<i64>, // parent_height
    String,      // parent_block_hash (hex)
    String,      // commitment_root (hex)
    i64,         // tree_size
    String,      // branch (JSON array of hex)
    String,      // proof_type
    i64,         // parent_on_chain (0/1)
    String,      // status
    i64,         // created_at
);

pub struct SqliteIndex {
    pool: SqlitePool,
}

pub struct ArchivedBlockInsert<'a> {
    pub chain_id: &'a str,
    pub height: u64,
    pub block_hash: &'a [u8],
    pub block_hash_hex: &'a str,
    pub prev_hash: &'a [u8],
    pub storage_backend: &'a str,
    pub storage_pointer: &'a str,
    pub timestamp: u64,
    pub byte_size: u64,
}

impl SqliteIndex {
    pub async fn open(path: &Path) -> Result<Self> {
        // The follow-ingest service and the periodic checkpoint publisher (plus any API
        // process) open separate SQLite connections. Ingest writes a multi-second block
        // transaction, so the default 5s busy timeout is too short for a concurrent
        // publisher's schema check and it fails with "database is locked". Wait up to two
        // minutes for the writer to commit instead.
        let cache_kib = std::env::var("CHRONONODE_SQLITE_CACHE_KIB")
            .ok()
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|v| *v >= 8192)
            .unwrap_or(524_288);
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(120))
            .pragma("cache_size", format!("-{}", cache_kib))
            .pragma("temp_store", "MEMORY");
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        let index = Self { pool };
        index.run_migrations().await?;
        Ok(index)
    }

    async fn run_migrations(&self) -> Result<()> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS chains (
                chain_id TEXT PRIMARY KEY,
                display_name TEXT NOT NULL,
                adapter_type TEXT NOT NULL,
                block_model TEXT NOT NULL,
                created_at INTEGER NOT NULL
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS archived_blocks (
                chain_id TEXT NOT NULL,
                height INTEGER NOT NULL,
                block_hash BLOB NOT NULL,
                block_hash_hex TEXT NOT NULL,
                prev_hash BLOB,
                storage_backend TEXT NOT NULL,
                storage_pointer TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                byte_size INTEGER NOT NULL,
                checkpoint_id TEXT,
                archived_at INTEGER NOT NULL,
                pin_status TEXT NOT NULL DEFAULT 'pending',
                degraded INTEGER NOT NULL DEFAULT 0,
                reorg_detected INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (chain_id, height)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_archived_blocks_hash
             ON archived_blocks(chain_id, block_hash_hex)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS ingest_state (
                chain_id TEXT PRIMARY KEY,
                latest_archived_height INTEGER NOT NULL DEFAULT -1,
                latest_checked_height INTEGER NOT NULL DEFAULT -1,
                updated_at INTEGER NOT NULL,
                FOREIGN KEY (chain_id) REFERENCES chains(chain_id)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS merkle_checkpoints (
                checkpoint_id TEXT PRIMARY KEY,
                chain_id TEXT NOT NULL,
                start_height INTEGER NOT NULL,
                end_height INTEGER NOT NULL,
                root_hash BLOB NOT NULL,
                signer_pubkey BLOB,
                signature BLOB,
                anchored_chain_id TEXT,
                anchored_tx_hash BLOB,
                created_at INTEGER NOT NULL
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS checkpoint_anchors (
                chain_id TEXT NOT NULL,
                height INTEGER NOT NULL,
                arweave_tx_id TEXT NOT NULL,
                PRIMARY KEY (chain_id, height)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS storage_objects (
                storage_pointer TEXT PRIMARY KEY,
                storage_backend TEXT NOT NULL,
                byte_size INTEGER NOT NULL,
                pinned INTEGER NOT NULL DEFAULT 0,
                last_verified_at INTEGER,
                degraded INTEGER NOT NULL DEFAULT 0
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS indexed_txns (
                chain_id TEXT NOT NULL,
                tx_hash_hex TEXT NOT NULL,
                block_height INTEGER NOT NULL,
                block_hash_hex TEXT NOT NULL,
                tx_index INTEGER NOT NULL,
                sender_hex TEXT,
                recipient_hex TEXT,
                amount TEXT NOT NULL DEFAULT '0',
                tx_type TEXT NOT NULL DEFAULT 'transfer',
                extra TEXT,
                PRIMARY KEY (chain_id, tx_hash_hex)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_txns_sender ON indexed_txns(chain_id, sender_hex)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_txns_recipient ON indexed_txns(chain_id, recipient_hex)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS indexed_events (
                chain_id TEXT NOT NULL,
                event_id TEXT PRIMARY KEY,
                block_height INTEGER NOT NULL,
                block_hash_hex TEXT NOT NULL,
                tx_index INTEGER NOT NULL,
                event_index INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                emitter_hex TEXT,
                payload TEXT
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_events_type ON indexed_events(chain_id, event_type)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_events_emitter ON indexed_events(chain_id, emitter_hex)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS utxos (
                chain_id TEXT NOT NULL,
                tx_hash_hex TEXT NOT NULL,
                vout_index INTEGER NOT NULL,
                address TEXT,
                amount INTEGER NOT NULL,
                block_height INTEGER NOT NULL,
                spent_block_height INTEGER,
                PRIMARY KEY (chain_id, tx_hash_hex, vout_index)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_utxos_spent ON utxos(chain_id, spent_block_height)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        // Spends are wallet activity: keep the spending tx so dormancy can
        // point at it. Older databases gain the column here (error ignored
        // when it already exists).
        let _ = sqlx::query("ALTER TABLE utxos ADD COLUMN spent_tx_hash_hex TEXT")
            .execute(&self.pool)
            .await;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_utxos_address ON utxos(chain_id, address)")
            .execute(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS watched_addresses (
                chain_id TEXT NOT NULL,
                address TEXT NOT NULL,
                added_at_block INTEGER NOT NULL,
                label TEXT,
                evm_wallet TEXT,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (chain_id, address)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        // Migration: add evm_wallet column if it doesn't exist (for existing DBs)
        let _ = sqlx::query("ALTER TABLE watched_addresses ADD COLUMN evm_wallet TEXT")
            .execute(&self.pool)
            .await;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS address_activity (
                chain_id TEXT NOT NULL,
                address TEXT NOT NULL,
                block_height INTEGER NOT NULL,
                tx_hash_hex TEXT NOT NULL,
                first_seen_at INTEGER NOT NULL,
                last_seen_at INTEGER NOT NULL,
                PRIMARY KEY (chain_id, address, block_height, tx_hash_hex)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_address_activity_addr
             ON address_activity(chain_id, address, last_seen_at DESC)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS dormancy_index (
                chain_id TEXT NOT NULL,
                address TEXT NOT NULL,
                dormant_since_block INTEGER NOT NULL,
                threshold_blocks INTEGER NOT NULL,
                determined_at_block INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (chain_id, address)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS attestations (
                chain_id TEXT NOT NULL,
                address TEXT NOT NULL,
                dormant_since_block INTEGER NOT NULL,
                baals_tx_hash TEXT,
                baals_block_height INTEGER,
                status TEXT NOT NULL DEFAULT 'pending',
                submitted_at INTEGER,
                confirmed_at INTEGER,
                PRIMARY KEY (chain_id, address, dormant_since_block)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS transfer_claims (
                chain_id TEXT NOT NULL,
                source_address TEXT NOT NULL,
                destination_address TEXT NOT NULL,
                tx_hash TEXT NOT NULL PRIMARY KEY,
                amount TEXT NOT NULL,
                block_height INTEGER NOT NULL,
                transfer_type TEXT NOT NULL,
                detected_at INTEGER NOT NULL,
                claim_submitted INTEGER NOT NULL DEFAULT 0,
                evm_wallet TEXT,
                created_at INTEGER NOT NULL
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_transfer_claims_chain ON transfer_claims (chain_id)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_transfer_claims_source ON transfer_claims (chain_id, source_address)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_transfer_claims_unsubmitted ON transfer_claims (chain_id, claim_submitted)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS merge_links (
                child_chain_id TEXT NOT NULL,
                child_height INTEGER NOT NULL,
                child_block_hash TEXT NOT NULL,
                parent_chain_id TEXT NOT NULL,
                parent_height INTEGER,
                parent_block_hash TEXT NOT NULL,
                commitment_root TEXT NOT NULL,
                tree_size INTEGER NOT NULL DEFAULT 0,
                branch TEXT NOT NULL DEFAULT '[]',
                proof_type TEXT NOT NULL DEFAULT 'auxpow',
                parent_on_chain INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'parsed',
                zk_proof TEXT,
                public_inputs TEXT,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (child_chain_id, child_height, parent_chain_id)
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_merge_links_parent ON merge_links (parent_chain_id, parent_height)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_merge_links_status ON merge_links (status)")
            .execute(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        // Idempotent column additions for pre-existing merge_links tables.
        let _ = sqlx::query("ALTER TABLE merge_links ADD COLUMN zk_proof TEXT")
            .execute(&self.pool)
            .await;
        let _ = sqlx::query("ALTER TABLE merge_links ADD COLUMN public_inputs TEXT")
            .execute(&self.pool)
            .await;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS legacy_claims (
                claim_id TEXT PRIMARY KEY,
                source_chain_id TEXT NOT NULL,
                source_address_hash TEXT NOT NULL,
                evm_wallet TEXT NOT NULL,
                claim_type TEXT NOT NULL,
                confidence_tier INTEGER NOT NULL,
                proof_hash TEXT NOT NULL,
                source_tx_hash TEXT,
                reward_amount TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_legacy_claims_lookup ON legacy_claims (source_chain_id, source_address_hash)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_legacy_claims_wallet ON legacy_claims (evm_wallet)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_legacy_claims_status ON legacy_claims (status)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS evidence_records (
                evidence_hash TEXT PRIMARY KEY,
                claim_id TEXT NOT NULL,
                source_type TEXT NOT NULL,
                last_seen_tx TEXT,
                last_seen_block INTEGER,
                last_seen_timestamp INTEGER,
                current_height INTEGER,
                raw_evidence_pointer TEXT,
                zk_proof_pointer TEXT,
                created_at INTEGER NOT NULL
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_evidence_records_claim ON evidence_records (claim_id)",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "CREATE TABLE IF NOT EXISTS claim_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                claim_id TEXT NOT NULL,
                event_type TEXT NOT NULL,
                status TEXT NOT NULL,
                tx_hash TEXT,
                message TEXT,
                created_at INTEGER NOT NULL
            )",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query("CREATE INDEX IF NOT EXISTS idx_claim_events_claim ON claim_events (claim_id)")
            .execute(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        Ok(())
    }

    pub async fn insert_txns_for_block(
        &self,
        chain_id: &str,
        block_height: u64,
        block_hash_hex: &str,
        transactions: &[chrononode_core::ChronoTx],
    ) -> Result<()> {
        for (i, tx) in transactions.iter().enumerate() {
            sqlx::query(
                "INSERT OR IGNORE INTO indexed_txns
                 (chain_id, tx_hash_hex, block_height, block_hash_hex, tx_index, sender_hex, recipient_hex, amount)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(chain_id)
            .bind(tx.tx_hash_hex())
            .bind(block_height as i64)
            .bind(block_hash_hex)
            .bind(i as i64)
            .bind(hex::encode(&tx.sender))
            .bind(hex::encode(&tx.recipient))
            .bind(tx.amount.to_string())
            .execute(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        }
        Ok(())
    }

    pub async fn insert_events_for_block(
        &self,
        chain_id: &str,
        block_height: u64,
        block_hash_hex: &str,
        events: &[chrononode_core::ChronoEvent],
    ) -> Result<()> {
        for ev in events.iter() {
            let event_id = format!("{}-{}-{}", block_hash_hex, ev.tx_index, ev.event_index);
            sqlx::query(
                "INSERT OR IGNORE INTO indexed_events
                 (event_id, chain_id, block_height, block_hash_hex, tx_index, event_index, event_type, emitter_hex, payload)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&event_id)
            .bind(chain_id)
            .bind(block_height as i64)
            .bind(block_hash_hex)
            .bind(ev.tx_index as i64)
            .bind(ev.event_index as i64)
            .bind(&ev.event_type)
            .bind(hex::encode(&ev.emitter))
            .bind(String::from_utf8_lossy(&ev.payload).to_string())
            .execute(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        }
        Ok(())
    }

    pub async fn get_transaction_by_hash(
        &self,
        chain_id: &str,
        tx_hash_hex: &str,
    ) -> Result<Option<serde_json::Value>> {
        let row: Option<(String, i64, String, i64, String, String, String)> = sqlx::query_as(
            "SELECT tx_hash_hex, block_height, block_hash_hex, tx_index, sender_hex, recipient_hex, amount
             FROM indexed_txns WHERE chain_id = ? AND tx_hash_hex = ?",
        )
        .bind(chain_id)
        .bind(tx_hash_hex)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        Ok(row.map(|r| {
            serde_json::json!({
                "tx_hash": r.0,
                "block_height": r.1,
                "block_hash": r.2,
                "tx_index": r.3,
                "sender": r.4,
                "recipient": r.5,
                "amount": r.6,
            })
        }))
    }

    pub async fn get_txns_by_sender(
        &self,
        chain_id: &str,
        sender_hex: &str,
        limit: u64,
        offset: u64,
    ) -> Result<Vec<serde_json::Value>> {
        let rows: Vec<(String, i64, String, i64, String, String, String)> = sqlx::query_as(
            "SELECT tx_hash_hex, block_height, block_hash_hex, tx_index, sender_hex, recipient_hex, amount
             FROM indexed_txns WHERE chain_id = ? AND sender_hex = ? ORDER BY block_height DESC LIMIT ? OFFSET ?",
        )
        .bind(chain_id)
        .bind(sender_hex)
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|r| {
                serde_json::json!({
                    "tx_hash": r.0,
                    "block_height": r.1,
                    "block_hash": r.2,
                    "tx_index": r.3,
                    "sender": r.4,
                    "recipient": r.5,
                    "amount": r.6,
                })
            })
            .collect())
    }

    pub async fn get_txns_by_recipient(
        &self,
        chain_id: &str,
        recipient_hex: &str,
        limit: u64,
        offset: u64,
    ) -> Result<Vec<serde_json::Value>> {
        let rows: Vec<(String, i64, String, i64, String, String, String)> = sqlx::query_as(
            "SELECT tx_hash_hex, block_height, block_hash_hex, tx_index, sender_hex, recipient_hex, amount
             FROM indexed_txns WHERE chain_id = ? AND recipient_hex = ? ORDER BY block_height DESC LIMIT ? OFFSET ?",
        )
        .bind(chain_id)
        .bind(recipient_hex)
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|r| {
                serde_json::json!({
                    "tx_hash": r.0,
                    "block_height": r.1,
                    "block_hash": r.2,
                    "tx_index": r.3,
                    "sender": r.4,
                    "recipient": r.5,
                    "amount": r.6,
                })
            })
            .collect())
    }

    pub async fn get_events_by_type(
        &self,
        chain_id: &str,
        event_type: &str,
        limit: u64,
        offset: u64,
    ) -> Result<Vec<serde_json::Value>> {
        let rows: Vec<(String, i64, String, String, String)> = sqlx::query_as(
            "SELECT event_id, block_height, event_type, emitter_hex, payload
             FROM indexed_events WHERE chain_id = ? AND event_type = ? ORDER BY block_height DESC LIMIT ? OFFSET ?",
        )
        .bind(chain_id)
        .bind(event_type)
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|r| {
                serde_json::json!({
                    "event_id": r.0,
                    "block_height": r.1,
                    "event_type": r.2,
                    "emitter": r.3,
                    "payload": r.4,
                })
            })
            .collect())
    }

    pub async fn insert_block(&self, block: ArchivedBlockInsert<'_>) -> Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO archived_blocks
             (chain_id, height, block_hash, block_hash_hex, prev_hash, storage_backend, storage_pointer, timestamp, byte_size, archived_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(block.chain_id)
        .bind(block.height as i64)
        .bind(block.block_hash)
        .bind(block.block_hash_hex)
        .bind(block.prev_hash)
        .bind(block.storage_backend)
        .bind(block.storage_pointer)
        .bind(block.timestamp as i64)
        .bind(block.byte_size as i64)
        .bind(chrono::Utc::now().timestamp())
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn update_ingest_state(&self, chain_id: &str, height: u64) -> Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO ingest_state (chain_id, latest_archived_height, latest_checked_height, updated_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(chain_id)
        .bind(height as i64)
        .bind(height as i64)
        .bind(chrono::Utc::now().timestamp())
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn get_latest_archived_height(&self, chain_id: &str) -> Result<Option<u64>> {
        let row: Option<(i64,)> =
            sqlx::query_as("SELECT latest_archived_height FROM ingest_state WHERE chain_id = ?")
                .bind(chain_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row.map(|r| r.0 as u64).filter(|&h| h != u64::MAX))
    }

    pub async fn get_block_location(
        &self,
        chain_id: &str,
        height: u64,
    ) -> Result<(String, String)> {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT storage_backend, storage_pointer FROM archived_blocks WHERE chain_id = ? AND height = ?",
        )
        .bind(chain_id)
        .bind(height as i64)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        row.ok_or_else(|| {
            chrononode_core::CoreError::NotFound(format!("block {}/{}", chain_id, height))
        })
    }

    pub async fn get_block_location_by_hash(
        &self,
        chain_id: &str,
        block_hash_hex: &str,
    ) -> Result<(String, String)> {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT storage_backend, storage_pointer FROM archived_blocks WHERE chain_id = ? AND block_hash_hex = ?",
        )
        .bind(chain_id)
        .bind(block_hash_hex)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        row.ok_or_else(|| {
            chrononode_core::CoreError::NotFound(format!(
                "block {}/hash:{}",
                chain_id, block_hash_hex
            ))
        })
    }

    pub async fn get_block_hash_hex(&self, chain_id: &str, height: u64) -> Result<Option<String>> {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT block_hash_hex FROM archived_blocks WHERE chain_id = ? AND height = ?",
        )
        .bind(chain_id)
        .bind(height as i64)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row.map(|r| r.0))
    }

    pub async fn get_chain_list(&self, limit: u64, offset: u64) -> Result<Vec<(String, String)>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT chain_id, display_name FROM chains ORDER BY created_at DESC LIMIT ? OFFSET ?",
        )
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows)
    }

    pub async fn register_chain(
        &self,
        chain_id: &str,
        display_name: &str,
        adapter_type: &str,
        block_model: &str,
    ) -> Result<()> {
        // Avoid taking SQLite's single-writer lock on every process start. The periodic
        // checkpoint publisher only reads the archive; issuing INSERT OR IGNORE here blocked
        // for the full duration of an active ingest block transaction and could time out.
        let existing: Option<(String,)> =
            sqlx::query_as("SELECT chain_id FROM chains WHERE chain_id = ?")
                .bind(chain_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        if existing.is_some() {
            return Ok(());
        }
        sqlx::query(
            "INSERT OR IGNORE INTO chains (chain_id, display_name, adapter_type, block_model, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(chain_id)
        .bind(display_name)
        .bind(adapter_type)
        .bind(block_model)
        .bind(chrono::Utc::now().timestamp())
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn count_blocks(&self, chain_id: &str) -> Result<u64> {
        let row: Option<(i64,)> =
            sqlx::query_as("SELECT COUNT(*) FROM archived_blocks WHERE chain_id = ?")
                .bind(chain_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row.map(|r| r.0 as u64).unwrap_or(0))
    }

    pub async fn backup(&self, path: &std::path::Path) -> Result<()> {
        let db_url = format!("sqlite:{}?mode=rwc", path.display());
        let backup_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&db_url)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        // Copy tables from current database to backup. Table names come from this static list.
        let tables = [
            "chains",
            "archived_blocks",
            "ingest_state",
            "merkle_checkpoints",
            "storage_objects",
        ];
        for table in &tables {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "CREATE TABLE IF NOT EXISTS {} AS SELECT * FROM {}",
                table, table
            )))
            .execute(&backup_pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        }
        backup_pool.close().await;
        Ok(())
    }

    pub async fn verify_range(
        &self,
        chain_id: &str,
        from: u64,
        to: u64,
    ) -> Result<(u64, u64, Vec<String>)> {
        let mut ok = 0u64;
        let mut failed = 0u64;
        let mut errors = Vec::new();
        for h in from..=to {
            match sqlx::query_as::<_, (String,)>(
                "SELECT block_hash_hex FROM archived_blocks WHERE chain_id = ? AND height = ? AND degraded = 0"
            )
            .bind(chain_id)
            .bind(h as i64)
            .fetch_optional(&self.pool)
            .await
            {
                Ok(Some(_)) => ok += 1,
                Ok(None) => {
                    failed += 1;
                    errors.push(format!("block {}/{} missing or degraded", chain_id, h));
                }
                Err(e) => {
                    failed += 1;
                    errors.push(format!("block {}/{} error: {}", chain_id, h, e));
                }
            }
        }
        Ok((ok, failed, errors))
    }

    pub async fn get_stats(&self, chain_id: &str) -> Result<serde_json::Value> {
        let count = self.count_blocks(chain_id).await?;
        let last = self.get_latest_archived_height(chain_id).await?;
        let degraded: Option<(i64,)> = sqlx::query_as(
            "SELECT COUNT(*) FROM archived_blocks WHERE chain_id = ? AND degraded = 1",
        )
        .bind(chain_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(serde_json::json!({
            "chain_id": chain_id,
            "total_blocks": count,
            "latest_height": last,
            "degraded_blocks": degraded.map(|r| r.0 as u64).unwrap_or(0),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_checkpoint(
        &self,
        checkpoint_id: &str,
        chain_id: &str,
        start_height: u64,
        end_height: u64,
        root_hash: &[u8; 32],
        signer_pubkey: Option<&[u8; 32]>,
        signature: Option<&[u8; 64]>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO merkle_checkpoints
             (checkpoint_id, chain_id, start_height, end_height, root_hash, signer_pubkey, signature, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(checkpoint_id)
        .bind(chain_id)
        .bind(start_height as i64)
        .bind(end_height as i64)
        .bind(root_hash.as_slice())
        .bind(signer_pubkey.map(|b| b.as_slice()))
        .bind(signature.map(|b| b.as_slice()))
        .bind(chrono::Utc::now().timestamp())
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn anchor_checkpoint(
        &self,
        checkpoint_id: &str,
        anchor_chain_id: &str,
        anchor_tx_hash: &[u8; 32],
    ) -> Result<()> {
        let result = sqlx::query(
            "UPDATE merkle_checkpoints SET anchored_chain_id = ?, anchored_tx_hash = ? WHERE checkpoint_id = ?",
        )
        .bind(anchor_chain_id)
        .bind(anchor_tx_hash.as_slice())
        .bind(checkpoint_id)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        if result.rows_affected() == 0 {
            return Err(chrononode_core::CoreError::Storage(format!(
                "checkpoint not found: {}",
                checkpoint_id
            )));
        }
        Ok(())
    }

    pub async fn get_checkpoint(
        &self,
        checkpoint_id: &str,
    ) -> Result<
        Option<(
            String,
            String,
            i64,
            i64,
            Vec<u8>,
            Option<Vec<u8>>,
            Option<Vec<u8>>,
        )>,
    > {
        let row: Option<CheckpointRow> =
            sqlx::query_as(
                "SELECT checkpoint_id, chain_id, start_height, end_height, root_hash, signer_pubkey, signature
                 FROM merkle_checkpoints WHERE checkpoint_id = ?",
            )
            .bind(checkpoint_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row)
    }

    pub async fn get_checkpoint_by_height(
        &self,
        chain_id: &str,
        start_height: u64,
    ) -> Result<Option<CheckpointRow>> {
        let row: Option<CheckpointRow> = sqlx::query_as(
            "SELECT checkpoint_id, chain_id, start_height, end_height, root_hash, signer_pubkey, signature
                 FROM merkle_checkpoints WHERE chain_id = ? AND start_height = ?",
        )
        .bind(chain_id)
        .bind(start_height as i64)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row)
    }

    pub async fn insert_checkpoint_anchor(
        &self,
        chain_id: &str,
        height: u64,
        arweave_tx_id: &str,
    ) -> Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO checkpoint_anchors (chain_id, height, arweave_tx_id)
             VALUES (?, ?, ?)",
        )
        .bind(chain_id)
        .bind(height as i64)
        .bind(arweave_tx_id)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn get_checkpoint_anchor(
        &self,
        chain_id: &str,
        height: u64,
    ) -> Result<Option<String>> {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT arweave_tx_id FROM checkpoint_anchors WHERE chain_id = ? AND height = ?",
        )
        .bind(chain_id)
        .bind(height as i64)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row.map(|(tx_id,)| tx_id))
    }

    pub async fn get_latest_checkpoint(
        &self,
        chain_id: &str,
    ) -> Result<Option<LatestCheckpointRow>> {
        let row: Option<LatestCheckpointRow> = sqlx::query_as(
            "SELECT checkpoint_id, start_height, end_height, root_hash, signer_pubkey, signature
                 FROM merkle_checkpoints WHERE chain_id = ? ORDER BY end_height DESC LIMIT 1",
        )
        .bind(chain_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row)
    }

    pub async fn archive_block_atomic(
        &self,
        block: &ArchivedBlockInsert<'_>,
        transactions: &[chrononode_core::ChronoTx],
        events: &[chrononode_core::ChronoEvent],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(|e| {
            chrononode_core::CoreError::Storage(format!("failed to begin transaction: {}", e))
        })?;

        sqlx::query(
            "INSERT OR REPLACE INTO archived_blocks
             (chain_id, height, block_hash, block_hash_hex, prev_hash, storage_backend, storage_pointer, timestamp, byte_size, archived_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(block.chain_id)
        .bind(block.height as i64)
        .bind(block.block_hash)
        .bind(block.block_hash_hex)
        .bind(block.prev_hash)
        .bind(block.storage_backend)
        .bind(block.storage_pointer)
        .bind(block.timestamp as i64)
        .bind(block.byte_size as i64)
        .bind(chrono::Utc::now().timestamp())
        .execute(&mut *tx)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        for (i, tx_item) in transactions.iter().enumerate() {
            sqlx::query(
                "INSERT OR IGNORE INTO indexed_txns
                 (chain_id, tx_hash_hex, block_height, block_hash_hex, tx_index, sender_hex, recipient_hex, amount)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(block.chain_id)
            .bind(hex::encode(&tx_item.tx_hash))
            .bind(block.height as i64)
            .bind(block.block_hash_hex)
            .bind(i as i64)
            .bind(hex::encode(&tx_item.sender))
            .bind(hex::encode(&tx_item.recipient))
            .bind(tx_item.amount.to_string())
            .execute(&mut *tx)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

            if let Ok(extra) = serde_json::from_slice::<serde_json::Value>(&tx_item.extra_data) {
                if let (Some(vin), Some(vout)) = (
                    extra.get("vin").and_then(|v| v.as_array()),
                    extra.get("vout").and_then(|v| v.as_array()),
                ) {
                    for (vout_idx, out_val) in vout.iter().enumerate() {
                        // Esplora returns integer satoshis and scriptpubkey_address;
                        // Core RPC returns BTC amounts and scriptPubKey.address(es).
                        let amount = match out_val.get("value") {
                            Some(v) if v.is_i64() || v.is_u64() => v.as_i64().unwrap_or(0),
                            Some(v) if v.is_f64() => {
                                (v.as_f64().unwrap_or(0.0) * 100_000_000.0).round() as i64
                            }
                            Some(v) if v.is_string() => v
                                .as_str()
                                .and_then(|s| s.parse::<f64>().ok())
                                .map(|btc| (btc * 100_000_000.0).round() as i64)
                                .unwrap_or(0),
                            _ => 0,
                        };
                        let address = out_val
                            .get("scriptpubkey_address")
                            .and_then(|a| a.as_str())
                            .map(|a| a.to_string())
                            .or_else(|| {
                                out_val.get("scriptPubKey").and_then(|s| {
                                    s.get("address")
                                        .and_then(|a| a.as_str())
                                        .map(|a| a.to_string())
                                        .or_else(|| {
                                            s.get("addresses")
                                                .and_then(|a| a.as_array())
                                                .and_then(|a| a.first())
                                                .and_then(|a| a.as_str())
                                                .map(|a| a.to_string())
                                        })
                                })
                            });
                        sqlx::query(
                            "INSERT OR IGNORE INTO utxos
                             (chain_id, tx_hash_hex, vout_index, address, amount, block_height, spent_block_height)
                             VALUES (?, ?, ?, ?, ?, ?, NULL)",
                        )
                        .bind(block.chain_id)
                        .bind(hex::encode(&tx_item.tx_hash))
                        .bind(vout_idx as i32)
                        .bind(address)
                        .bind(amount)
                        .bind(block.height as i64)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
                    }
                    for in_val in vin {
                        if let (Some(in_txid), Some(in_vout)) = (
                            in_val.get("txid").and_then(|t| t.as_str()),
                            in_val.get("vout").and_then(|v| v.as_i64()),
                        ) {
                            sqlx::query(
                                "UPDATE utxos SET spent_block_height = ?, spent_tx_hash_hex = ?
                                 WHERE chain_id = ? AND tx_hash_hex = ? AND vout_index = ? AND spent_block_height IS NULL",
                            )
                            .bind(block.height as i64)
                            .bind(hex::encode(&tx_item.tx_hash))
                            .bind(block.chain_id)
                            .bind(in_txid)
                            .bind(in_vout)
                            .execute(&mut *tx)
                            .await
                            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
                        }
                    }
                }
            }
        }

        for ev in events.iter() {
            let event_id = format!(
                "{}-{}-{}",
                block.block_hash_hex, ev.tx_index, ev.event_index
            );
            sqlx::query(
                "INSERT OR IGNORE INTO indexed_events
                 (event_id, chain_id, block_height, block_hash_hex, tx_index, event_index, event_type, emitter_hex, payload)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&event_id)
            .bind(block.chain_id)
            .bind(block.height as i64)
            .bind(block.block_hash_hex)
            .bind(ev.tx_index as i64)
            .bind(ev.event_index as i64)
            .bind(&ev.event_type)
            .bind(hex::encode(&ev.emitter))
            .bind(String::from_utf8_lossy(&ev.payload).to_string())
            .execute(&mut *tx)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        }

        sqlx::query(
            "INSERT OR IGNORE INTO chains (chain_id, display_name, adapter_type, block_model, created_at)
             VALUES (?, 'unknown', 'unknown', 'unknown', ?)",
        )
        .bind(block.chain_id)
        .bind(chrono::Utc::now().timestamp())
        .execute(&mut *tx)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        sqlx::query(
            "INSERT OR REPLACE INTO ingest_state (chain_id, latest_archived_height, latest_checked_height, updated_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(block.chain_id)
        .bind(block.height as i64)
        .bind(block.height as i64)
        .bind(chrono::Utc::now().timestamp())
        .execute(&mut *tx)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        tx.commit().await.map_err(|e| {
            chrononode_core::CoreError::Storage(format!("failed to commit transaction: {}", e))
        })?;

        Ok(())
    }

    pub async fn check_reorg(
        &self,
        chain_id: &str,
        height: u64,
        block_hash_hex: &str,
    ) -> Result<bool> {
        let existing = self.get_block_hash_hex(chain_id, height).await?;
        match existing {
            Some(existing_hash) => Ok(existing_hash != block_hash_hex),
            None => Ok(false),
        }
    }

    pub async fn mark_degraded(&self, chain_id: &str, height: u64) -> Result<()> {
        sqlx::query(
            "UPDATE archived_blocks SET degraded = 1, reorg_detected = 1 WHERE chain_id = ? AND height = ?",
        )
        .bind(chain_id)
        .bind(height as i64)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn prune_spent_utxos(&self, chain_id: &str, before_height: u64) -> Result<()> {
        sqlx::query(
            "DELETE FROM utxos WHERE chain_id = ? AND spent_block_height IS NOT NULL AND spent_block_height < ?",
        )
        .bind(chain_id)
        .bind(before_height as i64)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn get_prunable_blocks_by_height(
        &self,
        chain_id: &str,
        before_height: u64,
    ) -> Result<Vec<(u64, String)>> {
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT height, storage_pointer FROM archived_blocks WHERE chain_id = ? AND height < ? AND storage_pointer != ''",
        )
        .bind(chain_id)
        .bind(before_height as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows.into_iter().map(|(h, p)| (h as u64, p)).collect())
    }

    pub async fn get_prunable_blocks_by_age(
        &self,
        chain_id: &str,
        before_timestamp: u64,
    ) -> Result<Vec<(u64, String)>> {
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT height, storage_pointer FROM archived_blocks WHERE chain_id = ? AND timestamp < ? AND storage_pointer != ''",
        )
        .bind(chain_id)
        .bind(before_timestamp as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows.into_iter().map(|(h, p)| (h as u64, p)).collect())
    }

    pub async fn add_watched_address(
        &self,
        chain_id: &str,
        address: &str,
        added_at_block: u64,
        label: Option<&str>,
        evm_wallet: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO watched_addresses (chain_id, address, added_at_block, label, evm_wallet, created_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (chain_id, address) DO UPDATE SET
               label = COALESCE(excluded.label, watched_addresses.label),
               evm_wallet = COALESCE(excluded.evm_wallet, watched_addresses.evm_wallet)",
        )
        .bind(chain_id)
        .bind(address)
        .bind(added_at_block as i64)
        .bind(label)
        .bind(evm_wallet)
        .bind(chrono::Utc::now().timestamp())
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn remove_watched_address(&self, chain_id: &str, address: &str) -> Result<()> {
        sqlx::query("DELETE FROM watched_addresses WHERE chain_id = ? AND address = ?")
            .bind(chain_id)
            .bind(address)
            .execute(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn list_watched_addresses(
        &self,
        chain_id: &str,
    ) -> Result<Vec<(String, i64, Option<String>, Option<String>)>> {
        let rows: Vec<(String, i64, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT address, added_at_block, label, evm_wallet FROM watched_addresses WHERE chain_id = ? ORDER BY added_at_block DESC",
        )
        .bind(chain_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows)
    }

    pub async fn is_address_watched(&self, chain_id: &str, address: &str) -> Result<bool> {
        // Match across key forms: the watch list stores the raw address
        // string while ingest probes with hex-encoded adapter bytes.
        let keys = chrononode_core::evidence::address_index_keys(address);
        let placeholders = (2..=keys.len() + 1)
            .map(|i| format!("?{}", i))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT address FROM watched_addresses WHERE chain_id = ?1 AND address IN ({})",
            placeholders
        );
        // `placeholders` contains only generated `?N` markers; values are bound below.
        let mut query = sqlx::query_as::<_, (String,)>(sqlx::AssertSqlSafe(sql)).bind(chain_id);
        for key in &keys {
            query = query.bind(key);
        }
        let row: Option<(String,)> = query
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row.is_some())
    }

    pub async fn record_activity(
        &self,
        chain_id: &str,
        address: &str,
        block_height: u64,
        tx_hash_hex: &str,
    ) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        sqlx::query(
            "INSERT INTO address_activity (chain_id, address, block_height, tx_hash_hex, first_seen_at, last_seen_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(chain_id, address, block_height, tx_hash_hex) DO UPDATE SET last_seen_at = excluded.last_seen_at",
        )
        .bind(chain_id)
        .bind(address)
        .bind(block_height as i64)
        .bind(tx_hash_hex)
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn set_dormant(
        &self,
        chain_id: &str,
        address: &str,
        dormant_since_block: u64,
        threshold_blocks: u64,
        determined_at_block: u64,
    ) -> Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO dormancy_index
             (chain_id, address, dormant_since_block, threshold_blocks, determined_at_block, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(chain_id)
        .bind(address)
        .bind(dormant_since_block as i64)
        .bind(threshold_blocks as i64)
        .bind(determined_at_block as i64)
        .bind(chrono::Utc::now().timestamp())
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn clear_dormant(&self, chain_id: &str, address: &str) -> Result<()> {
        sqlx::query("DELETE FROM dormancy_index WHERE chain_id = ? AND address = ?")
            .bind(chain_id)
            .bind(address)
            .execute(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn get_dormancy_status(
        &self,
        chain_id: &str,
        address: &str,
    ) -> Result<Option<(u64, u64, u64)>> {
        let row: Option<(i64, i64, i64)> = sqlx::query_as(
            "SELECT dormant_since_block, threshold_blocks, determined_at_block
             FROM dormancy_index WHERE chain_id = ? AND address = ?",
        )
        .bind(chain_id)
        .bind(address)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row.map(|(s, t, d)| (s as u64, t as u64, d as u64)))
    }

    pub async fn list_dormant_addresses(
        &self,
        chain_id: &str,
    ) -> Result<Vec<(String, u64, u64, u64)>> {
        let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
            "SELECT address, dormant_since_block, threshold_blocks, determined_at_block
             FROM dormancy_index WHERE chain_id = ? ORDER BY dormant_since_block DESC",
        )
        .bind(chain_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|(a, s, t, d)| (a, s as u64, t as u64, d as u64))
            .collect())
    }

    pub async fn attestation_exists(
        &self,
        chain_id: &str,
        address: &str,
        dormant_since_block: u64,
    ) -> Result<bool> {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT address FROM attestations WHERE chain_id = ? AND address = ? AND dormant_since_block = ? AND status != 'failed'",
        )
        .bind(chain_id)
        .bind(address)
        .bind(dormant_since_block as i64)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row.is_some())
    }

    pub async fn record_attestation(
        &self,
        chain_id: &str,
        address: &str,
        dormant_since_block: u64,
        baals_tx_hash: Option<&str>,
        status: &str,
    ) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        sqlx::query(
            "INSERT OR REPLACE INTO attestations (chain_id, address, dormant_since_block, baals_tx_hash, status, submitted_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(chain_id)
        .bind(address)
        .bind(dormant_since_block as i64)
        .bind(baals_tx_hash)
        .bind(status)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn list_attestations(&self, chain_id: &str) -> Result<Vec<AttestationRow>> {
        let rows: Vec<AttestationRow> = sqlx::query_as(
            "SELECT address, dormant_since_block, baals_tx_hash, status, submitted_at
             FROM attestations WHERE chain_id = ? ORDER BY submitted_at DESC",
        )
        .bind(chain_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows)
    }

    /// Address an output was credited to, if the utxo index has it. Used to
    /// attribute a spend (an input naming `txid:vout`) to the wallet it
    /// came from.
    pub async fn get_utxo_address(
        &self,
        chain_id: &str,
        tx_hash_hex: &str,
        vout_index: u32,
    ) -> Result<Option<String>> {
        let row: Option<(Option<String>,)> = sqlx::query_as(
            "SELECT address FROM utxos WHERE chain_id = ?1 AND tx_hash_hex = ?2 AND vout_index = ?3",
        )
        .bind(chain_id)
        .bind(tx_hash_hex)
        .bind(vout_index as i32)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row.and_then(|(a,)| a))
    }

    pub async fn get_last_seen(
        &self,
        chain_id: &str,
        address: &str,
    ) -> Result<Option<(u64, String)>> {
        // Newest of: the watched-address activity log, the transaction
        // index, outputs credited to the address and outputs it spent.
        // Taking only the activity log would miss spends and any history
        // ingested before the address was watched.
        let keys = chrononode_core::evidence::address_index_keys(address);
        Ok(self
            .get_address_last_seen(chain_id, &keys)
            .await?
            .map(|ls| (ls.block_height, ls.tx_hash)))
    }

    /// Last-seen activity over any of `address_keys` (raw strings and hex
    /// encodings): the newest row across the watched-address activity log,
    /// the transaction index, and the utxo credits table — batched payouts
    /// credit later vouts that the tx-level index never sees as recipient.
    pub async fn get_address_last_seen(
        &self,
        chain_id: &str,
        address_keys: &[String],
    ) -> Result<Option<chrononode_core::evidence::LastSeen>> {
        use chrononode_core::evidence::LastSeen;
        if address_keys.is_empty() {
            return Ok(None);
        }
        let placeholders = (2..=address_keys.len() + 1)
            .map(|i| format!("?{}", i))
            .collect::<Vec<_>>()
            .join(", ");
        let mut best: Option<LastSeen> = None;
        let mut consider = |row: Option<(i64, String, Option<i64>)>| {
            if let Some((h, tx, ts)) = row {
                let seen = LastSeen {
                    block_height: h as u64,
                    tx_hash: tx,
                    timestamp: ts.map(|t| t as u64),
                };
                if best.as_ref().map(|b| b.block_height).unwrap_or(0) < seen.block_height {
                    best = Some(seen);
                }
            }
        };

        let activity_sql = format!(
            "SELECT a.block_height, a.tx_hash_hex, b.timestamp
             FROM address_activity a
             LEFT JOIN archived_blocks b
               ON b.chain_id = a.chain_id AND b.height = a.block_height
             WHERE a.chain_id = ?1 AND a.address IN ({})
             ORDER BY a.block_height DESC, a.last_seen_at DESC LIMIT 1",
            placeholders
        );
        // `placeholders` contains only generated `?N` markers; values are bound below.
        let mut query =
            sqlx::query_as::<_, (i64, String, Option<i64>)>(sqlx::AssertSqlSafe(activity_sql))
                .bind(chain_id);
        for key in address_keys {
            query = query.bind(key);
        }
        consider(
            query
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?,
        );

        let tx_sql = format!(
            "SELECT t.block_height, t.tx_hash_hex, b.timestamp
             FROM indexed_txns t
             LEFT JOIN archived_blocks b
               ON b.chain_id = t.chain_id AND b.height = t.block_height
             WHERE t.chain_id = ?1 AND (t.sender_hex IN ({0}) OR t.recipient_hex IN ({0}))
             ORDER BY t.block_height DESC LIMIT 1",
            placeholders
        );
        let mut query =
            sqlx::query_as::<_, (i64, String, Option<i64>)>(sqlx::AssertSqlSafe(tx_sql))
                .bind(chain_id);
        for key in address_keys {
            query = query.bind(key);
        }
        for key in address_keys {
            query = query.bind(key);
        }
        consider(
            query
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?,
        );

        let out_sql = format!(
            "SELECT u.block_height, u.tx_hash_hex, b.timestamp
             FROM utxos u
             LEFT JOIN archived_blocks b
               ON b.chain_id = u.chain_id AND b.height = u.block_height
             WHERE u.chain_id = ?1 AND u.address IN ({0})
             ORDER BY u.block_height DESC LIMIT 1",
            placeholders
        );
        let mut query =
            sqlx::query_as::<_, (i64, String, Option<i64>)>(sqlx::AssertSqlSafe(out_sql))
                .bind(chain_id);
        for key in address_keys {
            query = query.bind(key);
        }
        consider(
            query
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?,
        );

        // Spending an output is activity too. Without this, a wallet that
        // received coins long ago and moved them out recently would still
        // look dormant (the spend's inputs name outpoints, not addresses).
        let spent_sql = format!(
            "SELECT u.spent_block_height, COALESCE(u.spent_tx_hash_hex, u.tx_hash_hex), b.timestamp
             FROM utxos u
             LEFT JOIN archived_blocks b
               ON b.chain_id = u.chain_id AND b.height = u.spent_block_height
             WHERE u.chain_id = ?1 AND u.address IN ({0}) AND u.spent_block_height IS NOT NULL
             ORDER BY u.spent_block_height DESC LIMIT 1",
            placeholders
        );
        let mut query =
            sqlx::query_as::<_, (i64, String, Option<i64>)>(sqlx::AssertSqlSafe(spent_sql))
                .bind(chain_id);
        for key in address_keys {
            query = query.bind(key);
        }
        consider(
            query
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?,
        );

        Ok(best)
    }

    /// Unspent outputs credited to an address (by raw string key).
    pub async fn get_address_utxos(
        &self,
        chain_id: &str,
        address: &str,
    ) -> Result<Vec<(String, u32, u64, u64)>> {
        let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
            "SELECT tx_hash_hex, vout_index, amount, block_height FROM utxos
             WHERE chain_id = ? AND address = ? AND spent_block_height IS NULL
             ORDER BY block_height DESC",
        )
        .bind(chain_id)
        .bind(address)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|(tx, vout, amount, h)| (tx, vout as u32, amount as u64, h as u64))
            .collect())
    }

    /// Every output ever credited to an address, spent or not. Unlike the
    /// tx-level sender/recipient index (first output only), this sees
    /// batched payouts that land in later vouts.
    pub async fn get_address_all_outputs(
        &self,
        chain_id: &str,
        address: &str,
    ) -> Result<Vec<(String, u32, u64, u64)>> {
        let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
            "SELECT tx_hash_hex, vout_index, amount, block_height FROM utxos
             WHERE chain_id = ? AND address = ?
             ORDER BY block_height DESC",
        )
        .bind(chain_id)
        .bind(address)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|(tx, vout, amount, h)| (tx, vout as u32, amount as u64, h as u64))
            .collect())
    }

    pub async fn set_blocks_pruned(&self, chain_id: &str, heights: &[u64]) -> Result<()> {
        if heights.is_empty() {
            return Ok(());
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        for &height in heights {
            sqlx::query(
                "UPDATE archived_blocks SET storage_pointer = '' WHERE chain_id = ? AND height = ?",
            )
            .bind(chain_id)
            .bind(height as i64)
            .execute(&mut *tx)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        }
        tx.commit()
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_transfer_claim(
        &self,
        chain_id: &str,
        source_address: &str,
        destination_address: &str,
        tx_hash: &str,
        amount: u128,
        block_height: u64,
        transfer_type: &str,
        evm_wallet: Option<&str>,
    ) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        sqlx::query(
            "INSERT OR IGNORE INTO transfer_claims
             (chain_id, source_address, destination_address, tx_hash, amount, block_height, transfer_type, detected_at, claim_submitted, evm_wallet, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
        )
        .bind(chain_id)
        .bind(source_address)
        .bind(destination_address)
        .bind(tx_hash)
        .bind(amount.to_string())
        .bind(block_height as i64)
        .bind(transfer_type)
        .bind(now)
        .bind(evm_wallet)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn get_unsubmitted_transfer_claims(
        &self,
        chain_id: &str,
    ) -> Result<Vec<serde_json::Value>> {
        type ClaimRow = (
            String,
            String,
            String,
            String,
            String,
            i64,
            String,
            i64,
            Option<String>,
        );
        let rows: Vec<ClaimRow> = sqlx::query_as(
            "SELECT source_address, destination_address, tx_hash, amount, transfer_type, block_height, detected_at, chain_id, evm_wallet
             FROM transfer_claims WHERE chain_id = ? AND claim_submitted = 0 ORDER BY detected_at ASC",
        )
        .bind(chain_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;

        Ok(rows
            .into_iter()
            .map(|(src, dst, tx, amt, tt, bh, det, cid, evm)| {
                serde_json::json!({
                    "source_address": src,
                    "destination_address": dst,
                    "tx_hash": tx,
                    "amount": amt,
                    "transfer_type": tt,
                    "block_height": bh,
                    "detected_at": det,
                    "chain_id": cid,
                    "evm_wallet": evm,
                })
            })
            .collect())
    }

    pub async fn mark_transfer_claim_submitted(&self, tx_hash: &str) -> Result<()> {
        sqlx::query("UPDATE transfer_claims SET claim_submitted = 1 WHERE tx_hash = ?")
            .bind(tx_hash)
            .execute(&self.pool)
            .await
            .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn transfer_claim_exists(&self, tx_hash: &str) -> Result<bool> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT tx_hash FROM transfer_claims WHERE tx_hash = ?")
                .bind(tx_hash)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(row.is_some())
    }

    // ---- merged-mining (merge_links) ----

    #[allow(clippy::too_many_arguments)]
    pub async fn insert_merge_link(
        &self,
        child_chain_id: &str,
        child_height: u64,
        child_block_hash: &str,
        parent_chain_id: &str,
        parent_height: Option<u64>,
        parent_block_hash: &str,
        commitment_root: &str,
        tree_size: u64,
        branch: &str,
        proof_type: &str,
        parent_on_chain: bool,
        status: &str,
    ) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        sqlx::query(
            "INSERT INTO merge_links (
                child_chain_id, child_height, child_block_hash, parent_chain_id,
                parent_height, parent_block_hash, commitment_root, tree_size,
                branch, proof_type, parent_on_chain, status, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT (child_chain_id, child_height, parent_chain_id) DO UPDATE SET
                child_block_hash = excluded.child_block_hash,
                parent_height = excluded.parent_height,
                parent_block_hash = excluded.parent_block_hash,
                commitment_root = excluded.commitment_root,
                tree_size = excluded.tree_size,
                branch = excluded.branch,
                proof_type = excluded.proof_type,
                parent_on_chain = excluded.parent_on_chain,
                status = excluded.status",
        )
        .bind(child_chain_id)
        .bind(child_height as i64)
        .bind(child_block_hash)
        .bind(parent_chain_id)
        .bind(parent_height.map(|h| h as i64))
        .bind(parent_block_hash)
        .bind(commitment_root)
        .bind(tree_size as i64)
        .bind(branch)
        .bind(proof_type)
        .bind(if parent_on_chain { 1 } else { 0 })
        .bind(status)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn get_merge_links_by_child(
        &self,
        child_chain_id: &str,
        child_height: u64,
    ) -> Result<Vec<MergeLinkRow>> {
        let rows = sqlx::query_as::<_, MergeLinkRow>(
            "SELECT child_chain_id, child_height, child_block_hash, parent_chain_id,
                    parent_height, parent_block_hash, commitment_root, tree_size,
                    branch, proof_type, parent_on_chain, status, created_at
             FROM merge_links
             WHERE child_chain_id = ? AND child_height = ?",
        )
        .bind(child_chain_id)
        .bind(child_height as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows)
    }

    pub async fn get_merge_links_by_parent(
        &self,
        parent_chain_id: &str,
        parent_height: u64,
    ) -> Result<Vec<MergeLinkRow>> {
        let rows = sqlx::query_as::<_, MergeLinkRow>(
            "SELECT child_chain_id, child_height, child_block_hash, parent_chain_id,
                    parent_height, parent_block_hash, commitment_root, tree_size,
                    branch, proof_type, parent_on_chain, status, created_at
             FROM merge_links
             WHERE parent_chain_id = ? AND parent_height = ?",
        )
        .bind(parent_chain_id)
        .bind(parent_height as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows)
    }

    pub async fn update_merge_link_status(
        &self,
        child_chain_id: &str,
        child_height: u64,
        parent_chain_id: &str,
        status: &str,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE merge_links SET status = ? WHERE child_chain_id = ? AND child_height = ? AND parent_chain_id = ?",
        )
        .bind(status)
        .bind(child_chain_id)
        .bind(child_height as i64)
        .bind(parent_chain_id)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn mark_merge_link_parent_on_chain(
        &self,
        child_chain_id: &str,
        child_height: u64,
        parent_chain_id: &str,
        parent_on_chain: bool,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE merge_links SET parent_on_chain = ? WHERE child_chain_id = ? AND child_height = ? AND parent_chain_id = ?",
        )
        .bind(if parent_on_chain { 1 } else { 0 })
        .bind(child_chain_id)
        .bind(child_height as i64)
        .bind(parent_chain_id)
        .execute(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn list_merge_links(&self, limit: u64, offset: u64) -> Result<Vec<MergeLinkRow>> {
        let rows = sqlx::query_as::<_, MergeLinkRow>(
            "SELECT child_chain_id, child_height, child_block_hash, parent_chain_id,
                    parent_height, parent_block_hash, commitment_root, tree_size,
                    branch, proof_type, parent_on_chain, status, created_at
             FROM merge_links
             ORDER BY created_at DESC
             LIMIT ? OFFSET ?",
        )
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| chrononode_core::CoreError::Storage(e.to_string()))?;
        Ok(rows)
    }
}
