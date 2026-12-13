//! The activity check at the heart of a dormancy claim, shared by the host
//! and the SP1 guest program (included there with `#[path]`, so it must stay
//! dependency-free).
//!
//! A wallet "dormant since block X" had its last activity in block X. The
//! claim is that nothing touched it in blocks X+1 ..= current, so block X
//! itself is allowed to contain the wallet: that is the activity the window
//! starts from.

/// First block height after `dormant_since_block` where `address` appears as
/// a sender or recipient, or `None` when the window is quiet.
///
/// `txs` yields `(block_height, sender, recipient)` for every transaction
/// summary in the window. For UTXO chains the host emits one summary per
/// spent input's owner and one per output address, so spends count.
pub fn first_activity_after<'a, I>(address: &str, dormant_since_block: u64, txs: I) -> Option<u64>
where
    I: IntoIterator<Item = (u64, &'a str, &'a str)>,
{
    txs.into_iter()
        .filter(|(height, _, _)| *height > dormant_since_block)
        .find(|(_, sender, recipient)| *sender == address || *recipient == address)
        .map(|(height, _, _)| height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_starting_block_may_contain_the_wallet() {
        let txs = vec![(100, "funder", "wallet"), (101, "a", "b"), (102, "c", "d")];
        assert_eq!(first_activity_after("wallet", 100, txs), None);
    }

    #[test]
    fn a_later_spend_or_receipt_breaks_the_window() {
        let spend = vec![(100, "", "wallet"), (150, "wallet", "")];
        assert_eq!(first_activity_after("wallet", 100, spend), Some(150));
        let receipt = vec![(120, "x", "wallet")];
        assert_eq!(first_activity_after("wallet", 100, receipt), Some(120));
    }
}
