//! Print the SP1 program ID (verifying-key hash) for a guest ELF.
//!
//! The on-chain `SP1DormancyVerifier.dormancyProgramId` must equal this value, so run it after
//! every guest rebuild and update `sp1-elf/VKEY`:
//!
//! ```bash
//! cargo run --release -p chrononode-core --features zkvm --example sp1_vkey -- sp1-elf/chrononode-zkvm-program
//! ```
//!
//! SP1 3.x only accepts a 32-bit `riscv32im` ELF; a 64-bit ELF is rejected here rather than at
//! proving time.

#[cfg(feature = "zkvm")]
fn main() {
    use sp1_sdk::{HashableKey, ProverClient};

    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "sp1-elf/chrononode-zkvm-program".to_string());
    let elf = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    // ELF header: EI_CLASS at byte 4 is 1 for 32-bit, 2 for 64-bit.
    if elf.get(4) != Some(&1) {
        eprintln!("{path} is not a 32-bit ELF; rebuild with the SP1 3.4 toolchain (riscv32im)");
        std::process::exit(1);
    }
    // The mock client runs the real setup, so the key is the production key; it only skips proving.
    let client = ProverClient::mock();
    let (_pk, vk) = client.setup(&elf);
    println!("program_id={}", vk.bytes32());
}

#[cfg(not(feature = "zkvm"))]
fn main() {
    eprintln!("build with --features zkvm");
    std::process::exit(1);
}
