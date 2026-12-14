use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct TxSummary {
    pub sender: String,
    pub recipient: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct BlockSummary {
    pub height: u64,
    pub block_hash: String,
    pub prev_hash: String,
    pub transactions: Vec<TxSummary>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct GuestInput {
    #[serde(default)]
    pub mode: String,
    pub chain_id: String,
    pub address: String,
    pub dormant_since_block: u64,
    pub current_block: u64,
    pub threshold_blocks: u64,
    pub blocks: Vec<BlockSummary>,
    // Merge-mining (cross-algorithm) fields. Used when mode == "merge_pow".
    #[serde(default)]
    pub parent_chain_id: String,
    #[serde(default)]
    pub parent_header_hex: String,
    #[serde(default)]
    pub parent_target_hex: String,
    #[serde(default)]
    pub aux_root_hex: String,
    #[serde(default)]
    pub tree_size: u32,
    #[serde(default)]
    pub commitment_hex: String,
    /// EVM address that receives the reward (dormancy mode). Committed in the public values
    /// so a proof cannot be redirected to another recipient. Must stay the last field, in the
    /// same order as the guest program's copy of this struct.
    #[serde(default)]
    pub recipient: String,
}

/// Helper function to convert raw byte representation of sender/recipient addresses to hex or UTF8 string.
pub fn bytes_to_address(chain_id: &str, bytes: &[u8]) -> String {
    if chain_id == "bitcoin" || chain_id == "dogecoin" || chain_id == "luckylode" {
        String::from_utf8(bytes.to_vec()).unwrap_or_else(|_| hex::encode(bytes))
    } else if chain_id == "ethereum" {
        let h = hex::encode(bytes);
        if h.is_empty() {
            "".to_string()
        } else if h.starts_with("0x") {
            h
        } else {
            format!("0x{}", h)
        }
    } else {
        // Default hex encoding (BaaLS / others)
        hex::encode(bytes)
    }
}

/// Run SP1 Prover to generate a Groth16 zk-proof for the guest program.
/// Gated under `zkvm` feature of sp1-sdk.
///
/// In mock mode, returns dummy proof data without executing the guest program.
/// In real mode, requires a valid SP1 ELF binary.
///
/// The returned `proof_hex` is the **bincode serialization of the full
/// `SP1ProofWithPublicValues`** — the round-trippable artifact for
/// [`verify_sp1_proof`]. On-chain submission to the SP1 verifier contract
/// instead wants `SP1ProofWithPublicValues::bytes()` (4-byte vkey hash +
/// encoded proof); convert before calibrating `cast`/contract calls.
#[allow(unused_variables)] // `elf` is only read by the zkvm-gated branch below
pub fn generate_sp1_proof(
    elf: &[u8],
    input: &GuestInput,
    mock: bool,
) -> std::result::Result<(String, String), crate::CoreError> {
    if mock {
        let public_inputs_hex = hex::encode(serde_json::to_vec(input).unwrap_or_default());
        let mock_proof_hex = hex::encode(b"MOCK_SP1_GROTH16_PROOF_BYTES");
        return Ok((mock_proof_hex, public_inputs_hex));
    }

    #[cfg(feature = "zkvm")]
    {
        use sp1_sdk::{ProverClient, SP1Stdin};

        if elf.is_empty() {
            return Err(crate::CoreError::Adapter(
                "empty SP1 ELF: build the guest program offline with `cargo prove build` in crates/chrononode-zkvm-program, then set CHRONONODE_SP1_ELF (or [zkvm] sp1_elf_path) to target/elf-compilation/riscv32im-succinct-zkvm-elf/release/chrononode-zkvm-program. Refusing to emit a silent mock proof.".into(),
            ));
        }

        let mut stdin = SP1Stdin::new();
        stdin.write(input);

        let client = ProverClient::new();
        let (pk, _) = client.setup(elf);
        let proof = client.prove(&pk, stdin).groth16().run().map_err(|e| {
            crate::CoreError::Adapter(format!("SP1 proof generation failed: {}", e))
        })?;

        // Full struct serialization so verify_sp1_proof can round-trip it.
        let proof_bytes = bincode::serialize(&proof)
            .map_err(|e| crate::CoreError::Adapter(format!("SP1 proof serialize failed: {}", e)))?;
        let public_inputs_bytes = proof.public_values.as_slice();

        Ok((hex::encode(proof_bytes), hex::encode(public_inputs_bytes)))
    }

    #[cfg(not(feature = "zkvm"))]
    Err(crate::CoreError::Adapter(
        "zkVM feature is not enabled. Rebuild with `--features zkvm` AND provide the SP1 guest ELF built offline via `cargo prove build` in crates/chrononode-zkvm-program (set CHRONONODE_SP1_ELF to target/elf-compilation/riscv32im-succinct-zkvm-elf/release/chrononode-zkvm-program). Refusing to emit a silent mock proof.".into(),
    ))
}

/// Generate the on-chain and off-chain encodings of an SP1 dormancy proof.
///
/// The first value is `proof.bytes()` — the encoding the Solidity verifier expects.
/// The second is the guest public values. The third is the bincode-serialized
/// `SP1ProofWithPublicValues`, kept only for ChronoNode's off-chain verifier.
#[allow(unused_variables)] // `elf` is only read by the zkvm-gated branch below
pub fn generate_sp1_proof_onchain(
    elf: &[u8],
    input: &GuestInput,
    mock: bool,
) -> std::result::Result<(String, String, String), crate::CoreError> {
    if mock {
        let public_inputs_hex = hex::encode(serde_json::to_vec(input).unwrap_or_default());
        let mock_proof_hex = hex::encode(b"MOCK_SP1_GROTH16_PROOF_BYTES");
        return Ok((mock_proof_hex.clone(), public_inputs_hex, mock_proof_hex));
    }

    #[cfg(feature = "zkvm")]
    {
        use sp1_sdk::{ProverClient, SP1Stdin};

        if elf.is_empty() {
            return Err(crate::CoreError::Adapter(
                "empty SP1 ELF: build the guest program offline with `cargo prove build` in crates/chrononode-zkvm-program, then set CHRONONODE_SP1_ELF (or [zkvm] sp1_elf_path) to target/elf-compilation/riscv32im-succinct-zkvm-elf/release/chrononode-zkvm-program. Refusing to emit a silent mock proof.".into(),
            ));
        }

        let mut stdin = SP1Stdin::new();
        stdin.write(input);
        let client = ProverClient::new();
        let (pk, _) = client.setup(elf);
        let proof = client.prove(&pk, stdin).groth16().run().map_err(|e| {
            crate::CoreError::Adapter(format!("SP1 proof generation failed: {}", e))
        })?;

        let onchain = proof.bytes();
        let public_values = proof.public_values.as_slice();
        let bincode = bincode::serialize(&proof)
            .map_err(|e| crate::CoreError::Adapter(format!("SP1 proof serialize failed: {}", e)))?;
        Ok((
            hex::encode(onchain),
            hex::encode(public_values),
            hex::encode(bincode),
        ))
    }

    #[cfg(not(feature = "zkvm"))]
    Err(crate::CoreError::Adapter(
        "zkVM feature is not enabled. Rebuild with `--features zkvm` AND provide the SP1 guest ELF built offline via `cargo prove build` in crates/chrononode-zkvm-program (set CHRONONODE_SP1_ELF to target/elf-compilation/riscv32im-succinct-zkvm-elf/release/chrononode-zkvm-program). Refusing to emit a silent mock proof.".into(),
    ))
}

/// Verify SP1 proof off-chain.
///
/// In mock mode, checks if the proof matches the mock signature.
/// In real mode, verifies the Groth16 proof against the verification key.
/// `proof_hex` is the bincode serialization produced by
/// [`generate_sp1_proof`], not the on-chain verifier encoding.
#[allow(unused_variables)] // `elf` is only read by the zkvm-gated branch below
pub fn verify_sp1_proof(
    elf: &[u8],
    proof_hex: &str,
    public_inputs_hex: &str,
    mock: bool,
) -> std::result::Result<bool, crate::CoreError> {
    if mock {
        if std::env::var("CHRONONODE_ALLOW_MOCK_SP1").is_err() {
            return Err(crate::CoreError::Adapter(
                "mock SP1 verification disabled; set CHRONONODE_ALLOW_MOCK_SP1=1 for local testing"
                    .into(),
            ));
        }
        let expected_mock_proof = hex::encode(b"MOCK_SP1_GROTH16_PROOF_BYTES");
        if proof_hex != expected_mock_proof {
            return Ok(false);
        }
        let public_inputs_bytes = hex::decode(public_inputs_hex)
            .map_err(|e| crate::CoreError::Adapter(format!("decode public inputs: {}", e)))?;
        let input: GuestInput = serde_json::from_slice(&public_inputs_bytes)
            .map_err(|e| crate::CoreError::Adapter(format!("parse guest input: {}", e)))?;
        return Ok(input.current_block >= input.dormant_since_block
            && (input.current_block - input.dormant_since_block) >= input.threshold_blocks);
    }

    #[cfg(feature = "zkvm")]
    {
        use sp1_sdk::{ProverClient, SP1ProofWithPublicValues};

        if elf.is_empty() {
            return Err(crate::CoreError::Adapter(
                "empty SP1 ELF: cannot verify without the guest program; build it offline with `cargo prove build` in crates/chrononode-zkvm-program and set CHRONONODE_SP1_ELF.".into(),
            ));
        }

        let client = ProverClient::new();
        let (_, vk) = client.setup(elf);

        let proof_bytes = hex::decode(proof_hex)
            .map_err(|e| crate::CoreError::Adapter(format!("decode proof hex: {}", e)))?;

        // bincode, matching generate_sp1_proof's serialization.
        let proof =
            bincode::deserialize::<SP1ProofWithPublicValues>(&proof_bytes).map_err(|e| {
                crate::CoreError::Adapter(format!("Failed to deserialize proof bytes: {}", e))
            })?;

        client
            .verify(&proof, &vk)
            .map(|_| true)
            .map_err(|e| crate::CoreError::Adapter(format!("SP1 verification failed: {}", e)))
    }

    #[cfg(not(feature = "zkvm"))]
    Err(crate::CoreError::Adapter(
        "zkVM feature is not enabled. Rebuild with `--features zkvm` AND provide the SP1 guest ELF built offline via `cargo prove build` in crates/chrononode-zkvm-program (set CHRONONODE_SP1_ELF to target/elf-compilation/riscv32im-succinct-zkvm-elf/release/chrononode-zkvm-program). Refusing to verify as if it were a mock proof."
            .into(),
    ))
}

#[cfg(test)]
mod v2_host_tests {
    use super::*;
    use crate::activity_index::SparseMerkleTree;

    fn fixture() -> GuestInputV2 {
        let mut tree = SparseMerkleTree::new();
        tree.insert(
            "bitcoin",
            "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq",
            790000,
            1000,
        );
        let proof = tree
            .prove("bitcoin", "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq")
            .unwrap();
        GuestInputV2 {
            source_chain_id: "bitcoin".into(),
            address: "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq".into(),
            dormant_since_block: 800000,
            current_block: 800010,
            threshold_blocks: 10,
            recipient: "0x99220419A29220ab0A2CDE25bF2C9ACBEddeEB1E".into(),
            tip_hash: format!("0x{}", "11".repeat(32)),
            activity_root: format!("0x{}", hex::encode(tree.root())),
            last_activity: 790000,
            first_seen: 1000,
            address_proof: proof
                .iter()
                .map(|s| format!("0x{}", hex::encode(s)))
                .collect(),
        }
    }

    #[test]
    fn mock_v2_generation_commits_real_public_values() {
        let input = fixture();
        let (proof, values, _) = generate_sp1_proof_onchain_v2(&[], &input, true).unwrap();
        assert_eq!(proof, hex::encode(b"MOCK_SP1_GROTH16_PROOF_BYTES"));
        let bytes = hex::decode(values).unwrap();
        assert_eq!(bytes.len(), 416);
        assert_eq!(
            bytes,
            crate::dormancy_v2::validate_and_encode(&input).unwrap()
        );
    }

    #[test]
    fn mock_v2_generation_rejects_invalid_input() {
        let mut input = fixture();
        input.threshold_blocks = 11;
        assert!(generate_sp1_proof_onchain_v2(&[], &input, true).is_err());
    }

    #[test]
    fn mock_v2_verification_requires_the_mock_flag() {
        std::env::remove_var("CHRONONODE_ALLOW_MOCK_SP1");
        let input = fixture();
        let (proof, values, _) = generate_sp1_proof_onchain_v2(&[], &input, true).unwrap();
        assert!(verify_sp1_proof_v2(&[], &proof, &values, true).is_err());
        std::env::set_var("CHRONONODE_ALLOW_MOCK_SP1", "1");
        assert!(verify_sp1_proof_v2(&[], &proof, &values, true).unwrap());
        std::env::remove_var("CHRONONODE_ALLOW_MOCK_SP1");
    }
}

pub use crate::dormancy_v2::GuestInputV2;

/// Generate the on-chain and off-chain encodings of a v2 checkpoint-anchored dormancy proof.
///
/// Returns `(onchain_proof, public_values, bincode_proof)`. In mock mode the public values are
/// the real ABI blob produced by the shared validator, so tests exercise the same bytes the
/// guest would commit; only the proof bytes are fake.
#[allow(unused_variables)]
pub fn generate_sp1_proof_onchain_v2(
    elf: &[u8],
    input: &GuestInputV2,
    mock: bool,
) -> std::result::Result<(String, String, String), crate::CoreError> {
    if mock {
        let public_inputs = crate::dormancy_v2::validate_and_encode(input)
            .map_err(|e| crate::CoreError::Adapter(format!("invalid v2 dormancy input: {}", e)))?;
        let mock_proof_hex = hex::encode(b"MOCK_SP1_GROTH16_PROOF_BYTES");
        return Ok((
            mock_proof_hex.clone(),
            hex::encode(public_inputs),
            mock_proof_hex,
        ));
    }

    #[cfg(feature = "zkvm")]
    {
        use sp1_sdk::{ProverClient, SP1Stdin};

        if elf.is_empty() {
            return Err(crate::CoreError::Adapter(
                "empty SP1 ELF: build the v2 guest offline with `cargo prove build --bin chrononode-dormancy-v2` in crates/chrononode-zkvm-program, then set CHRONONODE_SP1_ELF to its ELF. Refusing to emit a silent mock proof.".into(),
            ));
        }

        let mut stdin = SP1Stdin::new();
        stdin.write(input);
        let client = ProverClient::new();
        let (pk, _) = client.setup(elf);
        let proof = client.prove(&pk, stdin).groth16().run().map_err(|e| {
            crate::CoreError::Adapter(format!("SP1 v2 proof generation failed: {}", e))
        })?;

        let onchain = proof.bytes();
        let public_values = proof.public_values.as_slice();
        let bincode = bincode::serialize(&proof).map_err(|e| {
            crate::CoreError::Adapter(format!("SP1 v2 proof serialize failed: {}", e))
        })?;
        Ok((
            hex::encode(onchain),
            hex::encode(public_values),
            hex::encode(bincode),
        ))
    }

    #[cfg(not(feature = "zkvm"))]
    Err(crate::CoreError::Adapter(
        "zkVM feature is not enabled. Rebuild with `--features zkvm` and provide the v2 guest ELF built offline. Refusing to emit a silent mock proof.".into(),
    ))
}

/// Verify a v2 SP1 proof off-chain. `proof_hex` is the bincode serialization returned by
/// [`generate_sp1_proof_onchain_v2`].
#[allow(unused_variables)]
pub fn verify_sp1_proof_v2(
    elf: &[u8],
    proof_hex: &str,
    public_inputs_hex: &str,
    mock: bool,
) -> std::result::Result<bool, crate::CoreError> {
    if mock {
        if std::env::var("CHRONONODE_ALLOW_MOCK_SP1").is_err() {
            return Err(crate::CoreError::Adapter(
                "mock SP1 verification disabled; set CHRONONODE_ALLOW_MOCK_SP1=1 for local testing"
                    .into(),
            ));
        }
        let expected = hex::encode(b"MOCK_SP1_GROTH16_PROOF_BYTES");
        let values = hex::decode(public_inputs_hex)
            .map_err(|e| crate::CoreError::Adapter(format!("decode public inputs: {}", e)))?;
        return Ok(proof_hex == expected && !values.is_empty());
    }

    #[cfg(feature = "zkvm")]
    {
        use sp1_sdk::{ProverClient, SP1ProofWithPublicValues};

        if elf.is_empty() {
            return Err(crate::CoreError::Adapter(
                "empty SP1 ELF: cannot verify a v2 proof without the guest program.".into(),
            ));
        }

        let client = ProverClient::new();
        let (_, vk) = client.setup(elf);
        let proof_bytes = hex::decode(proof_hex)
            .map_err(|e| crate::CoreError::Adapter(format!("decode v2 proof hex: {}", e)))?;
        let proof =
            bincode::deserialize::<SP1ProofWithPublicValues>(&proof_bytes).map_err(|e| {
                crate::CoreError::Adapter(format!("Failed to deserialize v2 proof bytes: {}", e))
            })?;
        client
            .verify(&proof, &vk)
            .map(|_| true)
            .map_err(|e| crate::CoreError::Adapter(format!("SP1 v2 verification failed: {}", e)))
    }

    #[cfg(not(feature = "zkvm"))]
    Err(crate::CoreError::Adapter(
        "zkVM feature is not enabled. Rebuild with `--features zkvm` to verify v2 proofs.".into(),
    ))
}

#[cfg(test)]
mod address_tests {
    use super::bytes_to_address;

    #[test]
    fn luckylode_addresses_stay_readable() {
        // The Lucky Lode adapter stores addresses as UTF-8, like Bitcoin.
        // Hex-encoding them would make the dormancy proof compare strings
        // that never match the watched address.
        assert_eq!(
            bytes_to_address("luckylode", b"LVdZ4w8wbbGEGU3hpqpXQ2TVcUeh2xX9Ld"),
            "LVdZ4w8wbbGEGU3hpqpXQ2TVcUeh2xX9Ld"
        );
    }
}
