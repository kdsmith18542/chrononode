# ChronoNode Code-Truth Remaining Work Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix the code-verified gaps found by auditing code instead of docs: config ignored in proof paths, VPS installer missing timers, and SP1 real-proof path unrunnable.

**Architecture:** Minimal wiring fixes in existing Rust CLI/API plus shell installer updates. No new subsystems, no gRPC, no federated signing in this plan — those are separate specs.

**Tech Stack:** Rust edition 2021, `chrononode-cli` + `chrononode-core`, Axum REST, SQLite index, SP1 SDK behind `--features zkvm`, systemd units, bash `deploy/setup-vps.sh`.

**Spec:** `docs/ChronoNode_v2_Efficiency_Spec.md` plus code-truth findings in `TODO.md` / `plan.md` (docs describe intent; code below is what was actually checked: `crates/chrononode-cli/src/main.rs`, `crates/chrononode-cli/src/api/http.rs`, `crates/chrononode-cli/src/storage/mod.rs`, `crates/chrononode-core/src/zkvm.rs`, `sp1-elf/README.md`, `Dockerfile`, `deploy/setup-vps.sh`, `deploy/systemd/`).

## Global Constraints

- Rust edition 2021 — do not change edition or MSRV.
- No new external dependencies — use existing `tokio`, `axum`, `serde`, `toml`, `hex`, `sp1-sdk` (optional `zkvm`), `bincode`.
- Precedence stays `CLI flag > env var > config.toml > default` per `crates/chrononode-cli/src/settings.rs`.
- `cargo fmt --all -- --check` must pass.
- `cargo clippy --all-targets -- -D warnings` must pass.
- `cargo test --workspace` must pass (207 tests baseline; update count if you add tests).

## Review Focus

- `config.toml` with non-default `checkpoint_size` still producing default-size checkpoints — expect file value to win over `CoreConfig::default()`.
- `setup-vps.sh` on a fresh VPS leaving `chrononode-dormancy-scan@*` / `chrononode-anchor@*` timers not installed — expect installer to install every unit present in `deploy/systemd/`.
- `prove --zkvm sp1` without ELF failing with confusing “file not found” or falling back to mock — expect error naming `CHRONONODE_SP1_ELF` and `[zkvm] sp1_elf_path`.
- `/v1/proofs/verify/sp1` with `mock=true` in production config accepting mock — expect 403 unless `CHRONONODE_ALLOW_MOCK_SP1=1` and `zkvm.use_mock_verifier=true`.
- Fresh clone missing `settings.rs` because it is untracked — expect `git add` to include it; build must pass from clean checkout.

---

### Task 1: Wire `load_config()` into checkpoint/proof builders

**Files:**
- Modify: `crates/chrononode-cli/src/main.rs:634-660` (`cmd_prove` `CoreConfig::default()`)
- Modify: `crates/chrononode-cli/src/main.rs:1340-1360` (`cmd_checkpoint_create` `CoreConfig::default()`)
- Modify: `crates/chrononode-cli/src/api/http.rs:668` (proof endpoint `CoreConfig::default()`)
- Test: `crates/chrononode-cli/tests/config_wiring_tests.rs`

**Interfaces:**
- Consumes: `chrononode_cli::settings::load_config() -> chrononode_core::CoreConfig`, `verification::checkpoint::CheckpointBuilder::new(config: CoreConfig) -> CheckpointBuilder`, `CheckpointBuilder::checkpoint_size() -> u64`
- Produces: all three call sites construct `CheckpointBuilder` from `load_config()` instead of `CoreConfig::default()`

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn checkpoint_builder_uses_loaded_config_checkpoint_size() {
    let config = chrononode_cli::settings::load_config();
    let builder = chrononode_cli::verification::checkpoint::CheckpointBuilder::new(config.clone());
    assert_eq!(builder.checkpoint_size(), config.checkpoint_size);
}
```

- [ ] **Step 2: Run test to verify it passes trivially but call sites still use default**

Run: `cargo test -p chrononode-cli --test config_wiring_tests -v`
Expected: PASS for builder, then `grep -rn "CoreConfig::default()" crates/chrononode-cli/src/main.rs crates/chrononode-cli/src/api/http.rs` still shows 3 hits (proves wiring gap).

- [ ] **Step 3: Implement `load_config()` wiring in `crates/chrononode-cli/src/main.rs` and `crates/chrononode-cli/src/api/http.rs`**

Replace `let cp_config = CoreConfig::default();` / `let cp_config = chrononode_core::CoreConfig::default();` with `let cp_config = load_config();` (or `crate::settings::load_config()` in `http.rs`) at the three sites. Keep keypair loading logic unchanged.

- [ ] **Step 4: Run tests and lints to verify it passes**

Run: `cargo test -p chrononode-cli --test config_wiring_tests -v`
Expected: PASS
Run: `cargo fmt --all -- --check && cargo clippy -p chrononode-cli --all-targets -- -D warnings`
Expected: clean, zero warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/chrononode-cli/src/main.rs crates/chrononode-cli/src/api/http.rs crates/chrononode-cli/tests/config_wiring_tests.rs
git commit -m "fix: use load_config for checkpoint builders"
```

### Task 2: Install missing systemd timers in `setup-vps.sh`

**Files:**
- Modify: `deploy/setup-vps.sh`
- Modify: `deploy/systemd/README.md`
- Test: manual `bash -n` + `grep` gate (no Rust test owns shell)

**Interfaces:**
- Consumes: existing units in `deploy/systemd/`: `chrononode-ingest.service`, `chrononode-api.service`, `chrononode-dormancy-scan@.service/.timer`, `chrononode-anchor@.service/.timer`, `chrononode.target`
- Produces: `setup-vps.sh` installs + enables all of the above; README documents `systemctl status` for each

- [ ] **Step 1: Write the failing gate**

```bash
grep -q "chrononode-dormancy-scan" deploy/setup-vps.sh
grep -q "chrononode-anchor" deploy/setup-vps.sh
```

Run: `bash -n deploy/setup-vps.sh && grep -q "dormancy-scan" deploy/setup-vps.sh`
Expected: FAIL (grep exit 1) — proves timers not installed.

- [ ] **Step 2: Run gate to verify it fails**

Run: `bash -n deploy/setup-vps.sh; echo syntax:$?; grep -c "dormancy-scan" deploy/setup-vps.sh || true`
Expected: `syntax:0`, count `0`.

- [ ] **Step 3: Implement installer update in `deploy/setup-vps.sh`**

Add `install -m 644` lines for `chrononode-dormancy-scan@.service/.timer` and `chrononode-anchor@.service/.timer`, `systemctl enable` for timers, and update the trailing `echo` status block. Do not change binary/config/key logic.

- [ ] **Step 4: Run gate to verify it passes**

Run: `bash -n deploy/setup-vps.sh && grep -q "dormancy-scan" deploy/setup-vps.sh && grep -q "chrononode-anchor" deploy/setup-vps.sh && echo INSTALLER_OK`
Expected: `INSTALLER_OK`

- [ ] **Step 5: Commit**

```bash
git add deploy/setup-vps.sh deploy/systemd/README.md
git commit -m "fix: install dormancy-scan and anchor timers in setup-vps"
```

### Task 3: Make missing SP1 ELF fail loudly, keep mock gated

**Files:**
- Modify: `crates/chrononode-cli/src/settings.rs` (add `pub fn resolve_sp1_elf_bytes() -> anyhow::Result<Vec<u8>>`)
- Modify: `crates/chrononode-cli/src/main.rs:768-790` (`cmd_prove_zkvm` uses the new helper)
- Modify: `crates/chrononode-cli/src/api/http.rs:420-436` (`get_sp1_proof` / `verify_sp1_proof_endpoint` uses the new helper)
- Test: `crates/chrononode-cli/tests/sp1_elf_error_tests.rs`

**Interfaces:**
- Consumes: `load_config().zkvm.sp1_elf_path: Option<String>`, env `CHRONONODE_SP1_ELF`, `chrononode_core::zkvm::{generate_sp1_proof(elf: &[u8], input: &GuestInput, mock: bool), verify_sp1_proof}`
- Produces: `fn resolve_sp1_elf_bytes() -> anyhow::Result<Vec<u8>>` in `crates/chrononode-cli/src/main.rs` (and reused from `api/http.rs` via `crate::settings` + `std::fs::read`); non-mock path without readable ELF returns `anyhow` / HTTP 500 error containing both `CHRONONODE_SP1_ELF` and `sp1_elf_path`; mock path still requires `CHRONONODE_ALLOW_MOCK_SP1=1` + `use_mock_verifier=true`

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn missing_elf_error_names_both_knobs() {
    std::env::remove_var("CHRONONODE_SP1_ELF");
    let err = chrononode_cli::settings::resolve_sp1_elf_bytes().unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("CHRONONODE_SP1_ELF"));
    assert!(msg.contains("sp1_elf_path"));
}
```

Note: if implementer places `resolve_sp1_elf_bytes() -> anyhow::Result<Vec<u8>>` in `settings.rs` instead of `main.rs`, update the test import to match; the suite in `api_endpoints` already covers the HTTP 500 text via `get_sp1_proof` without ELF.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p chrononode-cli --test sp1_elf_error_tests -v`
Expected: FAIL with “function not defined” until helper/error path exists.

- [ ] **Step 3: Implement `resolve_sp1_elf_bytes() in crates/chrononode-cli/src/settings.rs` and use it in `main.rs` and `http.rs`**

```rust
pub fn resolve_sp1_elf_bytes() -> anyhow::Result<Vec<u8>>;
```

Resolution order: `CHRONONODE_SP1_ELF` env > `load_config().zkvm.sp1_elf_path` > dev fallback `crates/chrononode-zkvm-program/target/elf-compilation/.../chrononode-zkvm-program`. On `std::fs::read` failure return `anyhow!("Failed to read SP1 ELF from {elf_path}: {e}. Set CHRONONODE_SP1_ELF or [zkvm] sp1_elf_path (cargo prove build in crates/chrononode-zkvm-program)")`. Do not auto-fall-back to mock. Keep existing mock gate (`CHRONONODE_ALLOW_MOCK_SP1` + `use_mock_verifier`) unchanged.

- [ ] **Step 4: Run tests to verify it passes**

Run: `cargo test -p chrononode-cli --test sp1_elf_error_tests -v`
Expected: PASS
Run: `CHRONONODE_ALLOW_MOCK_SP1=1 cargo test -p chrononode-cli --test api_endpoints test_api_verify_sp1_proof -v`
Expected: PASS (mock gate still works).

- [ ] **Step 5: Commit**

```bash
git add crates/chrononode-cli/src/settings.rs crates/chrononode-cli/src/main.rs crates/chrononode-cli/src/api/http.rs crates/chrononode-cli/tests/sp1_elf_error_tests.rs
git commit -m "fix: loud error when SP1 ELF is missing"
```
