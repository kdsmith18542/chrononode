//! In-memory incremental sparse Merkle tree for the activity index (host-side).
//!
//! This is the referent implementation of docs/zk-plan-v2.md §3. It is deliberately
//! straightforward: a node cache keyed by `(depth, prefix)` plus the leaf map. Persistence
//! and archive backfill are layered on top by the CLI/indexer; the proof format is stable.

use std::collections::HashMap;

use crate::smt::{activity_key, activity_leaf, empty_hashes, keccak256, key_bit, TREE_DEPTH};

/// Sparse Merkle tree over canonical wallet keys.
pub struct SparseMerkleTree {
    nodes: HashMap<(u16, [u8; 32]), [u8; 32]>,
    leaves: HashMap<[u8; 32], [u8; 32]>,
    empty: Vec<[u8; 32]>,
}

impl Default for SparseMerkleTree {
    fn default() -> Self {
        Self::new()
    }
}

impl SparseMerkleTree {
    pub fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            leaves: HashMap::new(),
            empty: empty_hashes().to_vec(),
        }
    }

    pub fn len(&self) -> usize {
        self.leaves.len()
    }

    pub fn is_empty(&self) -> bool {
        self.leaves.is_empty()
    }

    /// Insert or replace `(lastActivity, firstSeen)` for a canonical wallet.
    pub fn insert(&mut self, chain_id: &str, wallet: &str, last_activity: u64, first_seen: u64) {
        let key = activity_key(chain_id, wallet).expect("invalid activity key");
        self.insert_key(key, activity_leaf(last_activity, first_seen));
    }

    /// Insert a precomputed key/leaf (used by tests and archive replay).
    pub fn insert_key(&mut self, key: [u8; 32], leaf: [u8; 32]) {
        self.leaves.insert(key, leaf);
        self.nodes.insert((TREE_DEPTH as u16, key), leaf);

        let mut node = leaf;
        for depth in (0..TREE_DEPTH).rev() {
            let sibling_depth = depth + 1;
            let mut sibling_prefix = prefix_at(&key, sibling_depth);
            flip_bit(&mut sibling_prefix, depth);
            let sibling = self.node_or_empty(sibling_depth as u16, sibling_prefix);
            let parent = if key_bit(&key, depth) == 0 {
                hash_pair(&node, &sibling)
            } else {
                hash_pair(&sibling, &node)
            };
            let parent_prefix = prefix_at(&key, depth);
            self.nodes.insert((depth as u16, parent_prefix), parent);
            node = parent;
        }
    }

    pub fn get(&self, chain_id: &str, wallet: &str) -> Option<[u8; 32]> {
        let key = activity_key(chain_id, wallet).ok()?;
        self.leaves.get(&key).copied()
    }

    pub fn root(&self) -> [u8; 32] {
        self.node_or_empty(0, [0u8; 32])
    }

    /// 256 siblings, leaf-to-root, exactly as the guest consumes them.
    pub fn prove(&self, chain_id: &str, wallet: &str) -> Result<Vec<[u8; 32]>, &'static str> {
        let key = activity_key(chain_id, wallet)?;
        if !self.leaves.contains_key(&key) {
            return Err("wallet is not in the activity index");
        }
        let mut siblings = Vec::with_capacity(TREE_DEPTH);
        for i in 0..TREE_DEPTH {
            let depth = TREE_DEPTH - i;
            let mut prefix = prefix_at(&key, depth);
            flip_bit(&mut prefix, depth - 1);
            siblings.push(self.node_or_empty(depth as u16, prefix));
        }
        Ok(siblings)
    }

    #[cfg(test)]
    fn prove_by_key_for_test(&self, key: [u8; 32]) -> Vec<[u8; 32]> {
        let mut siblings = Vec::with_capacity(TREE_DEPTH);
        for i in 0..TREE_DEPTH {
            let depth = TREE_DEPTH - i;
            let mut prefix = prefix_at(&key, depth);
            flip_bit(&mut prefix, depth - 1);
            siblings.push(self.node_or_empty(depth as u16, prefix));
        }
        siblings
    }

    fn node_or_empty(&self, depth: u16, prefix: [u8; 32]) -> [u8; 32] {
        self.nodes
            .get(&(depth, prefix))
            .copied()
            .unwrap_or(self.empty[TREE_DEPTH - depth as usize])
    }
}

fn subtree_root(
    leaves: &[([u8; 32], [u8; 32])],
    depth: usize,
    empty: &[[u8; 32]; TREE_DEPTH + 1],
) -> [u8; 32] {
    if leaves.is_empty() {
        return empty[TREE_DEPTH - depth];
    }
    if depth == TREE_DEPTH {
        return leaves[0].1;
    }
    let split = leaves.partition_point(|(key, _)| key_bit(key, depth) == 0);
    let left = subtree_root(&leaves[..split], depth + 1, empty);
    let right = subtree_root(&leaves[split..], depth + 1, empty);
    hash_pair(&left, &right)
}

/// Compute the SMT root directly from a leaf set without materialising the per-depth node cache.
/// Uses O(n) memory instead of O(256n), which keeps checkpoint publishing safe for large indexes.
pub fn root_from_leaves(mut leaves: Vec<([u8; 32], [u8; 32])>) -> [u8; 32] {
    let empty = empty_hashes();
    if leaves.is_empty() {
        return empty[TREE_DEPTH];
    }
    leaves.sort_by_key(|a| a.0);
    subtree_root(&leaves, 0, &empty)
}

/// Produce the 256 leaf-to-root siblings and root for `target_key` directly from a leaf set.
/// Like [`root_from_leaves`], this avoids the O(256n) in-memory node cache used by
/// [`SparseMerkleTree`], which otherwise exhausts memory for indexes with millions of leaves.
pub fn proof_from_leaves(
    mut leaves: Vec<([u8; 32], [u8; 32])>,
    target_key: &[u8; 32],
) -> Result<(Vec<[u8; 32]>, [u8; 32]), &'static str> {
    leaves.sort_by_key(|a| a.0);
    let target_pos = leaves
        .binary_search_by_key(target_key, |(key, _)| *key)
        .map_err(|_| "wallet is not in the activity index")?;
    let empty = empty_hashes();
    let target_leaf = leaves[target_pos].1;
    let mut siblings_top_down = Vec::with_capacity(TREE_DEPTH);
    let mut slice: &[([u8; 32], [u8; 32])] = &leaves;
    for depth in 0..TREE_DEPTH {
        let split = slice.partition_point(|(key, _)| key_bit(key, depth) == 0);
        if key_bit(target_key, depth) == 0 {
            siblings_top_down.push(subtree_root(&slice[split..], depth + 1, &empty));
            slice = &slice[..split];
        } else {
            siblings_top_down.push(subtree_root(&slice[..split], depth + 1, &empty));
            slice = &slice[split..];
        }
    }
    let mut node = target_leaf;
    for depth in (0..TREE_DEPTH).rev() {
        let sibling = siblings_top_down[depth];
        node = if key_bit(target_key, depth) == 0 {
            hash_pair(&node, &sibling)
        } else {
            hash_pair(&sibling, &node)
        };
    }
    siblings_top_down.reverse();
    Ok((siblings_top_down, node))
}

/// First `depth` bits of `key`, right-padded with zeros.
fn prefix_at(key: &[u8; 32], depth: usize) -> [u8; 32] {
    if depth == 0 {
        return [0u8; 32];
    }
    let full = depth / 8;
    let rem = depth % 8;
    let mut prefix = [0u8; 32];
    prefix[..full].copy_from_slice(&key[..full]);
    if rem > 0 {
        prefix[full] = key[full] & (0xff << (8 - rem));
    }
    prefix
}

/// Flip bit `index` (MSB-first) in a prefix.
fn flip_bit(prefix: &mut [u8; 32], index: usize) {
    prefix[index / 8] ^= 1 << (7 - (index % 8));
}

fn hash_pair(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut pair = [0u8; 64];
    pair[..32].copy_from_slice(left);
    pair[32..].copy_from_slice(right);
    keccak256(&pair)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smt::{activity_leaf, parse_bytes32_hex, verify_activity_proof};

    fn key(n: u8) -> [u8; 32] {
        let mut k = [0u8; 32];
        k[0] = n;
        k
    }

    #[test]
    fn four_leaf_tree_roots_and_proves_every_leaf() {
        let mut tree = SparseMerkleTree::new();
        // Four leaves that differ in the first two bits: 00, 01, 10, 11.
        let leaves = [
            (0b0000_0000u8, activity_leaf(10, 1)),
            (0b0100_0000, activity_leaf(20, 2)),
            (0b1000_0000, activity_leaf(30, 3)),
            (0b1100_0000, activity_leaf(40, 4)),
        ];
        for (k, leaf) in leaves {
            tree.insert_key(key(k), leaf);
        }

        let root = tree.root();
        assert_ne!(root, [0u8; 32]);
        for (k, leaf) in leaves {
            let mut siblings = [[0u8; 32]; TREE_DEPTH];
            let depth = TREE_DEPTH;
            // Build the proof directly for this synthetic key.
            for (i, sibling) in siblings.iter_mut().enumerate() {
                let d = depth - i;
                let mut prefix = prefix_at(&key(k), d);
                flip_bit(&mut prefix, d - 1);
                *sibling = tree.node_or_empty(d as u16, prefix);
            }
            assert!(verify_activity_proof(&key(k), &leaf, &siblings, &root));
        }
    }

    #[test]
    fn updating_a_leaf_changes_the_root_and_proof() {
        let mut tree = SparseMerkleTree::new();
        tree.insert("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa", 100, 1);
        let root1 = tree.root();

        tree.insert("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa", 200, 1);
        let root2 = tree.root();
        assert_ne!(root1, root2);

        let proof = tree
            .prove("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa")
            .unwrap();
        let leaf = tree
            .get("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa")
            .unwrap();
        let key = activity_key("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa").unwrap();
        assert!(verify_activity_proof(&key, &leaf, &proof, &root2));
    }

    #[test]
    fn missing_wallet_has_no_proof() {
        let tree = SparseMerkleTree::new();
        assert!(tree
            .prove("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa")
            .is_err());
        assert_eq!(tree.root(), empty_hashes()[TREE_DEPTH]);
    }

    #[test]
    fn proof_from_leaves_matches_incremental_tree() {
        let mut tree = SparseMerkleTree::new();
        let mut entries = Vec::new();
        for i in 0u16..64 {
            let mut key_bytes = [0u8; 32];
            key_bytes[0] = (i.wrapping_mul(37) % 251) as u8;
            key_bytes[1] = (i.wrapping_mul(17)) as u8;
            let leaf = activity_leaf(100 + i as u64, 1 + (i % 7) as u64);
            tree.insert_key(key_bytes, leaf);
            entries.push((key_bytes, leaf));
        }
        for (target, leaf) in &entries {
            let expected = tree.prove_by_key_for_test(*target);
            let (siblings, root) = proof_from_leaves(entries.clone(), target).unwrap();
            assert_eq!(siblings, expected);
            assert_eq!(root, tree.root());
            assert!(verify_activity_proof(target, leaf, &siblings, &root));
        }
        assert!(proof_from_leaves(entries, &key(255)).is_err());
    }

    #[test]
    fn root_from_leaves_matches_incremental_tree() {
        let mut tree = SparseMerkleTree::new();
        let mut entries = Vec::new();
        for i in 0u16..64 {
            let mut key = [0u8; 32];
            key[0] = (i.wrapping_mul(37) % 251) as u8;
            key[1] = (i.wrapping_mul(17)) as u8;
            let leaf = activity_leaf(100 + i as u64, 1 + (i % 7) as u64);
            tree.insert_key(key, leaf);
            entries.push((key, leaf));
        }
        assert_eq!(root_from_leaves(entries.clone()), tree.root());
        entries.sort_by_key(|a| std::cmp::Reverse(a.0)); // root function must sort internally
        assert_eq!(root_from_leaves(entries), tree.root());
        assert_eq!(root_from_leaves(Vec::new()), empty_hashes()[TREE_DEPTH]);
    }

    #[test]
    fn proof_siblings_match_the_golden_empty_sequence_for_one_leaf() {
        let mut tree = SparseMerkleTree::new();
        tree.insert("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa", 100, 1);
        let proof = tree
            .prove("bitcoin", "1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa")
            .unwrap();
        assert_eq!(proof.len(), TREE_DEPTH);
        // With a single leaf, the highest sibling (i=255) is the other depth-1 subtree.
        let empty = empty_hashes();
        assert_eq!(proof[255], empty[255]);
        assert!(parse_bytes32_hex(&format!("0x{}", "00".repeat(32))).is_err());
    }
    #[test]
    fn single_leaf_root_matches_an_independent_ethers_vector() {
        let mut tree = SparseMerkleTree::new();
        tree.insert(
            "bitcoin",
            "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq",
            790_000,
            1_000,
        );
        assert_eq!(
            hex::encode(tree.root()),
            "e1b0feea8a2857de5ba18f698f2cf22930899fc1fc763481fcd4632607e0589d"
        );
        let proof = tree
            .prove("bitcoin", "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq")
            .unwrap();
        let key = activity_key("bitcoin", "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq").unwrap();
        let leaf = activity_leaf(790_000, 1_000);
        assert!(verify_activity_proof(&key, &leaf, &proof, &tree.root()));
    }
}
