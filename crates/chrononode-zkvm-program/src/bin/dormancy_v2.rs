#![no_main]
sp1_zkvm::entrypoint!(main);

// The guest includes the same no_std modules the host tests, so the public-values blob,
// SMT key/leaf/root rules, and all claim checks cannot drift between host and proof.
#[path = "../../../chrononode-core/src/public_values.rs"]
mod public_values;
#[path = "../../../chrononode-core/src/smt.rs"]
mod smt;
#[path = "../../../chrononode-core/src/dormancy_v2.rs"]
mod dormancy_v2;

fn main() {
    let input: dormancy_v2::GuestInputV2 = sp1_zkvm::io::read();
    let public_values = dormancy_v2::validate_and_encode(&input)
        .expect("invalid v2 dormancy input (window, wallet, proof, or checkpoint)");
    sp1_zkvm::io::commit_slice(&public_values);
}
