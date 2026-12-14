//! Execute the v2 guest ELF (no proving) and check that its committed public values match the
//! shared host encoder and the canonical v2 vector. Run after every guest rebuild:
//!
//! ```bash
//! cargo run --release -p chrononode-core --features zkvm --example sp1_execute_v2 -- sp1-elf/chrononode-dormancy-v2
//! ```

#[cfg(feature = "zkvm")]
fn main() {
    use chrononode_core::activity_index::SparseMerkleTree;
    use chrononode_core::dormancy_v2::{validate_and_encode, GuestInputV2};
    use sp1_sdk::{ProverClient, SP1Stdin};

    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "sp1-elf/chrononode-dormancy-v2".to_string());
    let elf = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));

    let chain = "bitcoin";
    let wallet = "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq";
    let mut tree = SparseMerkleTree::new();
    tree.insert(chain, wallet, 790_000, 1_000);
    let proof = tree.prove(chain, wallet).expect("activity proof");

    let input = GuestInputV2 {
        source_chain_id: chain.into(),
        address: wallet.into(),
        dormant_since_block: 800_000,
        current_block: 800_010,
        threshold_blocks: 10,
        recipient: "0x99220419A29220ab0A2CDE25bF2C9ACBEddeEB1E".into(),
        tip_hash: format!("0x{}", "11".repeat(32)),
        activity_root: format!("0x{}", hex::encode(tree.root())),
        last_activity: 790_000,
        first_seen: 1_000,
        address_proof: proof
            .iter()
            .map(|sibling| format!("0x{}", hex::encode(sibling)))
            .collect(),
    };
    let want = validate_and_encode(&input).expect("host validation");

    let mut stdin = SP1Stdin::new();
    stdin.write(&input);
    let client = ProverClient::mock();
    let (public_values, report) = client
        .execute(&elf, stdin)
        .run()
        .unwrap_or_else(|e| panic!("execution failed: {e}"));
    let got = public_values.as_slice();

    println!("cycles={}", report.total_instruction_count());
    println!("public_values_len={}", got.len());
    println!(
        "keccak={}",
        hex::encode(chrononode_core::smt::keccak256(got))
    );
    if got != want.as_slice() {
        eprintln!("MISMATCH: guest public values differ from the host encoder");
        std::process::exit(1);
    }
    println!("ok: v2 guest public values match the host encoder");
}

#[cfg(not(feature = "zkvm"))]
fn main() {
    eprintln!("build with --features zkvm");
    std::process::exit(1);
}
