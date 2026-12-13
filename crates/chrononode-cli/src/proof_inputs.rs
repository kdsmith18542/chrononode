//! Transaction summaries handed to the SP1 dormancy guest.
//!
//! The guest only sees `(sender, recipient)` strings. For UTXO chains the
//! tx-level sender is an outpoint (`txid:vout`), never an address, and the
//! tx-level recipient is only the first output. So a wallet that spent its
//! coins, or was paid in a later output, would be invisible to the guest.
//! Each transaction therefore also yields one summary per spent input's
//! owner (from the utxo index) and one per output address.

use chrononode_core::zkvm::{bytes_to_address, TxSummary};
use chrononode_core::ChronoTx;

use crate::archive::pipeline::{extra_output_addresses, spent_outpoints};
use crate::index::IndexBackend;

/// Summaries for one transaction: the tx-level pair first, then every
/// spent input's owner as a sender and every output address as a recipient.
pub async fn tx_summaries(
    index: &dyn IndexBackend,
    chain_id: &str,
    tx: &ChronoTx,
) -> chrononode_core::Result<Vec<TxSummary>> {
    let mut out = vec![TxSummary {
        sender: bytes_to_address(chain_id, &tx.sender),
        recipient: bytes_to_address(chain_id, &tx.recipient),
    }];
    for (prev_txid, prev_vout) in spent_outpoints(tx) {
        if let Some(owner) = index
            .get_utxo_address(chain_id, &prev_txid, prev_vout)
            .await?
        {
            out.push(TxSummary {
                sender: owner,
                recipient: String::new(),
            });
        }
    }
    for address in extra_output_addresses(tx) {
        out.push(TxSummary {
            sender: String::new(),
            recipient: address,
        });
    }
    Ok(out)
}

/// Summaries for every transaction in a block, in order.
pub async fn block_tx_summaries(
    index: &dyn IndexBackend,
    chain_id: &str,
    transactions: &[ChronoTx],
) -> chrononode_core::Result<Vec<TxSummary>> {
    let mut out = Vec::new();
    for tx in transactions {
        out.extend(tx_summaries(index, chain_id, tx).await?);
    }
    Ok(out)
}
