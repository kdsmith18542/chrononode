# SP1 guest ELF (optional, offline build)

Real SP1 proving needs the compiled guest program in this directory. The
guest cannot be built by plain `cargo build` — the workspace excludes
`crates/chrononode-zkvm-program`, and it requires the Succinct toolchain.

## Exact build command

SP1 3.4 only accepts a **32-bit** `riscv32im` ELF. A newer local `cargo prove` builds a 64-bit
`riscv64im` ELF, which SP1 3.4 rejects with `must be a 32-bit elf`, so build with the pinned
image. The guest includes two files from `crates/chrononode-core/src` by relative path, so mount
the repository root:

```bash
docker run --rm -v "$PWD":/root/work -w /root/work/crates/chrononode-zkvm-program \
  ghcr.io/succinctlabs/sp1:v3.4.0 prove build --locked
cp crates/chrononode-zkvm-program/target/elf-compilation/riscv32im-succinct-zkvm-elf/release/chrononode-zkvm-program \
   sp1-elf/chrononode-zkvm-program
```

(The container runs as root, so the `target/` it writes is root-owned; building from a copy of
the two crates avoids that.) The build is reproducible: two clean builds of `91ed99e` gave the
same `elf_sha256` recorded in `VKEY`.

Then check the ELF and record its program ID (the SP1 verifying-key hash, not a file hash):

```bash
cargo run --release -p chrononode-core --features zkvm --example sp1_execute -- sp1-elf/chrononode-zkvm-program
cargo run --release -p chrononode-core --features zkvm --example sp1_vkey -- sp1-elf/chrononode-zkvm-program
```

`sp1_execute` runs the Resurgence golden vector through the guest and fails unless the committed
public values match the host encoder (keccak `ac0bd894…68ca00`). Update `VKEY`, then the
on-chain `SP1DormancyVerifier.dormancyProgramId` through Resurgence governance.

Then either keep the file at `sp1-elf/chrononode-zkvm-program` for the
Docker build (the image sets
`CHRONONODE_SP1_ELF=/usr/local/share/chrononode/elf/chrononode-zkvm-program`),
or point the node at it:

```bash
export CHRONONODE_SP1_ELF=/absolute/path/to/sp1-elf/chrononode-zkvm-program
# alternative: [zkvm] sp1_elf_path in config.toml (env wins)
```

## v2 checkpoint/SMT guest

The zk v2 guest is a separate binary (`chrononode-dormancy-v2`), so the v1 program ID is never
reused. It reads `chrononode_core::dormancy_v2::GuestInputV2` and commits the v2 ABI blob. On this
host the bind mount produced zero-byte ELFs; build from a copy inside the container and copy the
artifact out:

```bash
mkdir -p /tmp/sp1out
docker run --rm --entrypoint bash -v "$PWD":/work -v /tmp/sp1out:/out \
  ghcr.io/succinctlabs/sp1:v3.4.0 -lc '
    export PATH=/root/.sp1/bin:$PATH
    cp -a /work /tmp/chrono
    rm -rf /tmp/chrono/crates/chrononode-zkvm-program/target
    cd /tmp/chrono/crates/chrononode-zkvm-program
    cargo prove build --binary chrononode-dormancy-v2 \
      --elf-name chrononode-dormancy-v2 --output-directory /out'
cp /tmp/sp1out/chrononode-dormancy-v2 sp1-elf/chrononode-dormancy-v2
```

Recorded build (2026-12-14):

| Field | Value |
|---|---|
| Program ID | `0x003a5fbe608a3e35ca84ac4fe9a96043e3bc7e85e98d172ac9e86bc237f986d6` |
| ELF sha256 | `88255a49154808b8e1e9aaf4272277eec5fe0ab0983cb675292fa507dc3bfb7e` |
| Target | `riscv32im-succinct-zkvm-elf`, statically linked |
| Toolchain | `ghcr.io/succinctlabs/sp1:v3.4.0` |
| Files | `sp1-elf/chrononode-dormancy-v2`, `sp1-elf/VKEY-v2` |

```
## Fail-loud behavior

`prove --zkvm sp1` without `--mock` fails fast instead of producing a
silent mock proof when:

- the binary was built without `--features zkvm`, or
- `CHRONONODE_SP1_ELF` / `[zkvm] sp1_elf_path` is unset or unreadable, or
- the resolved ELF is empty.

Mock proofs stay available only via the explicit opt-ins: CLI `--mock`,
API `?mock=true` (requires BOTH server `[zkvm] use_mock_verifier=true`
AND `CHRONONODE_ALLOW_MOCK_SP1=1`; an absent `?mock=` param never defaults
to mock, the server logs a warning whenever a mock proof is served, and
`?mock=true` without both flags is rejected with 400), and
`CHRONONODE_ALLOW_MOCK_SP1=1` for verification. Mock proofs do
not need the ELF. This is the pre-production SP1 track — see `TODO.md`.
