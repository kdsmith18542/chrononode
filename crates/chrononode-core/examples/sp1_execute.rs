//! Execute the guest ELF on the Resurgence golden vector (no proving) and check that the
//! committed public values are byte-for-byte what `SP1DormancyVerifier.expectedPublicValues`
//! produces. Run after every guest rebuild:
//!
//! ```bash
//! cargo run --release -p chrononode-core --features zkvm --example sp1_execute -- sp1-elf/chrononode-zkvm-program
//! ```

#[cfg(feature = "zkvm")]
fn main() {
    use chrononode_core::public_values::encode_dormancy_public_values;
    use chrononode_core::zkvm::GuestInput;
    use sha3::{Digest, Keccak256};
    use sp1_sdk::{ProverClient, SP1Stdin};

    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "sp1-elf/chrononode-zkvm-program".to_string());
    let elf = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));

    // Same vector as public_values::tests::matches_resurgence_golden_vector.
    let (chain, addr, since, current, threshold, recipient) = (
        "bitcoin",
        "bc1qexamplewallettest000000000000000000000",
        800_000u64,
        850_000u64,
        144u64,
        "0x1234567890AbcdEF1234567890aBcdef12345678",
    );
    let input = GuestInput {
        mode: String::new(),
        chain_id: chain.into(),
        address: addr.into(),
        dormant_since_block: since,
        current_block: current,
        threshold_blocks: threshold,
        blocks: vec![],
        parent_chain_id: String::new(),
        parent_header_hex: String::new(),
        parent_target_hex: String::new(),
        aux_root_hex: String::new(),
        tree_size: 0,
        commitment_hex: String::new(),
        recipient: recipient.into(),
    };
    let mut stdin = SP1Stdin::new();
    stdin.write(&input);

    let client = ProverClient::mock();
    let (public_values, report) = client
        .execute(&elf, stdin)
        .run()
        .unwrap_or_else(|e| panic!("execution failed: {e}"));
    let got = public_values.as_slice();
    let want = encode_dormancy_public_values(chain, addr, since, current, threshold, recipient)
        .expect("encode golden vector");

    println!("cycles={}", report.total_instruction_count());
    println!("public_values_len={}", got.len());
    println!("keccak={}", hex::encode(Keccak256::digest(got)));
    if got != want.as_slice() {
        eprintln!("MISMATCH: guest public values differ from the host encoder");
        std::process::exit(1);
    }
    println!("ok: guest public values match the Resurgence golden vector");
}

#[cfg(not(feature = "zkvm"))]
fn main() {
    eprintln!("build with --features zkvm");
    std::process::exit(1);
}
